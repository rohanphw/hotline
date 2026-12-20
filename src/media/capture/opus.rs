//! Thin safe wrappers over libopus (compiled in; nothing is loaded at runtime).

use std::ffi::c_int;

use opusic_sys as sys;

pub const RATE: u32 = 48_000;
/// 20 ms at 48 kHz: the frame size voice messages are encoded with.
pub const FRAME: usize = 960;
/// Voice messages are speech: 32 kbit/s, variable rate.
const BITRATE: c_int = 32_000;

pub struct Encoder(*mut sys::OpusEncoder);

// The encoder is plain state behind a pointer and is only used by one thread at a time.
unsafe impl Send for Encoder {}

impl Encoder {
    /// A mono speech encoder.
    pub fn voice() -> Result<Encoder, String> {
        let mut error: c_int = 0;
        let raw = unsafe { sys::opus_encoder_create(RATE as i32, 1, sys::OPUS_APPLICATION_VOIP, &mut error) };
        if raw.is_null() || error != sys::OPUS_OK {
            return Err(format!("could not start the audio encoder ({error})"));
        }
        let encoder = Encoder(raw);
        unsafe {
            sys::opus_encoder_ctl(raw, sys::OPUS_SET_BITRATE_REQUEST, BITRATE);
            sys::opus_encoder_ctl(raw, sys::OPUS_SET_VBR_REQUEST, 1 as c_int);
            sys::opus_encoder_ctl(raw, sys::OPUS_SET_SIGNAL_REQUEST, sys::OPUS_SIGNAL_VOICE);
        }
        Ok(encoder)
    }

    /// Samples the decoder must drop from the start of the stream.
    pub fn lookahead(&self) -> u16 {
        let mut samples: c_int = 0;
        unsafe { sys::opus_encoder_ctl(self.0, sys::OPUS_GET_LOOKAHEAD_REQUEST, &mut samples as *mut c_int) };
        samples.clamp(0, u16::MAX as c_int) as u16
    }

    /// Encode exactly one frame of [`FRAME`] samples into a packet.
    pub fn encode(&mut self, frame: &[i16]) -> Result<Vec<u8>, String> {
        debug_assert_eq!(frame.len(), FRAME);
        let mut packet = vec![0u8; 1500];
        let size = unsafe {
            sys::opus_encode(self.0, frame.as_ptr(), FRAME as c_int, packet.as_mut_ptr(), packet.len() as i32)
        };
        if size < 0 {
            return Err(format!("the audio encoder failed ({size})"));
        }
        packet.truncate(size as usize);
        Ok(packet)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { sys::opus_encoder_destroy(self.0) }
    }
}

/// Decoding is only needed to check what the encoder wrote.
#[cfg(test)]
pub struct Decoder(*mut sys::OpusDecoder);

#[cfg(test)]
impl Decoder {
    pub fn mono() -> Decoder {
        let mut error: c_int = 0;
        let raw = unsafe { sys::opus_decoder_create(RATE as i32, 1, &mut error) };
        assert!(!raw.is_null() && error == sys::OPUS_OK);
        Decoder(raw)
    }

    pub fn decode(&mut self, packet: &[u8]) -> Vec<i16> {
        let mut pcm = vec![0i16; 5760];
        let samples = unsafe {
            sys::opus_decode(self.0, packet.as_ptr(), packet.len() as i32, pcm.as_mut_ptr(), pcm.len() as c_int, 0)
        };
        assert!(samples >= 0, "decode failed: {samples}");
        pcm.truncate(samples as usize);
        pcm
    }
}

#[cfg(test)]
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { sys::opus_decoder_destroy(self.0) }
    }
}
