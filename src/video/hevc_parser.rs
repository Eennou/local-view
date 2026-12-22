//! HEVC parameter sets and slice headers for a Vulkan video session.
use kodecs_h265::{Error, Nalu, NaluType, Parser, Slice};
use std::io::Cursor;

const MAX_NAL_BYTES: usize = 8 * 1024 * 1024;

pub struct HevcParser {
    state: Parser,
}

impl Default for HevcParser {
    fn default() -> Self {
        Self {
            state: Parser::new(MAX_NAL_BYTES),
        }
    }
}

impl HevcParser {
    /// Parse one Annex B access unit; parameter sets persist across units.
    pub fn parse<'a>(&mut self, data: &'a [u8]) -> Result<Vec<Slice<'a>>, Error> {
        let mut cursor = Cursor::new(data);
        let mut slices = Vec::new();
        loop {
            let nalu = match Nalu::next(&mut cursor, MAX_NAL_BYTES) {
                Ok(nalu) => nalu,
                Err(Error::NoStartCode) => break,
                Err(error) => return Err(error),
            };
            match nalu.header.type_ {
                NaluType::Vps => {
                    self.state.parse_vps(&nalu)?;
                }
                NaluType::Sps => {
                    self.state.parse_sps(&nalu)?;
                }
                NaluType::Pps => {
                    self.state.parse_pps(&nalu)?;
                }
                kind if kind.is_slice() => slices.push(self.state.parse_slice_header(nalu)?),
                _ => {}
            }
        }
        Ok(slices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_requires_a_picture_parameter_set() {
        let mut parser = HevcParser::default();
        // IDR, first slice, no-output flag clear, PPS id 0.
        let result = parser.parse(&[0, 0, 1, 0x26, 1, 0xa0]);
        assert!(matches!(result, Err(Error::MissingPps(0))));
    }

    #[test]
    fn parser_rejects_oversized_nal_units() {
        let mut parser = HevcParser::default();
        let mut data = vec![0, 0, 1, 0x26, 1];
        data.resize(MAX_NAL_BYTES + 4, 0x55);
        assert!(matches!(parser.parse(&data), Err(Error::Budget)));
    }
}
