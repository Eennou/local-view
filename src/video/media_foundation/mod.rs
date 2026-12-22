mod decoder;
mod encoder;
mod gpu;
mod hardware;
mod sample;
mod transform;

pub use encoder::{Encoder, EncoderFactory};

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn codec_roundtrip() {
        let packets = Arc::new(Mutex::new(Vec::new()));
        let sink = packets.clone();
        let factory = EncoderFactory::new().unwrap();
        let mut encoder = factory
            .create(320, 240, move |p| sink.lock().unwrap().push(p))
            .unwrap();
        let frame = vec![128; 320 * 240 * 3 / 2];
        for i in 0..10 {
            encoder.encode(&frame, i * 3000, i == 0 || i == 5).unwrap();
        }
        encoder.flush().unwrap();
        let keyframes = packets
            .lock()
            .unwrap()
            .iter()
            .filter(|p| {
                p.data
                    .windows(4)
                    .any(|s| s[..3] == [0, 0, 1] && s[3] & 31 == 7)
            })
            .count();
        assert!(
            keyframes >= 2,
            "requested keyframes must include SPS for loss recovery"
        );
        drop(encoder);
        let sink = packets.clone();
        let mut encoder = factory
            .create(640, 360, move |p| sink.lock().unwrap().push(p))
            .unwrap();
        let frame = vec![128; 640 * 360 * 3 / 2];
        for i in 10..20 {
            encoder.encode(&frame, i * 3000, i == 10).unwrap();
        }
        encoder.flush().unwrap();
        let packets = packets.lock().unwrap();
        let pictures = Arc::new(Mutex::new(Vec::new()));
        let sink = pictures.clone();
        let mut decoder = Decoder::new(move |p| sink.lock().unwrap().push(p)).unwrap();
        for packet in packets.iter() {
            decoder.decode(&packet.data).unwrap();
        }
        let pictures = pictures.lock().unwrap();
        assert!(!pictures.is_empty());
        assert_eq!((pictures[0].width, pictures[0].height), (320, 240));
        let last = pictures.last().unwrap();
        assert_eq!((last.width, last.height), (640, 360));
        assert_eq!(last.nv12.len(), 640 * 360 * 3 / 2);
    }
}
pub use decoder::Decoder;
