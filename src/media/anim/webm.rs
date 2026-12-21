//! Video stickers: WebM files with VP9 video and a second VP9 stream for
//! transparency, stored alongside each frame. The system video decoder
//! can't do VP9 with alpha, so this reads the container itself and decodes
//! with libvpx, which builds with the call engine link statically.
//! Builds without the call engine show these stickers' still thumbnails.

use std::{ops::Range, path::Path, time::Duration};

#[cfg(calls_engine)]
use super::{Info, fit_in, frame_step, resize_bgra};
use super::Decoder;

pub const AVAILABLE: bool = cfg!(calls_engine);

// ---------------------------------------------------------------------------
// Container
// ---------------------------------------------------------------------------

const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TIMECODE_SCALE: u32 = 0x2A_D7B1;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const TRACK_NUMBER: u32 = 0xD7;
const CODEC_ID: u32 = 0x86;
const VIDEO: u32 = 0xE0;
const PIXEL_WIDTH: u32 = 0xB0;
const PIXEL_HEIGHT: u32 = 0xBA;
const CLUSTER: u32 = 0x1F43_B675;
const TIMECODE: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
const BLOCK_ADDITIONS: u32 = 0x75A1;
const BLOCK_MORE: u32 = 0xA6;
const BLOCK_ADD_ID: u32 = 0xEE;
const BLOCK_ADDITIONAL: u32 = 0xA5;

/// One coded picture: byte ranges into the file.
#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    pub time_ms: f64,
    pub data: Range<usize>,
    pub alpha: Option<Range<usize>>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Movie {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub packets: Vec<Packet>,
}

/// An EBML variable-length number at `at`: (value, length). IDs keep their
/// marker bit; sizes drop it.
fn vint(data: &[u8], at: usize, keep_marker: bool) -> Option<(u64, usize)> {
    let first = *data.get(at)?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let mut value = if keep_marker { first as u64 } else { (first as u64) & ((1u64 << (8 - len)) - 1) };
    for ix in 1..len {
        value = (value << 8) | *data.get(at + ix)? as u64;
    }
    Some((value, len))
}

/// Child elements of `range`: (id, payload range). An unknown size runs to
/// the end of the parent.
/// Every range returned lies within `range` and within `data`
/// (`start <= end <= data.len()`), however damaged the file.
fn children(data: &[u8], range: Range<usize>) -> Vec<(u32, Range<usize>)> {
    let mut out = Vec::new();
    let limit = range.end.min(data.len());
    let mut at = range.start;
    while at < limit {
        let Some((id, id_len)) = vint(data, at, true) else { break };
        let Some((size, size_len)) = vint(data, at + id_len, false) else { break };
        let start = at + id_len + size_len;
        // A header running past its parent: the rest is damaged.
        if start > limit {
            break;
        }
        let unknown = size == (1u64 << (7 * size_len)) - 1;
        let end = if unknown { limit } else { start.saturating_add(usize::try_from(size).unwrap_or(usize::MAX)).min(limit) };
        out.push((id as u32, start..end));
        at = end;
    }
    out
}

/// The bytes of `range`, or none when it does not lie within `data`.
fn bytes<'a>(data: &'a [u8], range: &Range<usize>) -> &'a [u8] {
    data.get(range.clone()).unwrap_or(&[])
}

/// A big-endian unsigned number (its last eight bytes, for oversized ones).
fn uint(data: &[u8], range: &Range<usize>) -> u64 {
    bytes(data, range).iter().fold(0, |v, b| (v << 8) | *b as u64)
}

/// A block's track number and picture, skipping laced blocks (not used for video).
fn block(data: &[u8], range: &Range<usize>) -> Option<(u64, i16, Range<usize>)> {
    if range.end > data.len() || range.start > range.end {
        return None;
    }
    let (track, len) = vint(data, range.start, false)?;
    let at = range.start + len;
    // Track number, timecode and flags must fit inside the block.
    if at + 3 > range.end {
        return None;
    }
    let time = i16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?]);
    let flags = *data.get(at + 2)?;
    if flags & 0x06 != 0 {
        return None;
    }
    Some((track, time, at + 3..range.end))
}

pub fn parse(data: &[u8]) -> Option<Movie> {
    let top = children(data, 0..data.len());
    let segment = top.iter().find(|(id, _)| *id == SEGMENT)?.1.clone();
    let mut movie = Movie::default();
    let mut scale_ns = 1_000_000u64;
    let mut video_track = None;
    let mut clusters = Vec::new();
    for (id, range) in children(data, segment) {
        match id {
            INFO => {
                if let Some((_, r)) = children(data, range).into_iter().find(|(id, _)| *id == TIMECODE_SCALE) {
                    scale_ns = uint(data, &r).max(1);
                }
            }
            TRACKS => {
                for (_, entry) in children(data, range).into_iter().filter(|(id, _)| *id == TRACK_ENTRY) {
                    let fields = children(data, entry);
                    let Some((_, video)) = fields.iter().find(|(id, _)| *id == VIDEO) else { continue };
                    let number = fields.iter().find(|(id, _)| *id == TRACK_NUMBER).map(|(_, r)| uint(data, r));
                    if let Some((_, r)) = fields.iter().find(|(id, _)| *id == CODEC_ID) {
                        movie.codec = String::from_utf8_lossy(bytes(data, r)).trim_end_matches('\0').to_string();
                    }
                    for (id, r) in children(data, video.clone()) {
                        match id {
                            PIXEL_WIDTH => movie.width = uint(data, &r) as u32,
                            PIXEL_HEIGHT => movie.height = uint(data, &r) as u32,
                            _ => {}
                        }
                    }
                    video_track = number;
                    break;
                }
            }
            CLUSTER => clusters.push(range),
            _ => {}
        }
    }
    let track = video_track?;
    let to_ms = |ticks: i64| ticks as f64 * scale_ns as f64 / 1e6;
    for cluster in clusters {
        let items = children(data, cluster);
        let base = items.iter().find(|(id, _)| *id == TIMECODE).map(|(_, r)| uint(data, r) as i64).unwrap_or(0);
        for (id, range) in items {
            let (picture, alpha) = match id {
                SIMPLE_BLOCK => (block(data, &range), None),
                BLOCK_GROUP => {
                    let parts = children(data, range);
                    let picture = parts.iter().find(|(id, _)| *id == BLOCK).and_then(|(_, r)| block(data, r));
                    // The alpha picture is the additional data with id 1.
                    let alpha = parts
                        .iter()
                        .filter(|(id, _)| *id == BLOCK_ADDITIONS)
                        .flat_map(|(_, r)| children(data, r.clone()))
                        .filter(|(id, _)| *id == BLOCK_MORE)
                        .find_map(|(_, more)| {
                            let fields = children(data, more);
                            let add_id = fields.iter().find(|(id, _)| *id == BLOCK_ADD_ID).map(|(_, r)| uint(data, r)).unwrap_or(1);
                            let payload = fields.iter().find(|(id, _)| *id == BLOCK_ADDITIONAL)?.1.clone();
                            (add_id == 1).then_some(payload)
                        });
                    (picture, alpha)
                }
                _ => continue,
            };
            if let Some((number, time, data_range)) = picture.filter(|(number, _, _)| *number == track) {
                let _ = number;
                movie.packets.push(Packet { time_ms: to_ms(base + time as i64), data: data_range, alpha });
            }
        }
    }
    movie.packets.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
    (!movie.packets.is_empty()).then_some(movie)
}

/// Time per picture: the typical gap between timestamps.
pub fn frame_time(movie: &Movie) -> Duration {
    let mut gaps: Vec<f64> = movie.packets.windows(2).map(|w| w[1].time_ms - w[0].time_ms).filter(|g| *g > 0.).collect();
    gaps.sort_by(f64::total_cmp);
    let ms = gaps.get(gaps.len() / 2).copied().unwrap_or(1000. / 30.).clamp(5., 1000.);
    Duration::from_secs_f64(ms / 1000.)
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

#[cfg(not(calls_engine))]
pub fn open(_path: &Path, _box_w: u32, _box_h: u32) -> Option<Box<dyn Decoder>> {
    None
}

#[cfg(calls_engine)]
pub fn open(path: &Path, box_w: u32, box_h: u32) -> Option<Box<dyn Decoder>> {
    open_bytes(std::fs::read(path).ok()?, box_w, box_h)
}

#[cfg(calls_engine)]
fn open_bytes(data: Vec<u8>, box_w: u32, box_h: u32) -> Option<Box<dyn Decoder>> {
    let movie = parse(&data)?;
    if movie.codec != "V_VP9" && movie.codec != "V_VP8" {
        return None;
    }
    let file_time = frame_time(&movie);
    let step = frame_step(1. / file_time.as_secs_f32());
    let mut decoder = WebmDecoder {
        vp9: movie.codec == "V_VP9",
        color: vpx::Codec::new(movie.codec == "V_VP9")?,
        alpha: vpx::Codec::new(movie.codec == "V_VP9")?,
        info: Info { frames: 0, frame_time: file_time * step as u32, width: 1, height: 1 },
        next: 0,
        step,
        data,
        movie,
    };
    // The first picture tells the real size.
    let (w, h) = decoder.decode_next(true).map(|(w, h, _)| (w, h))?;
    let (width, height) = fit_in(w as f32, h as f32, box_w, box_h);
    decoder.info.width = width;
    decoder.info.height = height;
    decoder.info.frames = decoder.movie.packets.len().div_ceil(step).max(1);
    decoder.reset()?;
    Some(Box::new(decoder))
}

#[cfg(calls_engine)]
struct WebmDecoder {
    vp9: bool,
    color: vpx::Codec,
    alpha: vpx::Codec,
    info: Info,
    /// Next packet to feed the decoder.
    next: usize,
    step: usize,
    data: Vec<u8>,
    movie: Movie,
}

#[cfg(calls_engine)]
impl WebmDecoder {
    fn reset(&mut self) -> Option<()> {
        self.color = vpx::Codec::new(self.vp9)?;
        self.alpha = vpx::Codec::new(self.vp9)?;
        self.next = 0;
        Some(())
    }

    /// Feed the next packet; with `convert`, return its picture as BGRA.
    fn decode_next(&mut self, convert: bool) -> Option<(u32, u32, Vec<u8>)> {
        let packet = self.movie.packets.get(self.next)?.clone();
        self.next += 1;
        let color = self.color.decode(self.data.get(packet.data.clone())?)?;
        let alpha = packet.alpha.as_ref().and_then(|r| self.alpha.decode(self.data.get(r.clone())?));
        if !convert {
            return Some((0, 0, Vec::new()));
        }
        Some((color.width, color.height, color.to_bgra(alpha.as_ref())))
    }
}

#[cfg(calls_engine)]
impl Decoder for WebmDecoder {
    fn info(&self) -> Info {
        self.info
    }

    fn frame(&mut self, index: usize) -> Option<Vec<u8>> {
        let target = (index * self.step).min(self.movie.packets.len().checked_sub(1)?);
        if target < self.next {
            self.reset()?;
        }
        while self.next < target {
            self.decode_next(false)?;
        }
        let (w, h, bgra) = self.decode_next(true)?;
        Some(resize_bgra(&bgra, w, h, self.info.width, self.info.height))
    }
}

#[cfg(calls_engine)]
mod vpx {
    //! The few libvpx calls needed to decode VP8/VP9 pictures.

    use std::ffi::{c_int, c_long, c_uint, c_void};

    /// `VPX_DECODER_ABI_VERSION` for libvpx 1.x (image 5 + codec 4 + decoder 3).
    const ABI: c_int = 12;
    const IMG_FMT_HIGHBITDEPTH: c_int = 0x800;

    #[repr(C)]
    struct Image {
        fmt: c_int,
        cs: c_int,
        range: c_int,
        w: c_uint,
        h: c_uint,
        bit_depth: c_uint,
        d_w: c_uint,
        d_h: c_uint,
        r_w: c_uint,
        r_h: c_uint,
        x_chroma_shift: c_uint,
        y_chroma_shift: c_uint,
        planes: [*mut u8; 4],
        stride: [c_int; 4],
    }

    unsafe extern "C" {
        fn vpx_codec_vp9_dx() -> *const c_void;
        fn vpx_codec_vp8_dx() -> *const c_void;
        fn vpx_codec_dec_init_ver(ctx: *mut c_void, iface: *const c_void, cfg: *const c_void, flags: c_long, ver: c_int) -> c_int;
        fn vpx_codec_decode(ctx: *mut c_void, data: *const u8, size: c_uint, user: *mut c_void, deadline: c_long) -> c_int;
        fn vpx_codec_get_frame(ctx: *mut c_void, iter: *mut *const c_void) -> *const Image;
        fn vpx_codec_destroy(ctx: *mut c_void) -> c_int;
    }

    /// A decoder context. `vpx_codec_ctx_t` is 56 bytes; it lives boxed so
    /// it never moves while libvpx holds on to it.
    pub struct Codec(Box<[u64; 16]>);

    // Only ever used by one thread at a time.
    unsafe impl Send for Codec {}

    /// One decoded picture's planes, copied out.
    pub struct Picture {
        pub width: u32,
        pub height: u32,
        y: Vec<u8>,
        u: Vec<u8>,
        v: Vec<u8>,
        chroma_w: usize,
        chroma_shift_x: u32,
        chroma_shift_y: u32,
    }

    impl Codec {
        pub fn new(vp9: bool) -> Option<Codec> {
            let mut ctx = Box::new([0u64; 16]);
            let iface = unsafe { if vp9 { vpx_codec_vp9_dx() } else { vpx_codec_vp8_dx() } };
            let status = unsafe { vpx_codec_dec_init_ver(ctx.as_mut_ptr().cast(), iface, std::ptr::null(), 0, ABI) };
            (status == 0).then_some(Codec(ctx))
        }

        pub fn decode(&mut self, packet: &[u8]) -> Option<Picture> {
            let ctx = self.0.as_mut_ptr().cast::<c_void>();
            unsafe {
                if vpx_codec_decode(ctx, packet.as_ptr(), packet.len() as c_uint, std::ptr::null_mut(), 0) != 0 {
                    return None;
                }
                let mut iter: *const c_void = std::ptr::null();
                let image = vpx_codec_get_frame(ctx, &mut iter);
                let image = image.as_ref()?;
                if image.fmt & IMG_FMT_HIGHBITDEPTH != 0 || image.d_w == 0 || image.d_h == 0 || image.d_w > 4096 || image.d_h > 4096 {
                    return None;
                }
                let (w, h) = (image.d_w as usize, image.d_h as usize);
                let (cw, ch) = ((w + (1 << image.x_chroma_shift) - 1) >> image.x_chroma_shift, (h + (1 << image.y_chroma_shift) - 1) >> image.y_chroma_shift);
                let plane = |ix: usize, pw: usize, ph: usize| -> Vec<u8> {
                    let mut out = Vec::with_capacity(pw * ph);
                    for row in 0..ph {
                        let start = image.planes[ix].add(row * image.stride[ix] as usize);
                        out.extend_from_slice(std::slice::from_raw_parts(start, pw));
                    }
                    out
                };
                Some(Picture {
                    width: w as u32,
                    height: h as u32,
                    y: plane(0, w, h),
                    u: plane(1, cw, ch),
                    v: plane(2, cw, ch),
                    chroma_w: cw,
                    chroma_shift_x: image.x_chroma_shift,
                    chroma_shift_y: image.y_chroma_shift,
                })
            }
        }
    }

    impl Drop for Codec {
        fn drop(&mut self) {
            unsafe {
                vpx_codec_destroy(self.0.as_mut_ptr().cast());
            }
        }
    }

    impl Picture {
        /// BT.601 limited-range YUV to BGRA; alpha from the alpha picture's
        /// luma, or opaque.
        pub fn to_bgra(&self, alpha: Option<&Picture>) -> Vec<u8> {
            let (w, h) = (self.width as usize, self.height as usize);
            let shift_x = self.chroma_shift_x;
            let alpha = alpha.filter(|a| a.width == self.width && a.height == self.height);
            let mut out = vec![0u8; w * h * 4];
            for y in 0..h {
                let crow = (y >> self.chroma_shift_y) * self.chroma_w;
                for x in 0..w {
                    let c = crow + (x >> shift_x);
                    let yy = (self.y[y * w + x] as f32 - 16.) * 1.164;
                    let (u, v) = (self.u[c] as f32 - 128., self.v[c] as f32 - 128.);
                    let r = yy + 1.596 * v;
                    let g = yy - 0.813 * v - 0.391 * u;
                    let b = yy + 2.018 * u;
                    let o = (y * w + x) * 4;
                    out[o] = b.clamp(0., 255.) as u8;
                    out[o + 1] = g.clamp(0., 255.) as u8;
                    out[o + 2] = r.clamp(0., 255.) as u8;
                    out[o + 3] = alpha.map(|a| a.y[y * w + x]).unwrap_or(255);
                }
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An element: id bytes, one-byte size, payload.
    fn el(id: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.push(0x80 | payload.len() as u8);
        out.extend_from_slice(payload);
        out
    }

    fn block_payload(track: u8, time: i16, picture: &[u8]) -> Vec<u8> {
        let mut out = vec![0x80 | track];
        out.extend_from_slice(&time.to_be_bytes());
        out.push(0x80);
        out.extend_from_slice(picture);
        out
    }

    #[test]
    fn reads_pictures_and_their_alpha_from_a_webm() {
        let track = el(&[0xAE], &[el(&[0xD7], &[1]), el(&[0x86], b"V_VP9"), el(&[0xE0], &[el(&[0xB0], &[0x02, 0x00]).as_slice(), el(&[0xBA], &[0x02, 0x00]).as_slice()].concat())].concat());
        let tracks = el(&[0x16, 0x54, 0xAE, 0x6B], &track);
        let more = el(&[0xA6], &[el(&[0xEE], &[1]), el(&[0xA5], b"AL")].concat());
        let group = el(&[0xA0], &[el(&[0xA1], &block_payload(1, 33, b"P2")), el(&[0x75, 0xA1], &more)].concat());
        let cluster = el(
            &[0x1F, 0x43, 0xB6, 0x75],
            &[el(&[0xE7], &[0]), el(&[0xA3], &block_payload(1, 0, b"P1")), group, el(&[0xA3], &block_payload(2, 10, b"XX"))].concat(),
        );
        let mut file = el(&[0x1A, 0x45, 0xDF, 0xA3], &[]);
        file.extend(el(&[0x18, 0x53, 0x80, 0x67], &[tracks, cluster].concat()));

        let movie = parse(&file).unwrap();
        assert_eq!((movie.codec.as_str(), movie.width, movie.height), ("V_VP9", 512, 512));
        assert_eq!(movie.packets.len(), 2);
        assert_eq!(&file[movie.packets[0].data.clone()], b"P1");
        assert!(movie.packets[0].alpha.is_none());
        assert_eq!(&file[movie.packets[1].data.clone()], b"P2");
        assert_eq!(movie.packets[1].alpha.as_ref().map(|r| &file[r.clone()]), Some(&b"AL"[..]));
        assert_eq!(movie.packets[1].time_ms, 33.);
        assert_eq!(frame_time(&movie), Duration::from_millis(33));
        assert!(parse(b"\x1a\x45\xdf\xa3\x80").is_none());
    }

    fn sample_file() -> Vec<u8> {
        let track = el(&[0xAE], &[el(&[0xD7], &[1]), el(&[0x86], b"V_VP9"), el(&[0xE0], &[el(&[0xB0], &[0x02, 0x00]).as_slice(), el(&[0xBA], &[0x02, 0x00]).as_slice()].concat())].concat());
        let tracks = el(&[0x16, 0x54, 0xAE, 0x6B], &track);
        let more = el(&[0xA6], &[el(&[0xEE], &[1]), el(&[0xA5], b"ALPHA")].concat());
        let group = el(&[0xA0], &[el(&[0xA1], &block_payload(1, 33, &[0x82, 0x49, 0x83, 0x42, 0x00])), el(&[0x75, 0xA1], &more)].concat());
        let cluster = el(
            &[0x1F, 0x43, 0xB6, 0x75],
            &[el(&[0xE7], &[0]), el(&[0xA3], &block_payload(1, 0, &[0x82, 0x49, 0x83, 0x42, 0x00, 0x01])), group].concat(),
        );
        let mut file = el(&[0x1A, 0x45, 0xDF, 0xA3], &[]);
        file.extend(el(&[0x18, 0x53, 0x80, 0x67], &[tracks, cluster].concat()));
        file
    }

    /// Every range handed out lies within the file.
    fn check(file: &[u8]) {
        if let Some(movie) = parse(file) {
            for packet in &movie.packets {
                assert!(packet.data.start <= packet.data.end && packet.data.end <= file.len());
                if let Some(alpha) = &packet.alpha {
                    assert!(alpha.start <= alpha.end && alpha.end <= file.len());
                }
            }
            let _ = frame_time(&movie);
        }
        #[cfg(calls_engine)]
        if let Some(mut decoder) = open_bytes(file.to_vec(), 64, 64) {
            for index in 0..decoder.info().frames.min(4) {
                let _ = decoder.frame(index);
            }
        }
    }

    #[test]
    fn damaged_files_are_refused_without_panicking() {
        // An element header that runs past its parent's end.
        let mut past_end = el(&[0x18, 0x53, 0x80, 0x67], &[0x1F, 0x43, 0xB6, 0x75, 0x40]);
        past_end.truncate(past_end.len());
        check(&past_end);
        // A codec id whose size claims more than the file holds.
        check(&[0x18, 0x53, 0x80, 0x67, 0x88, 0xAE, 0x86, 0x86, 0x10, b'V']);
        // A SimpleBlock of three bytes or fewer.
        for len in 0..=3 {
            let cluster = el(&[0x1F, 0x43, 0xB6, 0x75], &el(&[0xA3], &[0x81, 0, 0][..len]));
            let track = el(&[0x16, 0x54, 0xAE, 0x6B], &el(&[0xAE], &[el(&[0xD7], &[1]), el(&[0xE0], &[])].concat()));
            check(&el(&[0x18, 0x53, 0x80, 0x67], &[track, cluster].concat()));
        }
        assert!(block(&[0x81, 0, 0], &(0..3)).is_none());
        assert!(block(&[0x81], &(0..5)).is_none());
    }

    #[test]
    fn hundreds_of_mutations_never_panic() {
        let original = sample_file();
        assert!(parse(&original).is_some());
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..600 {
            let mut file = original.clone();
            match round % 4 {
                // Cut short.
                0 => file.truncate(next() as usize % file.len()),
                // A few bytes changed.
                1 => {
                    for _ in 0..1 + next() % 4 {
                        let at = next() as usize % file.len();
                        file[at] = next() as u8;
                    }
                }
                // Sizes made huge or unknown.
                2 => {
                    let at = next() as usize % file.len();
                    file[at] = [0x01, 0xFF, 0x7F, 0x40, 0x80][next() as usize % 5];
                }
                // Bytes inserted.
                _ => {
                    let at = next() as usize % file.len();
                    for _ in 0..1 + next() % 8 {
                        file.insert(at, next() as u8);
                    }
                }
            }
            check(&file);
        }
    }

    #[test]
    fn sizes_and_ids_decode() {
        assert_eq!(vint(&[0x81], 0, false), Some((1, 1)));
        assert_eq!(vint(&[0x40, 0x02], 0, false), Some((2, 2)));
        assert_eq!(vint(&[0x1A, 0x45, 0xDF, 0xA3], 0, true), Some((0x1A45_DFA3, 4)));
        assert_eq!(vint(&[0x00], 0, false), None);
    }
}
