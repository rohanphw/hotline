//! A minimal Ogg writer for a single Opus stream (RFC 3533, RFC 7845).

use std::io::{self, Write};

/// Most packets on one page: 50 packets of 20 ms make a page per second.
const PACKETS_PER_PAGE: usize = 50;

const CONTINUED: u8 = 0x01;
const FIRST: u8 = 0x02;
const LAST: u8 = 0x04;

/// Ogg's checksum: CRC-32 with polynomial 0x04c11db7, no reflection, zero
/// start value and no final inversion.
pub fn crc(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut ix = 0;
        while ix < 256 {
            let mut value = (ix as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                value = if value & 0x8000_0000 != 0 { (value << 1) ^ 0x04c1_1db7 } else { value << 1 };
                bit += 1;
            }
            table[ix] = value;
            ix += 1;
        }
        table
    };
    bytes.iter().fold(0u32, |crc, byte| (crc << 8) ^ TABLE[((crc >> 24) as u8 ^ byte) as usize])
}

/// Writes an Opus stream as Ogg pages. Every packet starts and ends on the
/// same page, so no page is ever a continuation.
pub struct OpusStream<W: Write> {
    out: W,
    serial: u32,
    sequence: u32,
    /// Audio packets waiting for their page, with the stream position
    /// (in decoded 48 kHz samples) at the end of each.
    pending: Vec<(Vec<u8>, u64)>,
}

impl<W: Write> OpusStream<W> {
    /// Start a mono stream: writes the two header pages.
    pub fn begin(out: W, serial: u32, pre_skip: u16, input_rate: u32) -> io::Result<Self> {
        let mut stream = OpusStream { out, serial, sequence: 0, pending: Vec::new() };

        let mut head = Vec::with_capacity(19);
        head.extend_from_slice(b"OpusHead");
        head.push(1); // version
        head.push(1); // channels
        head.extend_from_slice(&pre_skip.to_le_bytes());
        head.extend_from_slice(&input_rate.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes()); // output gain
        head.push(0); // channel mapping family: mono or stereo
        stream.page(FIRST, 0, &[&head])?;

        let vendor = crate::theme::APP_NAME.as_bytes();
        let mut tags = Vec::new();
        tags.extend_from_slice(b"OpusTags");
        tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        tags.extend_from_slice(vendor);
        tags.extend_from_slice(&0u32.to_le_bytes()); // no comments
        stream.page(0, 0, &[&tags])?;
        Ok(stream)
    }

    /// Add one Opus packet; `position` is the number of samples a decoder
    /// has produced by the end of this packet (the pre-skip included).
    pub fn packet(&mut self, data: Vec<u8>, position: u64) -> io::Result<()> {
        // One packet is always held back so the last page can be marked.
        if self.pending.len() >= PACKETS_PER_PAGE {
            self.flush(0)?;
        }
        self.pending.push((data, position));
        Ok(())
    }

    /// Write what is left as the final page. `position` trims the padding
    /// of the last frame: pre-skip plus the samples that were really recorded.
    pub fn end(mut self, position: u64) -> io::Result<W> {
        if let Some(last) = self.pending.last_mut() {
            last.1 = position;
        }
        self.flush(LAST)?;
        self.out.flush()?;
        Ok(self.out)
    }

    fn flush(&mut self, flags: u8) -> io::Result<()> {
        let pending = std::mem::take(&mut self.pending);
        let position = pending.last().map(|(_, position)| *position).unwrap_or(0);
        let packets: Vec<&[u8]> = pending.iter().map(|(data, _)| data.as_slice()).collect();
        self.page(flags, position, &packets)
    }

    fn page(&mut self, flags: u8, position: u64, packets: &[&[u8]]) -> io::Result<()> {
        debug_assert_eq!(flags & CONTINUED, 0);
        // Lacing: a packet is cut into 255-byte segments and ends with a
        // shorter one (possibly empty).
        let mut lacing = Vec::new();
        for packet in packets {
            lacing.extend(std::iter::repeat_n(255u8, packet.len() / 255));
            lacing.push((packet.len() % 255) as u8);
        }
        if lacing.len() > 255 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "too much audio for one Ogg page"));
        }
        let mut page = Vec::with_capacity(27 + lacing.len() + packets.iter().map(|p| p.len()).sum::<usize>());
        page.extend_from_slice(b"OggS");
        page.push(0); // stream structure version
        page.push(flags);
        page.extend_from_slice(&position.to_le_bytes());
        page.extend_from_slice(&self.serial.to_le_bytes());
        page.extend_from_slice(&self.sequence.to_le_bytes());
        page.extend_from_slice(&[0; 4]); // checksum, filled in below
        page.push(lacing.len() as u8);
        page.extend_from_slice(&lacing);
        for packet in packets {
            page.extend_from_slice(packet);
        }
        let checksum = crc(&page);
        page[22..26].copy_from_slice(&checksum.to_le_bytes());
        self.sequence += 1;
        self.out.write_all(&page)
    }
}

/// Reading pages back, to check what the writer produced.
#[cfg(test)]
pub mod read {
    use super::crc;

    #[derive(Debug)]
    pub struct Page {
        pub flags: u8,
        pub position: u64,
        pub serial: u32,
        pub sequence: u32,
        pub checksum_ok: bool,
        pub packets: Vec<Vec<u8>>,
    }

    /// Split a file into pages. Panics on anything that is not a page.
    pub fn pages(mut bytes: &[u8]) -> Vec<Page> {
        let mut pages = Vec::new();
        while !bytes.is_empty() {
            assert_eq!(&bytes[..4], b"OggS", "page does not start with the capture pattern");
            assert_eq!(bytes[4], 0, "unknown stream structure version");
            let segments = bytes[26] as usize;
            let lacing = &bytes[27..27 + segments];
            let body: usize = lacing.iter().map(|l| *l as usize).sum();
            let length = 27 + segments + body;
            let mut zeroed = bytes[..length].to_vec();
            zeroed[22..26].fill(0);
            let stored = u32::from_le_bytes(bytes[22..26].try_into().unwrap());

            let mut packets = Vec::new();
            let mut packet = Vec::new();
            let mut at = 27 + segments;
            for size in lacing {
                packet.extend_from_slice(&bytes[at..at + *size as usize]);
                at += *size as usize;
                if *size < 255 {
                    packets.push(std::mem::take(&mut packet));
                }
            }
            assert!(packet.is_empty(), "a packet runs past the end of its page");
            pages.push(Page {
                flags: bytes[5],
                position: u64::from_le_bytes(bytes[6..14].try_into().unwrap()),
                serial: u32::from_le_bytes(bytes[14..18].try_into().unwrap()),
                sequence: u32::from_le_bytes(bytes[18..22].try_into().unwrap()),
                checksum_ok: crc(&zeroed) == stored,
                packets,
            });
            bytes = &bytes[length..];
        }
        pages
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_matches_the_ogg_polynomial() {
        assert_eq!(crc(b""), 0);
        // One byte is its own table entry: 0x01 gives the polynomial.
        assert_eq!(crc(&[1]), 0x04c1_1db7);
        // CRC-32/MPEG-2 without the all-ones start is what Ogg uses; the
        // well-known check value for that family with a zero start value.
        assert_eq!(crc(b"123456789"), 0x89a1_897f);
    }

    #[test]
    fn header_pages_are_laid_out_as_the_spec_says() {
        let stream = OpusStream::begin(Vec::new(), 77, 312, 48_000).unwrap();
        let bytes = stream.end(312).unwrap();
        let pages = read::pages(&bytes);
        assert_eq!(pages.len(), 3);
        assert!(pages.iter().all(|p| p.checksum_ok && p.serial == 77));
        assert_eq!(pages.iter().map(|p| p.sequence).collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(pages[0].flags, FIRST);
        let head = &pages[0].packets[0];
        assert_eq!(head.len(), 19);
        assert_eq!(&head[..8], b"OpusHead");
        assert_eq!((head[8], head[9]), (1, 1));
        assert_eq!(u16::from_le_bytes([head[10], head[11]]), 312);
        assert_eq!(u32::from_le_bytes(head[12..16].try_into().unwrap()), 48_000);
        assert_eq!(&pages[1].packets[0][..8], b"OpusTags");
        assert_eq!((pages[0].position, pages[1].position), (0, 0));
        // Nothing was recorded: the stream still ends properly.
        assert_eq!(pages[2].flags, LAST);
        assert!(pages[2].packets.is_empty());
    }

    #[test]
    fn packets_keep_their_bytes_and_positions() {
        let mut stream = OpusStream::begin(Vec::new(), 1, 0, 48_000).unwrap();
        // Sizes around the 255-byte lacing boundary, and more than one page's worth.
        let sizes = [0usize, 1, 254, 255, 256, 510, 700];
        let packets: Vec<Vec<u8>> =
            (0..120).map(|ix| (0..sizes[ix % sizes.len()]).map(|b| (b + ix) as u8).collect()).collect();
        for (ix, packet) in packets.iter().enumerate() {
            stream.packet(packet.clone(), (ix as u64 + 1) * 960).unwrap();
        }
        let bytes = stream.end(120 * 960 - 100).unwrap();
        let pages = read::pages(&bytes);
        assert!(pages.iter().all(|p| p.checksum_ok));
        let audio = &pages[2..];
        assert_eq!(audio.len(), 3);
        assert_eq!(audio[0].packets.len(), 50);
        assert_eq!(audio[0].position, 50 * 960);
        assert_eq!(audio[1].position, 100 * 960);
        assert_eq!(audio[2].position, 120 * 960 - 100);
        assert_eq!(audio.iter().map(|p| p.flags).collect::<Vec<_>>(), [0, 0, LAST]);
        let read: Vec<Vec<u8>> = audio.iter().flat_map(|p| p.packets.clone()).collect();
        assert_eq!(read, packets);
    }
}
