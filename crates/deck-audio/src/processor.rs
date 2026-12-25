//! The slot for effect chains.

/// An effect, or a chain of them, that the mixer runs in a channel or a mix.
///
/// Implementations live elsewhere (`deck-dsp`); the application adapts them to this trait and hands
/// them to [`MixerHandle::set_processor`](crate::MixerHandle::set_processor) or
/// [`MixerHandle::set_mix_processor`](crate::MixerHandle::set_mix_processor).
///
/// # Real-time rules
///
/// [`prepare`](Self::prepare) is called once on the control thread before the processor goes live
/// and may allocate. After that, [`process`](Self::process) and
/// [`latency_samples`](Self::latency_samples) are called on the mix thread: they must not allocate,
/// lock, log or do I/O. A processor that is replaced or removed is dropped on a normal thread.
/// Parameters are changed through whatever lock-free means the implementation offers.
///
/// A processor that panics is taken out, the mix goes on without it, and
/// [`AudioEvent::ProcessorFailed`](crate::AudioEvent::ProcessorFailed) tells.
pub trait Processor: Send {
    /// Allocates for audio of this format, in blocks of at most `max_block` frames.
    fn prepare(&mut self, sample_rate: u32, channels: u16, max_block: usize);

    /// Processes interleaved samples in place.
    ///
    /// Values that are not finite are replaced by silence afterwards, so a filter that blows up
    /// does not take the whole mix with it.
    fn process(&mut self, samples: &mut [f32]);

    /// Whether it makes sound on its own, as a player in the middle of a file does, even a quiet part
    /// of it. Asked on the mix thread after [`process`](Self::process).
    ///
    /// When nothing can be heard anywhere, the mixer saves work by processing only some of the
    /// blocks. An active processor keeps it running in real time.
    fn is_active(&self) -> bool {
        false
    }

    /// How many frames the output lags behind the input.
    fn latency_samples(&self) -> usize {
        0
    }
}
