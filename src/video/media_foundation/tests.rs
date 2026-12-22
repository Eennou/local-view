use super::*;
use crate::video::{bitstream::Headers, independent, Codec, Format};
use std::sync::{Arc, Mutex};

fn exercise(codec: Codec, size: (u32, u32), required: bool) {
    let format = Format { codec, size };
    let packets = Arc::new(Mutex::new(Vec::new()));
    let output = packets.clone();
    let factory = EncoderFactory::new().unwrap();
    let mut headers = Headers::default();
    let encoder = factory.create(format, move |mut data| {
        if headers.prepare(codec, &mut data)? {
            output.lock().unwrap().push(data);
        }
        Ok(())
    });
    let pictures = Arc::new(Mutex::new(Vec::new()));
    let sink = pictures.clone();
    let decoder = Decoder::new(format, move |p| {
        sink.lock().unwrap().push((p.width, p.height, p.nv12.len()))
    });
    eprintln!(
        "{format:?}: encoder {:?}, decoder {:?}",
        encoder.as_ref().map(|_| ()),
        decoder.as_ref().map(|_| ())
    );
    if !required && encoder.is_err() {
        eprintln!("SKIPPED {codec} hardware roundtrip");
        return;
    }
    let mut encoder = encoder.unwrap();
    let len = size.0 as usize * size.1 as usize * 3 / 2;
    let frame = vec![128; len];
    for i in 0..12 {
        encoder.encode(&frame, i * 3000, i == 0 || i == 6).unwrap();
    }
    encoder.flush().unwrap();
    drop(encoder);
    let packets = packets.lock().unwrap();
    let keys = packets
        .iter()
        .filter(|data| independent(codec, data))
        .count();
    assert!(
        keys >= 2,
        "{codec} did not produce two independent keyframes"
    );
    eprintln!(
        "{codec} encoded {} frames, {keys} independent",
        packets.len()
    );
    if !required && decoder.is_err() {
        eprintln!("SKIPPED {codec} decode");
        return;
    }
    let mut decoder = decoder.unwrap();
    for data in packets.iter() {
        decoder.decode(data).unwrap();
    }
    let pictures = pictures.lock().unwrap();
    assert!(!pictures.is_empty());
    assert!(pictures.iter().all(|&p| p == (size.0, size.1, len)));
    eprintln!("{codec} decoded {} frames", pictures.len());
}

#[test]
#[ignore = "Requires hardware H.264 encoding and decoding"]
fn codec_roundtrip() {
    exercise(Codec::H264, (320, 240), true);
    exercise(Codec::H264, (640, 360), true);
}

#[test]
#[ignore = "Probe installed MFTs and exercise available 1440p hardware pairs with --nocapture"]
fn hardware_1440p_inventory() {
    for codec in [Codec::Av1, Codec::H265, Codec::H264] {
        exercise(codec, (2560, 1440), false);
    }
}
