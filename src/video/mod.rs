mod bitstream;
mod codec;
#[allow(dead_code)]
mod hevc_parser;
pub mod vulkan;
#[cfg(test)]
mod vulkan_probe;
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

// Keep driver startup off the UI thread. A cold start still works if this
// thread doesn't run or the platform has no Vulkan Video support.
pub fn warm_up() {
    let _ = std::thread::Builder::new()
        .name("video-warmup".into())
        .spawn(prepare);
}

pub(super) fn prepare() {
    vulkan::prepare();
    #[cfg(windows)]
    media_foundation::probe_encoders();
}

pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub nv12: Vec<u8>,
}
