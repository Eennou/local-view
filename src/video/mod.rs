#[cfg(windows)]
mod media_foundation;
#[cfg(target_os = "linux")]
mod vaapi;

#[cfg(windows)]
pub use media_foundation::{Decoder, Encoder, EncoderFactory};
#[cfg(target_os = "linux")]
pub use vaapi::{Decoder, Encoder, EncoderFactory};

pub struct Packet {
    pub data: Vec<u8>,
    pub pts: Option<u64>,
}

pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub nv12: Vec<u8>,
}
