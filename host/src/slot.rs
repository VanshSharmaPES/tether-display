//! "Newest frame wins" hand-off between the encoder and the socket writer.
//!
//! Low-latency rule: video must never queue. The encoder thread puts each
//! access unit in a single slot; the writer takes it. If the writer is still
//! busy with the previous frame when a new one arrives, the unsent frame is
//! replaced instead of queued.
//!
//! H.264 catch: every P-frame references the frame before it. Once we drop a
//! frame, the following P-frames are garbage to the decoder, so we must also
//! drop them until the next IDR, and ask the encoder for one right away.

#[derive(Debug)]
pub struct Frame {
    pub seq: u32,
    pub keyframe: bool,
    /// Host clock: the frame left pipewiresrc (arrived in our pipeline).
    pub capture_us: u64,
    /// Host clock: frame left vapostproc (colour conversion done, which also
    /// includes waiting for KWin's render fence on the DMA-BUF).
    pub converted_us: u64,
    pub encoded_us: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Offer {
    /// Frame is in the slot, nothing special.
    Queued,
    /// Frame (or its predecessor) was discarded and the reference chain is
    /// broken: caller must request a keyframe from the encoder.
    DroppedNeedKeyframe,
    /// Discarded because we are still waiting for an IDR (already requested).
    WaitingForKeyframe,
}

#[derive(Debug, Default)]
pub struct Slot {
    frame: Option<Frame>,
    need_key: bool,
    pub dropped: u32,
}

impl Slot {
    /// Starts out waiting for an IDR: a decoder can't start on a P-frame.
    pub fn new() -> Slot {
        Slot { need_key: true, ..Default::default() }
    }

    pub fn offer(&mut self, f: Frame) -> Offer {
        if f.keyframe {
            // An IDR stands alone: it supersedes anything unsent and heals the chain.
            if self.frame.replace(f).is_some() {
                self.dropped += 1;
            }
            self.need_key = false;
            return Offer::Queued;
        }
        if self.need_key {
            self.dropped += 1;
            return Offer::WaitingForKeyframe;
        }
        if self.frame.is_some() {
            // Writer fell behind. Drop the stale unsent frame *and* this one
            // (it references the stale one), then wait for an IDR.
            self.frame = None;
            self.dropped += 2;
            self.need_key = true;
            return Offer::DroppedNeedKeyframe;
        }
        self.frame = Some(f);
        Offer::Queued
    }

    pub fn has_frame(&self) -> bool {
        self.frame.is_some()
    }

    pub fn take(&mut self) -> Option<Frame> {
        self.frame.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(seq: u32, keyframe: bool) -> Frame {
        Frame { seq, keyframe, capture_us: 0, converted_us: 0, encoded_us: 0, data: vec![] }
    }

    #[test]
    fn normal_flow_passes_everything() {
        let mut s = Slot::new();
        for i in 0..5 {
            assert_eq!(s.offer(f(i, i == 0)), Offer::Queued);
            assert_eq!(s.take().unwrap().seq, i);
        }
        assert_eq!(s.dropped, 0);
    }

    #[test]
    fn slow_writer_drops_until_keyframe() {
        let mut s = Slot::new();
        assert_eq!(s.offer(f(0, true)), Offer::Queued);
        assert_eq!(s.take().unwrap().seq, 0);
        assert_eq!(s.offer(f(1, false)), Offer::Queued);
        // writer didn't take #1 in time
        assert_eq!(s.offer(f(2, false)), Offer::DroppedNeedKeyframe);
        assert!(s.take().is_none(), "broken chain must not be sent");
        assert_eq!(s.offer(f(3, false)), Offer::WaitingForKeyframe);
        assert!(s.take().is_none());
        assert_eq!(s.offer(f(4, true)), Offer::Queued);
        assert_eq!(s.take().unwrap().seq, 4);
        assert_eq!(s.offer(f(5, false)), Offer::Queued, "chain healed");
        assert_eq!(s.dropped, 3);
    }

    #[test]
    fn keyframe_replaces_unsent_frame() {
        let mut s = Slot::new();
        s.offer(f(0, true));
        s.take();
        assert_eq!(s.offer(f(1, false)), Offer::Queued);
        assert_eq!(s.offer(f(2, true)), Offer::Queued);
        assert_eq!(s.take().unwrap().seq, 2);
        assert_eq!(s.dropped, 1);
    }

    #[test]
    fn starts_waiting_for_keyframe() {
        let mut s = Slot::new();
        assert_eq!(s.offer(f(0, false)), Offer::WaitingForKeyframe);
        assert_eq!(s.offer(f(1, true)), Offer::Queued);
    }
}
