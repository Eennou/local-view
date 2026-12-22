//! One Annex B access unit or AV1 low-overhead temporal unit per sample.
use super::Codec;
use crate::Result;

#[derive(Default)]
pub struct Headers {
    sets: [Vec<u8>; 3],
}

#[derive(Default)]
struct Unit<'a> {
    sets: [Option<&'a [u8]>; 3],
    picture: bool,
    key: bool,
    delimiter: usize,
}

fn annex_b(codec: Codec, data: &[u8]) -> Option<Unit<'_>> {
    let mut unit = Unit::default();
    let mut starts = data
        .windows(3)
        .enumerate()
        .filter_map(|(i, w)| {
            if w != [0, 0, 1] {
                return None;
            }
            let start = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            Some((start, i + 3))
        })
        .peekable();
    while let Some((start, i)) = starts.next() {
        let header = *data.get(i)?;
        // A slice may be several megabytes. Only look for the following
        // start code when saving a parameter set or skipping an AUD.
        let mut end = || starts.peek().map_or(data.len(), |&(offset, _)| offset);
        if header & 128 != 0 {
            return None;
        }
        if codec == Codec::H264 {
            match header & 31 {
                7 => unit.sets[0] = Some(data.get(start..end())?),
                8 => unit.sets[1] = Some(data.get(start..end())?),
                5 => {
                    unit.picture = true;
                    unit.key = true;
                }
                1..=4 => unit.picture = true,
                9 => unit.delimiter = end(),
                _ => {}
            }
        } else {
            if data.get(i + 1)? & 7 == 0 {
                return None;
            }
            match header >> 1 {
                n @ 32..=34 => unit.sets[(n - 32) as usize] = Some(data.get(start..end())?),
                16..=21 => {
                    unit.picture = true;
                    unit.key = true;
                }
                0..=31 => unit.picture = true,
                35 => unit.delimiter = end(),
                _ => {}
            }
        }
        // Parameter sets must precede the first slice.
        if unit.picture {
            break;
        }
    }
    Some(unit)
}

fn av1(mut data: &[u8]) -> Option<Unit<'_>> {
    let mut unit = Unit::default();
    let len = data.len();
    while !data.is_empty() {
        let start = data;
        let h = data[0];
        // The low-overhead format requires a size field and zero reserved bits.
        if h & 0x83 != 2 {
            return None;
        }
        data = data.get(if h & 4 != 0 { 2 } else { 1 }..)?;
        let mut size = 0u64;
        for shift in (0..56).step_by(7) {
            let (&b, rest) = data.split_first()?;
            data = rest;
            size |= u64::from(b & 127) << shift;
            if b < 128 {
                break;
            }
            if shift == 49 {
                return None;
            }
        }
        let (payload, rest) = data.split_at_checked(usize::try_from(size).ok()?)?;
        data = rest;
        match (h >> 3) & 15 {
            1 => {
                // Main profile, video (no reduced still picture header).
                if payload.first()? & 0xe8 != 0 || unit.picture {
                    return None;
                }
                unit.sets[0] = Some(&start[..start.len() - rest.len()]);
            }
            2 if start.len() == len => unit.delimiter = len - rest.len(),
            2 => return None,
            3 | 6 if !unit.picture => {
                unit.picture = true;
                // show_existing_frame=0, frame_type=KEY_FRAME, show_frame=1
                unit.key = payload.first()? >> 4 == 1;
            }
            _ => {}
        }
    }
    Some(unit)
}

fn parse(codec: Codec, data: &[u8]) -> Option<Unit<'_>> {
    match codec {
        Codec::Av1 => av1(data),
        _ => annex_b(codec, data),
    }
}
fn count(codec: Codec) -> usize {
    match codec {
        Codec::H264 => 2,
        Codec::H265 => 3,
        Codec::Av1 => 1,
    }
}

pub fn independent(codec: Codec, data: &[u8]) -> bool {
    parse(codec, data).is_some_and(|u| u.key && u.sets[..count(codec)].iter().all(Option::is_some))
}

impl Headers {
    // Some MFTs only include parameter sets in their first sample.
    // The cache belongs to one encoder at one resolution.
    pub fn prepare(&mut self, codec: Codec, data: &mut Vec<u8>) -> Result<bool> {
        let unit = parse(codec, data).ok_or("Unsupported encoder bitstream framing")?;
        let picture = unit.picture;
        let n = count(codec);
        for (slot, set) in self.sets.iter_mut().zip(unit.sets) {
            if let Some(set) = set {
                slot.clear();
                slot.extend_from_slice(set);
            }
        }
        if unit.key && unit.sets[..n].iter().any(Option::is_none) {
            if self.sets[..n].iter().any(Vec::is_empty) {
                return Err("Missing video sequence headers".into());
            }
            let at = unit.delimiter;
            data.splice(at..at, self.sets[..n].iter().flatten().copied());
        }
        Ok(picture)
    }
}

#[test]
fn refresh_reuses_only_current_stream_headers() {
    for (codec, mut config, mut key, delta) in [
        (
            Codec::H264,
            vec![0, 0, 0, 1, 103, 77, 0, 0, 0, 1, 104, 1],
            vec![0, 0, 1, 101, 2],
            vec![0, 0, 1, 65, 2],
        ),
        (
            Codec::H265,
            vec![0, 0, 1, 64, 1, 0, 0, 1, 66, 1, 0, 0, 1, 68, 1],
            vec![0, 0, 1, 38, 1, 2],
            vec![0, 0, 1, 2, 1, 2],
        ),
        (
            Codec::Av1,
            vec![0x0a, 1, 0],
            vec![0x12, 0, 0x32, 1, 0x10],
            vec![0x32, 1, 0x30],
        ),
    ] {
        assert!(!independent(codec, &key));
        assert!(!independent(codec, &config));
        assert!(!independent(codec, &[config.clone(), delta].concat()));
        assert!(Headers::default().prepare(codec, &mut key).is_err());
        let mut headers = Headers::default();
        assert!(!headers.prepare(codec, &mut config).unwrap());
        assert!(headers.prepare(codec, &mut key).unwrap());
        assert!(independent(codec, &key));
        if codec == Codec::Av1 {
            assert!(key.starts_with(&[0x12, 0, 0x0a]));
        }
    }
}
#[test]
fn invalid_obus_are_not_sync_points() {
    for data in [
        &[0x0a, 1, 0, 0x32, 2, 0x10][..],
        &[0x0a, 1, 0, 0x32, 1, 0x80],
        &[0x0a, 0xff, 0xff],
        &[0x0a, 1, 0x40, 0x32, 1, 0x10],
    ] {
        assert!(!independent(Codec::Av1, data));
    }
}
