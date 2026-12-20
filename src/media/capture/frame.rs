//! Camera frames for the round preview: the centre square of each frame,
//! scaled to the video message size.

/// Side of a video message, in pixels. Telegram's round videos are 384x384.
pub const SIDE: usize = 384;

/// Cut the centre square out of a BGRA frame and scale it to `side` pixels,
/// optionally flipped left to right (a preview should act like a mirror).
/// `stride` is the number of bytes per source row. Returns tightly packed BGRA.
pub fn square(source: &[u8], width: usize, height: usize, stride: usize, side: usize, mirror: bool) -> Vec<u8> {
    let mut out = vec![0u8; side * side * 4];
    if width == 0 || height == 0 || side == 0 || stride < width * 4 || source.len() < stride * (height - 1) + width * 4 {
        return out;
    }
    let crop = width.min(height);
    let (left, top) = ((width - crop) / 2, (height - crop) / 2);
    // Fixed point with 16 fractional bits; samples are taken at pixel centres.
    let step = ((crop as u64) << 16) / side as u64;
    let coordinate = |ix: usize| -> (usize, usize, u32) {
        let position = (ix as u64 * step + step / 2).saturating_sub(1 << 15);
        let whole = ((position >> 16) as usize).min(crop - 1);
        (whole, (whole + 1).min(crop - 1), ((position & 0xffff) >> 8) as u32)
    };
    let columns: Vec<(usize, usize, u32)> = (0..side)
        .map(|x| {
            let (a, b, weight) = coordinate(if mirror { side - 1 - x } else { x });
            ((left + a) * 4, (left + b) * 4, weight)
        })
        .collect();
    for (y, row) in out.chunks_exact_mut(side * 4).enumerate() {
        let (a, b, weight_y) = coordinate(y);
        let upper = &source[(top + a) * stride..];
        let lower = &source[(top + b) * stride..];
        for (pixel, (x0, x1, weight_x)) in row.chunks_exact_mut(4).zip(&columns) {
            for channel in 0..3 {
                let mix = |row: &[u8]| {
                    u32::from(row[x0 + channel]) * (256 - weight_x) + u32::from(row[x1 + channel]) * weight_x
                };
                pixel[channel] = ((mix(upper) * (256 - weight_y) + mix(lower) * weight_y) >> 16) as u8;
            }
            pixel[3] = 255;
        }
    }
    out
}

/// Encode tightly packed BGRA pixels as a JPEG (for the message thumbnail).
pub fn jpeg(bgra: &[u8], side: usize) -> Result<Vec<u8>, String> {
    let rgb: Vec<u8> = bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82)
        .encode(&rgb, side as u32, side as u32, image::ExtendedColorType::Rgb8)
        .map_err(|e| format!("could not make the thumbnail: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame whose left half is blue and right half red, with green
    /// rising from top to bottom.
    fn frame(width: usize, height: usize, stride: usize) -> Vec<u8> {
        let mut bytes = vec![0u8; stride * height];
        for y in 0..height {
            for x in 0..width {
                let at = y * stride + x * 4;
                let pixel = if x < width / 2 { [255, 0, 0, 255] } else { [0, 0, 255, 255] };
                bytes[at..at + 4].copy_from_slice(&pixel);
                bytes[at + 1] = (y * 255 / (height - 1)) as u8;
            }
        }
        bytes
    }

    fn pixel(square: &[u8], side: usize, x: usize, y: usize) -> [u8; 4] {
        square[(y * side + x) * 4..][..4].try_into().unwrap()
    }

    #[test]
    fn crops_the_centre_and_scales() {
        // Wider than tall, with padding at the end of each row.
        let source = frame(640, 480, 640 * 4 + 64);
        let out = square(&source, 640, 480, 640 * 4 + 64, SIDE, false);
        assert_eq!(out.len(), SIDE * SIDE * 4);
        // Left is blue, right is red: the split stays in the middle.
        assert_eq!(pixel(&out, SIDE, 10, 100), [255, 66, 0, 255]);
        assert_eq!(pixel(&out, SIDE, SIDE - 10, 100)[2], 255);
        assert_eq!(pixel(&out, SIDE, SIDE / 2 - 4, 0)[0], 255);
        assert_eq!(pixel(&out, SIDE, SIDE / 2 + 4, 0)[2], 255);
        // Green still runs the full height: nothing was cut vertically.
        assert!(pixel(&out, SIDE, 5, 0)[1] <= 1);
        assert!(pixel(&out, SIDE, 5, SIDE - 1)[1] >= 254);
    }

    #[test]
    fn mirrors_left_to_right() {
        let source = frame(640, 480, 640 * 4);
        let out = square(&source, 640, 480, 640 * 4, SIDE, true);
        assert_eq!(pixel(&out, SIDE, 10, 50)[2], 255);
        assert_eq!(pixel(&out, SIDE, SIDE - 10, 50)[0], 255);
    }

    #[test]
    fn handles_portrait_small_and_broken_frames() {
        // Taller than wide: the square comes from the vertical middle.
        let source = frame(100, 300, 400);
        let out = square(&source, 100, 300, 400, 50, false);
        let top = pixel(&out, 50, 0, 0)[1];
        let bottom = pixel(&out, 50, 0, 49)[1];
        assert!((80..=90).contains(&top) && (165..=175).contains(&bottom), "{top} {bottom}");
        // Upscaling a tiny frame doesn't read out of bounds.
        let tiny = frame(2, 2, 8);
        assert_eq!(square(&tiny, 2, 2, 8, 16, false).len(), 16 * 16 * 4);
        // A truncated buffer gives black rather than a crash.
        assert!(square(&source[..100], 100, 300, 400, 8, false).iter().all(|b| *b == 0));
    }

    #[test]
    fn thumbnail_is_a_jpeg() {
        let source = frame(64, 64, 256);
        let bytes = jpeg(&source, 64).unwrap();
        assert_eq!(&bytes[..3], [0xff, 0xd8, 0xff]);
        let decoded = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(decoded.dimensions(), (64, 64));
        // Blue on the left, red on the right (channels were swapped back).
        assert!(decoded.get_pixel(8, 8).0[2] > 200 && decoded.get_pixel(8, 8).0[0] < 60);
        assert!(decoded.get_pixel(56, 8).0[0] > 200 && decoded.get_pixel(56, 8).0[2] < 60);
    }
}
