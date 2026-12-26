//! How the sound of recordings is saved: the settings for it, in the panel "Output".

use super::RecorderPage;
use super::widgets::{Tone, choice, choice_with, field, hint, note};
use deck_recorder::{
    AUDIO_BITRATES, AudioCodec, AudioFileFormat, AudioSupport, BitDepth, Container,
    RecorderSettings, SampleRate,
};
use gpui_kit::*;

impl RecorderPage {
    /// Asks which kinds of sound ffmpeg can make, until that is known.
    pub(super) fn look_for_sounds(&mut self, cx: &mut Context<Self>) {
        if self.output.sounds.is_some() || self.output.is_asking_sounds {
            return;
        }
        let Ok(recorder) = &self.recorder else { return };
        self.output.is_asking_sounds = true;
        let reply = recorder.audio_support();
        let found = cx.background_spawn(async move { reply.wait() });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| {
                this.output.is_asking_sounds = false;
                // Without ffmpeg the page says so already, and nothing can be recorded.
                if this.output.sounds.is_none() {
                    this.output.sounds = found.ok();
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The format that sound files get: what is set, unless ffmpeg cannot make it.
    pub(super) fn sound_format(&self) -> AudioFileFormat {
        let set = self.settings.audio_files;
        self.output
            .sounds
            .as_ref()
            .map_or(set, |sounds| sounds.format(set))
    }

    /// The same for the sound in videos.
    fn sound_codec(&self) -> AudioCodec {
        let set = self.settings.audio_codec;
        self.output
            .sounds
            .as_ref()
            .map_or(set, |sounds| sounds.codec(set))
    }

    /// Says that what is changed below counts later, while something is recorded.
    pub(super) fn render_counts_later(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let fix = self.state.replay.active;
        let fix = fix.then(|| "Instant replay begins anew with it at once.".into());
        self.is_recording().then(|| {
            let text = "A change here counts from the next recording on.";
            note("counts-later", Tone::Info, text, fix, None, cx)
        })
    }

    pub(super) fn render_sound_format(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let settings = &self.settings;
        let (codec, format) = (self.sound_codec(), self.sound_format());
        let sounds = self.output.sounds.clone().unwrap_or_default();

        let options = AudioCodec::ALL.map(|codec| {
            let reason = sounds.codec_lacks(codec).map(lacks);
            (codec, codec.name().into(), reason)
        });
        let mut rows = vec![field(
            "Sound in videos",
            choice_with(
                "audio-codec",
                "Sound in videos",
                options.into(),
                &settings.audio_codec,
                |page, codec, cx| {
                    page.change_settings(|settings| settings.audio_codec = codec, cx);
                },
                cx,
            ),
        )];
        rows.push(match sounds.codec_lacks(settings.audio_codec) {
            Some(encoder) => {
                let text = replaced(settings.audio_codec.name(), encoder, codec.name());
                note("audio-codec-replaced", Tone::Problem, text, None, None, cx)
            }
            None => hint(about_codec(codec, settings.container), cx),
        });
        if codec.is_lossless() {
            rows.extend(self.render_depth(
                "audio-bits",
                "Bit depth in videos",
                settings.audio_bits,
                |settings, depth| settings.audio_bits = depth,
                cx,
            ));
        }

        let options = AudioFileFormat::ALL.map(|format| {
            let reason = sounds.format_lacks(format).map(lacks);
            (format, format.name().into(), reason)
        });
        rows.push(field(
            "Sound files",
            choice_with(
                "audio-files",
                "Sound files",
                options.into(),
                &settings.audio_files,
                |page, format, cx| {
                    page.change_settings(|settings| settings.audio_files = format, cx);
                },
                cx,
            ),
        ));
        rows.push(match sounds.format_lacks(settings.audio_files) {
            Some(encoder) => {
                let text = replaced(settings.audio_files.name(), encoder, format.name());
                note("audio-files-replaced", Tone::Problem, text, None, None, cx)
            }
            None => hint(about_format(format), cx),
        });
        if format.is_lossless() {
            rows.extend(self.render_depth(
                "audio-file-bits",
                "Bit depth of sound files",
                settings.audio_file_bits,
                |settings, depth| settings.audio_file_bits = depth,
                cx,
            ));
        }

        if let Some(what) = compressed(codec, format) {
            rows.push(field(
                "Bitrate",
                choice(
                    "audio-bitrate",
                    "Bitrate of sound",
                    bitrates(settings.audio_bitrate),
                    &settings.audio_bitrate,
                    |page, rate, cx| {
                        page.change_settings(|settings| settings.audio_bitrate = rate, cx);
                    },
                    cx,
                ),
            ));
            rows.push(hint(
                about_bitrate(&what, format, settings.audio_bitrate),
                cx,
            ));
        }
        if let Some(about) = about_rate(codec, format) {
            let rates = SampleRate::ALL.map(|rate| {
                let title = match rate {
                    SampleRate::Hz44100 => "44.1 kHz",
                    SampleRate::Hz48000 => "48 kHz",
                };
                (rate, title.into())
            });
            rows.push(field(
                "Sample rate",
                choice(
                    "audio-rate",
                    "Sample rate",
                    rates.into(),
                    &settings.audio_rate,
                    |page, rate, cx| {
                        page.change_settings(|settings| settings.audio_rate = rate, cx);
                    },
                    cx,
                ),
            ));
            rows.push(hint(about, cx));
        }
        rows
    }

    fn render_depth(
        &self,
        id: &'static str,
        label: &'static str,
        current: BitDepth,
        set: fn(&mut RecorderSettings, BitDepth),
        cx: &Context<Self>,
    ) -> [AnyElement; 2] {
        let depths = BitDepth::ALL.map(|depth| (depth, format!("{} bit", depth.bits()).into()));
        let control = choice(
            id,
            label,
            depths.into(),
            &current,
            move |page, depth, cx| page.change_settings(|settings| set(settings, depth), cx),
            cx,
        );
        let about = match current {
            BitDepth::Bits16 => "Enough for listening.",
            BitDepth::Bits24 => "Leaves room for editing, in larger files.",
        };
        [field("Bit depth", control), hint(about, cx)]
    }

    /// Shows the page as with an ffmpeg that has only these encoders, for tests and pictures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pretend_sounds(&mut self, sounds: AudioSupport, cx: &mut Context<Self>) {
        self.output.sounds = Some(sounds);
        cx.notify();
    }
}

/// Why something cannot be chosen.
fn lacks(encoder: &str) -> SharedString {
    format!("ffmpeg has no {encoder}").into()
}

fn replaced(set: &str, encoder: &str, instead: &str) -> String {
    format!(
        "This ffmpeg cannot make {set}, because it was built without {encoder}. {instead} is used \
         instead."
    )
}

fn about_codec(codec: AudioCodec, container: Container) -> &'static str {
    match (codec, container) {
        (AudioCodec::Aac, _) => "Plays everywhere.",
        (AudioCodec::Opus, Container::Mkv) => {
            "Better than AAC at the same size, but not every editor reads it."
        }
        (AudioCodec::Flac, Container::Mkv) => "No loss, but several times the size of AAC.",
        (AudioCodec::Opus, Container::Mp4) => {
            "Better than AAC at the same size, but not every player reads it in an MP4 file."
        }
        (AudioCodec::Flac, Container::Mp4) => {
            "No loss, but large, and not every player reads it in an MP4 file."
        }
    }
}

fn about_format(format: AudioFileFormat) -> &'static str {
    match format {
        AudioFileFormat::Flac => "No loss, at about half the size of WAV.",
        AudioFileFormat::Wav => "No loss and not compressed. Every editor reads it.",
        AudioFileFormat::Mp3 => "Small, and plays everywhere.",
        AudioFileFormat::M4a => {
            "Small, and better than MP3. If the computer crashes while recording, the file is lost."
        }
        AudioFileFormat::Ogg => "The best at a small size, but not every program reads it.",
        AudioFileFormat::Opus => {
            "The same as Ogg Opus, for programs that want files that end in .opus."
        }
    }
}

/// What the bitrate is for, or `None` if nothing is compressed with loss.
fn compressed(codec: AudioCodec, format: AudioFileFormat) -> Option<String> {
    let videos = (!codec.is_lossless()).then(|| format!("{} in videos", codec.name()));
    let files = (!format.is_lossless()).then(|| format!("{} files", format.name()));
    let parts: Vec<String> = videos.into_iter().chain(files).collect();
    (!parts.is_empty()).then(|| parts.join(" and "))
}

/// What is said about the bitrate that is set. One from an older settings file may be none of those
/// that MP3 has.
fn about_bitrate(what: &str, format: AudioFileFormat, set: u32) -> String {
    let mut text = format!("For {what}. More is better and larger.");
    let used = format.bitrate(set);
    if format == AudioFileFormat::Mp3 && used != set {
        text += &format!(" MP3 has no {set} kbit/s, so these files get {used}.");
    }
    text
}

/// What the sample rate is about, or `None` if there is nothing to choose.
fn about_rate(codec: AudioCodec, format: AudioFileFormat) -> Option<&'static str> {
    let other = SampleRate::Hz44100;
    match (codec.rate(other) == other, format.rate(other) == other) {
        (true, true) => Some("48 kHz for videos, 44.1 kHz for music."),
        (true, false) => Some("For videos. Opus files always have 48 kHz."),
        (false, true) => Some("For sound files. Opus in videos always has 48 kHz."),
        (false, false) => None,
    }
}

/// What is offered, and what is set even if that is something else.
fn bitrates(set: u32) -> Vec<(u32, SharedString)> {
    let mut rates = AUDIO_BITRATES.to_vec();
    if !rates.contains(&set) {
        rates.push(set);
        rates.sort_unstable();
    }
    let title = |rate: u32| (rate, format!("{rate} kbit/s").into());
    rates.into_iter().map(title).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn a_bitrate_from_the_settings_file_is_in_the_list() {
        let values = |set| -> Vec<u32> { bitrates(set).into_iter().map(|rate| rate.0).collect() };
        assert_eq!(values(192), AUDIO_BITRATES);
        assert_eq!(values(288), [64, 96, 128, 160, 192, 224, 256, 288, 320]);
        let about = |format, set| about_bitrate("X", format, set);
        assert!(about(AudioFileFormat::Mp3, 288).ends_with("so these files get 256."));
        let usual = "For X. More is better and larger.";
        assert_eq!(about(AudioFileFormat::Mp3, 224), usual);
        assert_eq!(about(AudioFileFormat::M4a, 288), usual);
    }

    #[test]
    fn the_bitrate_and_the_rate_say_what_they_are_for() {
        use AudioCodec::{Aac, Flac, Opus};
        let bitrate = |codec, format| compressed(codec, format).unwrap_or_default();
        assert_eq!(bitrate(Aac, AudioFileFormat::Flac), "AAC in videos");
        assert_eq!(
            bitrate(Opus, AudioFileFormat::Mp3),
            "Opus in videos and MP3 files"
        );
        assert_eq!(bitrate(Flac, AudioFileFormat::M4a), "M4A (AAC) files");
        assert_eq!(compressed(Flac, AudioFileFormat::Wav), None);
        assert_eq!(about_rate(Opus, AudioFileFormat::Ogg), None);
        let only_files = about_rate(Opus, AudioFileFormat::Wav).unwrap();
        assert!(only_files.starts_with("For sound files."));
    }
}
