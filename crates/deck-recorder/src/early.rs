//! Sound from before the first picture of a source.
//!
//! A video encoder has to know the size of the pictures, and a camera may be turned on minutes after
//! its microphone. Until then the sound is recorded by itself, without loss, whatever the format of
//! sound files is. If no picture ever comes, it gets that format when the recording ends. When the first picture arrives, the
//! video file is started in the native size, and what was recorded so far is read back and becomes
//! the beginning of its sound.

use crate::error::RecorderError;
use crate::ffmpeg::{Ffmpeg, last_words, wait};
use crate::pipeline::{SAMPLE_BYTES, file_argument};
use crate::ring::Snapshot;
use crate::timeline::SAMPLE_RATE;
use flume::Sender;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::Stdio;
use std::thread;
use std::time::Duration;

/// What was recorded.
pub(crate) enum EarlySound {
    /// Files that begin at the same time: more than one if an encoder failed. Each has silence where
    /// another one has the sound.
    Files(Vec<PathBuf>),
    /// Part of a replay buffer.
    Packets(Snapshot),
}

impl EarlySound {
    fn arguments(&self) -> Vec<String> {
        let mut args = Vec::new();
        let mut add = |list: &[&str]| args.extend(list.iter().map(|arg| (*arg).to_owned()));
        match self {
            Self::Files(files) => {
                for file in files {
                    add(&["-i", &file_argument(file)]);
                }
                if files.len() > 1 {
                    let all = format!("amix=inputs={}:normalize=0", files.len());
                    add(&["-filter_complex", &all]);
                }
            }
            Self::Packets(_) => {
                add(&["-copyts", "-f", "matroska", "-i", "pipe:0"]);
                add(&["-af", "aresample=async=1:min_hard_comp=0.01:first_pts=0"]);
            }
        }
        let rate = SAMPLE_RATE.to_string();
        add(&["-f", "f32le", "-ac", "2", "-ar", &rate, "pipe:1"]);
        args
    }

    /// Sends all of it as raw samples in blocks of a second.
    pub fn read(&self, ffmpeg: &Ffmpeg, out: &Sender<Vec<u8>>) -> Result<(), RecorderError> {
        let failed = || RecorderError::io("cannot read the sound before the first picture");
        let mut child = ffmpeg
            .command()
            .args(self.arguments())
            .stdin(match self {
                Self::Files(_) => Stdio::null(),
                Self::Packets(_) => Stdio::piped(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed())?;
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let stderr = child.stderr.take();
        let mut messages = Vec::new();
        let said = &mut messages;
        let copied = thread::scope(|scope| {
            scope.spawn(move || stderr.map(|mut stderr| stderr.read_to_end(said)));
            if let (Self::Packets(packets), Some(stdin)) = (self, stdin) {
                // Fails if ffmpeg ends early, which shows in its result.
                scope.spawn(move || packets.write_to(stdin).map(drop));
            }
            let mut stdout = stdout.ok_or(io::ErrorKind::BrokenPipe)?;
            loop {
                let mut block = Vec::new();
                let size = SAMPLE_RATE as usize * SAMPLE_BYTES;
                (&mut stdout).take(size as u64).read_to_end(&mut block)?;
                if block.is_empty() {
                    return Ok(());
                }
                // The video file is not being written any more.
                out.send(block).map_err(|_| io::ErrorKind::BrokenPipe)?;
            }
        });
        if copied.is_err() {
            let _ = child.kill();
        }
        let ended = wait(&mut child, Duration::from_secs(10));
        copied.map_err(failed())?;
        match ended.map_err(failed())? {
            true => Ok(()),
            false => Err(RecorderError::Ffmpeg {
                what: "reading the sound before the first picture".to_owned(),
                message: last_words(String::from_utf8_lossy(&messages).lines()),
            }),
        }
    }
}
