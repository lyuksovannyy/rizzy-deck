//! Asks Shazam once for the song in a sound file, to see whether it still takes our requests.
//!
//! ```sh
//! cargo run -p deck-songs --example recognize_file -- FILE.wav
//! ```
//!
//! It is for a person at a terminal: it shows what it would send, and sends it only after a typed "yes".
//! It sends one request, never a second. Never run it from a test or a script.

use deck_core::media::{AudioChunk, AudioFormat};
use deck_core::serde_json::{self, Value};
use deck_songs::{Answer, CancelToken, Ids, Sample, ServiceError, Shazam, Signature};
use std::io::{IsTerminal as _, Write as _};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let (Some(file), None) = (args.next(), args.next()) else {
        eprintln!("Usage: recognize_file FILE.wav\n\n{HOW_TO_MAKE}");
        return ExitCode::FAILURE;
    };
    match run(Path::new(&file)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

const HOW_TO_MAKE: &str =
    "The file has to be WAV with 16 bits. This makes one from 15 s of a song, one minute in:
  ffmpeg -ss 60 -t 15 -i SONG -c:a pcm_s16le FILE.wav";

/// Returns whether the format was understood.
fn run(file: &Path) -> Result<bool, String> {
    let bytes = std::fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
    let sound = read_wav(&bytes).map_err(|error| format!("{error}\n\n{HOW_TO_MAKE}"))?;
    let (signature, length) = sign(&sound)?;

    let shazam = Shazam::new();
    let request = shazam.request(&Ids::random(), &signature);
    println!(
        "The fingerprint is made from {length:.1} s of the file. The sound itself is not sent."
    );
    println!("\nThis is all that would be sent, once, to Shazam, a service of Apple:\n");
    println!("POST {}", request.url);
    for (name, value) in &request.headers {
        println!("{name}: {value}");
    }
    println!(
        "content-length: {}\n\n{}\n",
        request.body.len(),
        request.body
    );
    println!(
        "Apple also sees your IP address and the time. The ids in the address are random and new."
    );
    println!("Shazam does not offer this to other programs, and Apple's terms may not allow it.\n");
    if !is_yes()? {
        println!("Nothing was sent.");
        return Ok(false);
    }

    let reply = match shazam.send(&request, &CancelToken::default()) {
        Ok(reply) => reply,
        Err(ServiceError::Offline(reason)) => {
            return Err(format!(
                "No connection: {reason}. This says nothing about the format."
            ));
        }
        Err(error) => return Err(format!("{error}. This says nothing about the format.")),
    };
    println!("\nStatus: {}", reply.status);
    if let Some(wait) = reply.retry_after {
        println!("It wants to be left alone for {} s.", wait.as_secs());
    }
    match serde_json::from_slice::<Value>(&reply.body) {
        Ok(answer) => {
            println!("The answer:\n\n{answer:#}\n");
            println!("Its fields:");
            let mut fields = Vec::new();
            list_fields(&answer, String::new(), &mut fields);
            for field in fields {
                println!("  {field}");
            }
        }
        Err(_) => {
            let start: String = String::from_utf8_lossy(&reply.body)
                .chars()
                .take(500)
                .collect();
            println!(
                "The answer is not JSON. It begins with:\n\n{}",
                start.escape_debug()
            );
        }
    }

    println!("\nRESULT");
    match reply.read() {
        Ok(Answer::Song(song)) => {
            println!("GOOD: the format was understood, and a song was found.");
            println!("  Title:          {}", song.title);
            println!("  Artist:         {}", song.artist);
            let apple = song.ids.get("apple-music");
            println!("  Apple Music id: {}", apple.map_or("none", |id| id));
            println!("  Page:           {}", or_none(&song.page));
            println!("  Album:          {}", or_none(&song.album));
            println!("  Year:           {}", or_none(&song.year));
            println!("  ISRC:           {}", or_none(&song.isrc));
            println!("  Cover:          {}", or_none(&song.pictures.cover));
            println!("Compare it with the song in the file.");
            Ok(true)
        }
        Ok(Answer::NoMatch { listen_more }) => {
            println!(
                "HALF GOOD: the request was taken and the answer understood, but no song was found."
            );
            if let Some(more) = listen_more {
                println!(
                    "  It asks for another request after {} ms.",
                    more.as_millis()
                );
            }
            println!("Either the song is unknown there, or our fingerprint is not right.");
            println!(
                "Try one other, very well known song. If that is not found either, report it."
            );
            Ok(true)
        }
        Err(error) => {
            println!("BAD: {error}.");
            println!("Do not repeat it. Report the status and the answer above.");
            Ok(false)
        }
    }
}

fn or_none(text: &Option<String>) -> &str {
    text.as_deref().unwrap_or("none")
}

fn sign(sound: &AudioChunk) -> Result<(Signature, f64), String> {
    let mut sample = Sample::new();
    sample.push(sound);
    let length = sample.duration();
    if length < Duration::from_secs(5) {
        return Err("The file has less than 5 s of sound.".to_owned());
    }
    let signature = sample.signature();
    let signature = signature.ok_or("There is nothing in the sound that stands out.")?;
    Ok((signature, length.as_secs_f64()))
}

fn is_yes() -> Result<bool, String> {
    if !std::io::stdin().is_terminal() {
        return Err("This asks a person at a terminal. Nothing was sent.".to_owned());
    }
    print!("Send it? Type yes: ");
    let mut line = String::new();
    std::io::stdout()
        .flush()
        .and_then(|()| std::io::stdin().read_line(&mut line))
        .map_err(|error| error.to_string())?;
    Ok(line.trim() == "yes")
}

/// The names of all fields, each once; the items of a list share theirs.
fn list_fields(value: &Value, name: String, fields: &mut Vec<String>) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                let is_id = key.len() > 3 && key.bytes().all(|b| b.is_ascii_digit());
                let key = if is_id { "(id)" } else { key };
                let dot = if name.is_empty() { "" } else { "." };
                list_fields(value, format!("{name}{dot}{key}"), fields);
            }
        }
        Value::Array(items) => {
            for item in items {
                list_fields(item, format!("{name}[]"), fields);
            }
        }
        _ if !fields.contains(&name) => fields.push(name),
        _ => {}
    }
}

/// Reads a WAV file with 16 bits.
fn read_wav(bytes: &[u8]) -> Result<AudioChunk, String> {
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err("This is not a WAV file.".to_owned());
    }
    let mut rest = &bytes[12..];
    let mut format = None;
    while let Some((head, content)) = rest.split_at_checked(8) {
        let length = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        // A program that wrote into a pipe did not know the length.
        let part = &content[..length.min(content.len())];
        if head.starts_with(b"fmt ") && part.len() >= 16 {
            let u16_at = |at: usize| u16::from_le_bytes([part[at], part[at + 1]]);
            let rate = u32::from_le_bytes([part[4], part[5], part[6], part[7]]);
            // PCM, or the long form, which says further on that it is PCM.
            let is_pcm = match u16_at(0) {
                1 => true,
                0xFFFE => part.len() >= 26 && u16_at(24) == 1,
                _ => false,
            };
            if !is_pcm || u16_at(14) != 16 || u16_at(2) == 0 || rate < 8000 {
                return Err("This is a WAV file, but not with 16 bits.".to_owned());
            }
            format = Some(AudioFormat::new(rate, u16_at(2)));
        } else if head.starts_with(b"data") {
            let format = format.ok_or("The WAV file does not say its format.")?;
            let channels = usize::from(format.channels);
            // The last frame may not be whole.
            let whole = part.len() - part.len() % (2 * channels);
            let (samples, _) = part[..whole].as_chunks::<2>();
            let samples = samples
                .iter()
                .map(|s| f32::from(i16::from_le_bytes(*s)) / 32_768.0);
            let samples: Vec<f32> = samples.collect();
            return AudioChunk::new(format, samples, Duration::ZERO).map_err(|e| e.to_string());
        }
        // Parts begin at even places.
        rest = content.get(length.next_multiple_of(2)..).unwrap_or(&[]);
    }
    Err("There is no sound in the WAV file.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let mut part = [&name[..], &(content.len() as u32).to_le_bytes(), content].concat();
        part.resize(part.len().next_multiple_of(2), 0);
        part
    }

    fn wav(bits: u16, sound: &[i16]) -> Vec<u8> {
        let mut format = Vec::new();
        for number in [1u16, 2] {
            format.extend(number.to_le_bytes());
        }
        format.extend(44_100u32.to_le_bytes());
        format.extend(176_400u32.to_le_bytes());
        for number in [4u16, bits] {
            format.extend(number.to_le_bytes());
        }
        let sound: Vec<u8> = sound.iter().flat_map(|x| x.to_le_bytes()).collect();
        let head = b"RIFF\0\0\0\0WAVE".to_vec();
        let parts = [
            part(b"fmt ", &format),
            part(b"LIST", b"odd"),
            part(b"data", &sound),
        ];
        [head, parts.concat()].concat()
    }

    #[test]
    fn a_wav_file_is_read() {
        let sound = read_wav(&wav(16, &[0, 16_384, -32_768, 8192, 5])).unwrap();
        assert_eq!(sound.format(), AudioFormat::new(44_100, 2));
        assert_eq!(sound.samples(), [0.0, 0.5, -1.0, 0.25]);
    }

    #[test]
    fn other_files_are_refused() {
        for bytes in [
            &b""[..],
            b"ID3",
            b"RIFF\0\0\0\0WAVE",
            &wav(24, &[1, 2]),
            &wav(16, &[])[..30],
        ] {
            assert!(read_wav(bytes).is_err());
        }
    }

    #[test]
    fn short_or_silent_files_are_not_sent() {
        let sound =
            |samples| AudioChunk::new(AudioFormat::MONO_48K, samples, Duration::ZERO).unwrap();
        assert!(sign(&sound(vec![0.0; 480_000])).is_err());
        assert!(sign(&sound(vec![0.5; 48_000])).is_err());
    }

    #[test]
    fn the_names_of_fields_have_no_ids_in_them() {
        let answer = serde_json::json!({ "a": [{ "b": 1 }, { "b": 2 }], "12345": { "c": null } });
        let mut fields = Vec::new();
        list_fields(&answer, String::new(), &mut fields);
        fields.sort();
        assert_eq!(fields, ["(id).c", "a[].b"]);
    }
}
