use crate::{
    video::{Codec, Format, Picture},
    Result,
};
use kodecs_vaapi::{
    decode, Display, DrmDeviceIterator, UsageHint, VAEntrypoint, VAProfile, VA_FOURCC_NV12,
    VA_RT_FORMAT_YUV420,
};

pub struct Decoder {
    inner: decode::Decoder,
    output: Box<dyn FnMut(Picture) + Send>,
}

impl Decoder {
    pub fn new(format: Format, output: impl FnMut(Picture) + Send + 'static) -> Result<Self> {
        let profile = match format.codec {
            Codec::H264 => VAProfile::VAProfileH264Main,
            Codec::H265 => VAProfile::VAProfileHEVCMain,
            Codec::Av1 => return Err("VA-API AV1 decoding is unavailable".into()),
        };
        let (w, h) = format.size;
        // kodecs creates the final VA context only when the first slice arrives.
        // Check the actual target surface on the same render node up front.
        for node in DrmDeviceIterator::default() {
            let Ok(display) = Display::open_drm_display(&node) else {
                continue;
            };
            if !display
                .query_config_entrypoints(profile)
                .is_ok_and(|v| v.contains(&VAEntrypoint::VAEntrypointVLD))
                || display
                    .create_surfaces(
                        VA_RT_FORMAT_YUV420,
                        Some(VA_FOURCC_NV12),
                        w,
                        h,
                        Some(UsageHint::USAGE_HINT_DECODER),
                        vec![()],
                    )
                    .is_err()
            {
                continue;
            }
            if let Ok(inner) = decode::Decoder::new(decode::Config {
                codec: format.codec.into(),
                device: Some(node),
            }) {
                return Ok(Self {
                    inner,
                    output: Box::new(output),
                });
            }
        }
        Err(format!("No VA-API {} Main decoder for {w}x{h} NV12", format.codec).into())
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
