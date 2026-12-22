use crate::{video::Picture, Result};
use kodecs_vaapi::decode;

pub struct Decoder {
    inner: decode::Decoder,
    output: Box<dyn FnMut(Picture) + Send>,
}

impl Decoder {
    pub fn new(output: impl FnMut(Picture) + Send + 'static) -> Result<Self> {
        let inner = decode::Decoder::new(decode::Config::new())
            .map_err(|e| format!("VA-API H.264 decoder: {e:#}"))?;
        Ok(Self {
            inner,
            output: Box::new(output),
        })
    }

    pub fn decode(&mut self, data: &[u8]) -> Result<()> {
        let frames = self
            .inner
            .decode(data, 0)
            .map_err(|e| format!("VA-API decode: {e:#}"))?;
        for frame in frames {
            (self.output)(Picture {
                width: frame.width,
                height: frame.height,
                nv12: frame.data,
            });
        }
        Ok(())
    }
}
