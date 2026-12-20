//! The little bar chart Telegram shows on a voice message: 100 loudness
//! samples of 5 bits each, packed tightly.

/// Number of bars in a voice message's waveform.
pub const BARS: usize = 100;

/// Pack 5-bit values, least significant bit first: sample `i` occupies bits
/// `5 * i .. 5 * i + 5` of the output.
pub fn pack(levels: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; (levels.len() * 5).div_ceil(8) + 1];
    for (ix, level) in levels.iter().enumerate() {
        let (byte, shift) = (ix * 5 / 8, ix * 5 % 8);
        let value = u16::from(level & 0x1f) << shift;
        out[byte] |= value as u8;
        out[byte + 1] |= (value >> 8) as u8;
    }
    out.pop();
    out
}

/// Reverse of [`pack`].
#[cfg(test)]
pub fn unpack(bytes: &[u8], count: usize) -> Vec<u8> {
    let at = |ix: usize| u16::from(bytes.get(ix).copied().unwrap_or(0));
    (0..count)
        .map(|ix| {
            let (byte, shift) = (ix * 5 / 8, ix * 5 % 8);
            (((at(byte) | at(byte + 1) << 8) >> shift) & 0x1f) as u8
        })
        .collect()
}

/// Reduce a recording's peak levels (one per audio frame, 0..=32767) to the
/// 100 bars, scaled so the loudest moment fills a bar. A quiet recording is
/// not stretched to full height: below a floor it stays low.
pub fn bars(peaks: &[u16]) -> [u8; BARS] {
    let mut out = [0u8; BARS];
    if peaks.is_empty() {
        return out;
    }
    let mut buckets = [0u16; BARS];
    for (ix, peak) in peaks.iter().enumerate() {
        let bucket = (ix * BARS / peaks.len()).min(BARS - 1);
        buckets[bucket] = buckets[bucket].max(*peak);
    }
    // A recording shorter than 100 frames leaves gaps: repeat the last value.
    if peaks.len() < BARS {
        for ix in 0..BARS {
            buckets[ix] = peaks[(ix * peaks.len() / BARS).min(peaks.len() - 1)];
        }
    }
    let loudest = u32::from(buckets.iter().copied().max().unwrap_or(0)).max(2500);
    for (bar, peak) in out.iter_mut().zip(buckets) {
        *bar = (u32::from(peak) * 31 / loudest).min(31) as u8;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_five_bit_samples_lsb_first() {
        assert_eq!(pack(&[1]), [0b0000_0001]);
        assert_eq!(pack(&[0, 1]), [0b0010_0000, 0]);
        assert_eq!(pack(&[31, 31]), [0xff, 0x03]);
        // 0b00001, 0b00010, 0b00011, 0b00100: 20 bits over three bytes.
        //   byte 0 = 010_00001, byte 1 = 0_00011_00, byte 2 = 0000_0010
        assert_eq!(pack(&[1, 2, 3, 4]), [0b0100_0001, 0b0000_1100, 0b0000_0010]);
        // Values wider than 5 bits are masked, not spilled into a neighbour.
        assert_eq!(pack(&[0xff, 0]), [0x1f, 0]);
    }

    #[test]
    fn a_full_waveform_is_63_bytes() {
        let full = pack(&[31; BARS]);
        assert_eq!(full.len(), 63);
        assert!(full[..62].iter().all(|b| *b == 0xff));
        assert_eq!(full[62], 0x0f);
    }

    #[test]
    fn unpack_reverses_pack() {
        let levels: Vec<u8> = (0..BARS).map(|ix| (ix * 7 % 32) as u8).collect();
        assert_eq!(unpack(&pack(&levels), BARS), levels);
    }

    #[test]
    fn bars_follow_the_loudest_moments() {
        // Silence, then a loud second half.
        let mut peaks = vec![0u16; 500];
        peaks.extend(vec![20_000u16; 500]);
        let bars = bars(&peaks);
        assert!(bars[..50].iter().all(|b| *b == 0));
        assert!(bars[50..].iter().all(|b| *b == 31));
        // Near-silence is not blown up to full height.
        assert!(super::bars(&[100; 300]).iter().all(|b| *b <= 1));
        // Short recordings still fill every bar.
        assert!(super::bars(&[9000; 10]).iter().all(|b| *b == 31));
        assert_eq!(super::bars(&[]), [0; BARS]);
    }
}
