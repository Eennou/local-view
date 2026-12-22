mod decoder;
mod encoder;

pub use decoder::Decoder;
pub use encoder::EncoderFactory;

impl From<super::Codec> for kodecs_vaapi::Codec {
    fn from(codec: super::Codec) -> Self {
        match codec {
            super::Codec::H264 => Self::H264,
            super::Codec::H265 => Self::H265,
            super::Codec::Av1 => Self::Av1,
        }
    }
}
