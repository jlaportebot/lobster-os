//! Pi 5 USB Audio Class (UAC1/UAC2) PCM output ring & packet framing.

/// Supported standard PCM sample rates in Hz.
pub const SAMPLE_RATE_44100: u32 = 44_100;
pub const SAMPLE_RATE_48000: u32 = 48_000;
/// Maximum PCM samples buffered in the software ring (stereo S16_LE).
pub const PCM_RING_SAMPLES: usize = 1024;
/// Bytes per stereo S16_LE frame.
pub const STEREO_S16_FRAME_BYTES: usize = 4;

/// Audio stream configuration for USB isochronous output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    pub sample_rate_hz: u32,
    pub channels: u8,
}

impl AudioFormat {
    /// Standard 48 kHz stereo S16_LE format.
    pub const STEREO_48K: Self = Self {
        sample_rate_hz: SAMPLE_RATE_48000,
        channels: 2,
    };

    /// Computes bytes per 1 ms USB full-speed isochronous frame.
    #[must_use]
    pub const fn bytes_per_ms(&self) -> usize {
        let frames_per_ms = (self.sample_rate_hz / 1000) as usize;
        frames_per_ms * (self.channels as usize) * 2
    }
}

/// Fixed-size ring buffer of S16_LE PCM samples for USB audio output.
pub struct PcmRing {
    buf: [i16; PCM_RING_SAMPLES],
    read_pos: usize,
    write_pos: usize,
    count: usize,
}

impl Default for PcmRing {
    fn default() -> Self {
        Self::new()
    }
}

impl PcmRing {
    /// Creates an empty PCM ring buffer.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: [0; PCM_RING_SAMPLES],
            read_pos: 0,
            write_pos: 0,
            count: 0,
        }
    }

    /// Number of samples currently queued.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.count
    }

    /// Returns true if no samples are queued.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Pushes as many samples as fit, returning the number accepted.
    pub fn push(&mut self, samples: &[i16]) -> usize {
        let space = PCM_RING_SAMPLES - self.count;
        let to_write = samples.len().min(space);
        for &sample in &samples[..to_write] {
            self.buf[self.write_pos] = sample;
            self.write_pos = (self.write_pos + 1) % PCM_RING_SAMPLES;
        }
        self.count += to_write;
        to_write
    }

    /// Pops up to `out.len()` samples, returning the number written.
    pub fn pop(&mut self, out: &mut [i16]) -> usize {
        let to_read = out.len().min(self.count);
        for slot in &mut out[..to_read] {
            *slot = self.buf[self.read_pos];
            self.read_pos = (self.read_pos + 1) % PCM_RING_SAMPLES;
        }
        self.count -= to_read;
        to_read
    }

    /// Packs up to one packet of S16_LE samples into `pkt` as little-endian bytes.
    pub fn fill_uac_packet(&mut self, pkt: &mut [u8]) -> usize {
        let max_samples = pkt.len() / 2;
        let mut written = 0;
        for i in 0..max_samples {
            if self.count == 0 {
                break;
            }
            let sample = self.buf[self.read_pos];
            self.read_pos = (self.read_pos + 1) % PCM_RING_SAMPLES;
            self.count -= 1;
            let bytes = sample.to_le_bytes();
            pkt[i * 2] = bytes[0];
            pkt[i * 2 + 1] = bytes[1];
            written += 2;
        }
        written
    }
}

/// Duplicates mono S16_LE samples into interleaved stereo frames.
pub fn mono_to_stereo(mono: &[i16], stereo: &mut [i16]) -> usize {
    let frames = mono.len().min(stereo.len() / 2);
    for (i, &sample) in mono[..frames].iter().enumerate() {
        stereo[i * 2] = sample;
        stereo[i * 2 + 1] = sample;
    }
    frames * 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_uac_bytes_per_ms() {
        assert_eq!(AudioFormat::STEREO_48K.bytes_per_ms(), 192);
        let fmt_44k = AudioFormat {
            sample_rate_hz: SAMPLE_RATE_44100,
            channels: 1,
        };
        assert_eq!(fmt_44k.bytes_per_ms(), 88);
    }

    #[test]
    fn ring_pushes_pops_and_packs_uac_packet() {
        let mut ring = PcmRing::new();
        assert!(ring.is_empty());
        let mono = [100i16, -200, 300];
        let mut stereo = [0i16; 6];
        let n = mono_to_stereo(&mono, &mut stereo);
        assert_eq!(n, 6);
        assert_eq!(ring.push(&stereo), 6);
        assert_eq!(ring.len(), 6);

        let mut pkt = [0u8; 8];
        assert_eq!(ring.fill_uac_packet(&mut pkt), 8);
        assert_eq!(i16::from_le_bytes([pkt[0], pkt[1]]), 100);
        assert_eq!(i16::from_le_bytes([pkt[2], pkt[3]]), 100);
        assert_eq!(i16::from_le_bytes([pkt[4], pkt[5]]), -200);
        assert_eq!(ring.len(), 2);

        let mut tail = [0i16; 4];
        assert_eq!(ring.pop(&mut tail), 2);
        assert_eq!(tail[..2], [300, 300]);
        assert!(ring.is_empty());
    }
}
