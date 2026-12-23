pub use crate::config::VideoCodec as Codec;

// Offer just one opened encoder at a time. This also works on devices
// which cannot keep several hardware sessions open at once.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Codecs(pub u8);
impl Codecs {
    pub const ALL: Self = Self(7);
    pub fn next(&mut self) -> Option<Codec> {
        self.next_in_order(&crate::config::VIDEO_CODEC_PRIORITY)
    }

    fn next_in_order(&mut self, priority: &[Codec]) -> Option<Codec> {
        let c = priority
            .into_iter()
            .copied()
            .find(|&c| self.0 & c as u8 != 0)?;
        self.0 &= !(c as u8);
        Some(c)
    }
}

#[test]
fn configured_order_and_available_codecs() {
    let priority = [Codec::H264, Codec::Av1, Codec::H265];
    let mut available = Codecs::ALL;
    assert_eq!(available.next_in_order(&priority), Some(Codec::H264));
    assert_eq!(available.next_in_order(&priority), Some(Codec::Av1));
    assert_eq!(available.next_in_order(&priority), Some(Codec::H265));
    assert_eq!(available.next_in_order(&priority), None);
    let mut available = Codecs(Codec::H265 as u8 | Codec::Av1 as u8);
    assert_eq!(available.next_in_order(&priority), Some(Codec::Av1));
    assert_eq!(available.next_in_order(&priority), Some(Codec::H265));
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Format {
    pub codec: Codec,
    pub size: (u32, u32),
}
pub fn valid((w, h): (u32, u32)) -> bool {
    w > 0 && h > 0 && w <= 8192 && h <= 4320 && (w | h) & 1 == 0
}

impl std::fmt::Display for Codec {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::H264 => "H.264",
            Self::H265 => "H.265",
            Self::Av1 => "AV1",
        })
    }
}
