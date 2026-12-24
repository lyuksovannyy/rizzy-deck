//! The [`Effect`] trait every processor implements.

use crate::config::EffectConfig;

/// Live readings of one effect, copied out of the audio thread after every block.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Telemetry {
    /// How much a dynamics effect is turning the signal down right now, in dB (0 or more).
    pub gain_reduction_db: f32,
    /// Gain reduction of each band of a multiband compressor, in dB.
    pub band_reduction_db: [f32; 4],
    /// Gain an automatic leveler applies, in dB (either sign).
    pub gain_db: f32,
    /// Probability that the signal is speech, 0 to 1, from noise suppression.
    pub voice_probability: f32,
}

/// A real-time audio processor.
///
/// Call [`prepare`](Self::prepare) once off the audio thread; it does every allocation. After that
/// [`process`](Self::process), [`update`](Self::update), [`reset`](Self::reset),
/// [`latency_samples`](Self::latency_samples) and [`telemetry`](Self::telemetry) are safe on the
/// audio thread: they never allocate, lock or log. (Noise suppression has one exception, see
/// [`warm_up_audio_thread`](crate::warm_up_audio_thread).)
pub trait Effect: Send {
    /// Allocates and computes everything for a stream format and clears the state.
    ///
    /// `max_block` is the most frames one `process` call will bring.
    fn prepare(&mut self, sample_rate: u32, channels: usize, max_block: usize);

    /// Processes interleaved frames in place. Before the first `prepare` it leaves them unchanged.
    fn process(&mut self, interleaved: &mut [f32]);

    /// Delay between input and output, in frames.
    fn latency_samples(&self) -> usize;

    /// Frames after [`reset`](Self::reset), on top of the latency, until the effect has reacted to
    /// the level of the signal. A compressor starts without gain reduction, for example, and would
    /// be too loud until its attack is over. The chain keeps an effect silent for this time before
    /// it fades it in.
    fn settling_samples(&self) -> usize {
        0
    }

    /// Clears delay lines and envelopes, as if the stream had just started.
    fn reset(&mut self);

    /// Glides to new parameters. A config of another effect type is ignored.
    ///
    /// Values must be in their documented ranges ([`EffectConfig::clamped`]); the chain handle takes
    /// care of that.
    ///
    /// Settings that change buffers, latency or the structure of the effect are not applied here:
    /// [`EffectConfig::needs_rebuild`] tells which changes need a new instance.
    fn update(&mut self, config: &EffectConfig) {
        let _ = config;
    }

    /// Current meter readings.
    fn telemetry(&self) -> Telemetry {
        Telemetry::default()
    }
}
