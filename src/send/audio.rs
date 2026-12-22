//! Audio pacing is independent of capture and video conversion.
use crate::{config, wire, Result, Samples};
use std::{
    net::UdpSocket,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

pub struct Sender {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Sender {
    pub fn new(socket: UdpSocket, tag: wire::Tag, samples: Samples) -> Result<Self> {
        let mut encoder = opus::Encoder::new(
            config::AUDIO_RATE,
            opus::Channels::Stereo,
            opus::Application::Audio,
        )?;
        encoder.set_inband_fec(true)?;
        encoder.set_packet_loss_perc(10)?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let worker = thread::spawn(move || {
            let mut number = 0u32;
            let mut next = Instant::now();
            while !flag.load(Ordering::Acquire) {
                let now = Instant::now();
                if now < next {
                    thread::sleep((next - now).min(Duration::from_millis(5)));
                    continue;
                }
                // Do not burst old audio after a scheduling stall.
                next = now + Duration::from_millis(20);
                let mut pcm = [0.; config::AUDIO_SAMPLES];
                if let Ok(mut queue) = samples.lock() {
                    for sample in &mut pcm {
                        *sample = queue.pop_front().unwrap_or_default();
                    }
                }
                let mut buf = [0; wire::media::PAYLOAD];
                let result = encoder
                    .encode_float(&pcm, &mut buf)
                    .map_err(|e| e.to_string())
                    .and_then(|n| {
                        wire::media::send_frame(&socket, tag, wire::AUDIO, number, &buf[..n])
                            .map_err(|e| e.to_string())
                    });
                if let Err(error) = result {
                    eprintln!("Audio sender stopped: {error}");
                    break;
                }
                number = number.wrapping_add(1);
            }
        });
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[test]
fn opus_recovers_a_missing_packet() {
    let mut enc = opus::Encoder::new(
        config::AUDIO_RATE,
        opus::Channels::Stereo,
        opus::Application::Audio,
    )
    .unwrap();
    enc.set_inband_fec(true).unwrap();
    enc.set_packet_loss_perc(20).unwrap();
    let pcm: Vec<f32> = (0..config::AUDIO_SAMPLES)
        .map(|i| ((i as f32) * 0.02).sin() * 0.2)
        .collect();
    let mut packets = Vec::new();
    for _ in 0..3 {
        let mut bytes = vec![0; wire::media::PAYLOAD];
        let n = enc.encode_float(&pcm, &mut bytes).unwrap();
        bytes.truncate(n);
        packets.push(bytes);
    }
    let mut dec = opus::Decoder::new(config::AUDIO_RATE, opus::Channels::Stereo).unwrap();
    let mut output = [0.; config::AUDIO_SAMPLES];
    assert_eq!(
        dec.decode_float(&packets[0], &mut output, false).unwrap(),
        config::AUDIO_SAMPLES / 2
    );
    assert_eq!(
        dec.decode_float(&packets[2], &mut output, true).unwrap(),
        config::AUDIO_SAMPLES / 2
    );
    assert_eq!(
        dec.decode_float(&packets[2], &mut output, false).unwrap(),
        config::AUDIO_SAMPLES / 2
    );
}
