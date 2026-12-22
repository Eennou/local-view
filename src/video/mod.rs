mod bitstream;
mod codec;
#[allow(dead_code)]
mod hevc_parser;
pub(crate) mod vulkan_probe;
pub mod vulkan;
mod worker;
pub use bitstream::independent;
pub use codec::{valid, Codec, Codecs, Format};
pub use worker::Sender;
#[cfg(windows)]
mod media_foundation;
#[cfg(target_os = "linux")]
mod vaapi;

#[cfg(windows)]
pub use media_foundation::{Decoder, EncoderFactory};
#[cfg(target_os = "linux")]
pub use vaapi::{Decoder, EncoderFactory};

pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub nv12: Vec<u8>,
}
