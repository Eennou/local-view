use crate::{config, video::Format, Result};
use kodecs_vaapi::{encode, Color};

pub struct EncoderFactory;
impl EncoderFactory {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }

    pub fn create(
        &self,
        format: Format,
        output: impl FnMut(Vec<u8>) -> Result<()> + 'static,
    ) -> Result<Encoder> {
        let (width, height) = format.size;
        let settings = encode::Config {
            codec: format.codec.into(),
            width,
            height,
            framerate: config::FPS,
            bitrate: config::VIDEO_BITRATE.try_into()?,
            gop: std::num::NonZeroU32::new(config::FPS * 5).ok_or("Invalid frame rate")?,
            qp: None,
            device: None,
            color: Color::BT709,
        };
        let inner = encode::Encoder::new(settings)
            .map_err(|e| format!("VA-API {} encoder: {e:#}", format.codec))?;
        Ok(Encoder {
            inner,
            output: Box::new(output),
        })
    }
}

pub struct Encoder {
    inner: encode::Encoder,
    output: Box<dyn FnMut(Vec<u8>) -> Result<()>>,
}

impl Encoder {
    pub fn encode(&mut self, data: &[u8], _pts: u64, keyframe: bool) -> Result<()> {
        let data = self
            .inner
            .encode_nv12(data, keyframe)
            .map_err(|e| format!("VA-API encode: {e:#}"))?;
        (self.output)(data)?;
        Ok(())
    }
}
