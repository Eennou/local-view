#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Codec {
    H264 = 1,
    H265 = 2,
    Av1 = 4,
}

// Offer just one opened encoder at a time. This also works on devices
// which cannot keep several hardware sessions open at once.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Codecs(pub u8);
impl Codecs {
    pub const ALL: Self = Self(7);
    pub fn next(&mut self) -> Option<Codec> {
        let c = [Codec::Av1, Codec::H265, Codec::H264]
            .into_iter()
            .find(|&c| self.0 & c as u8 != 0)?;
        self.0 &= !(c as u8);
        Some(c)
    }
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
