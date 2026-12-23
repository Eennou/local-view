//! Audio pacing is independent of capture and video conversion.
use crate::{config, wire, Result, Samples};
use std::{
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

const PACKET_INTERVAL: Duration = Duration::from_millis(20);

fn next_deadline(previous: Instant, now: Instant) -> Instant {
    let deadline = previous + PACKET_INTERVAL;
    if now.saturating_duration_since(deadline) >= PACKET_INTERVAL * 2 {
        now + PACKET_INTERVAL
    } else {
        deadline
    }
}

impl Sender {
    pub fn new(socket: Arc<wire::Channel>, tag: wire::Tag, samples: Samples) -> Result<Self> {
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
            #[cfg(windows)]
            let stats = crate::audio_debug::STATS.get();
            let mut number = 0u32;
            let mut next = Instant::now();
            while !flag.load(Ordering::Acquire) {
                let now = Instant::now();
                if now < next {
                    thread::sleep((next - now).min(Duration::from_millis(5)));
                    continue;
                }
                // Preserve the clock across small scheduling delays. Reset only
                // after a long stall, so we never emit an unbounded burst.
                next = next_deadline(next, now);
                let mut pcm = [0.; config::AUDIO_SAMPLES];
                if let Ok(mut queue) = samples.lock() {
                    #[cfg(windows)]
                    if let Some(stats) = stats {
                        if queue.len() < pcm.len() {
                            stats.empty.fetch_add(1, Ordering::Relaxed);
                        }
                    }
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
                    #[cfg(windows)]
                    crate::audio_debug::log(format_args!("Audio sender stopped: {error}"));
                    eprintln!("Audio sender stopped: {error}");
                    break;
                }
                #[cfg(windows)]
                if let Some(stats) = stats {
                    stats.sent.record(&pcm);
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

#[test]
fn audio_clock_does_not_accumulate_scheduler_delay() {
    let start = Instant::now();
    let mut deadline = start;
    for frame in 0..1_000 {
        let actual = start + PACKET_INTERVAL * frame + Duration::from_millis(1);
        deadline = next_deadline(deadline, actual);
    }
    assert_eq!(deadline, start + PACKET_INTERVAL * 1_000);
    let late = deadline + Duration::from_secs(1);
    assert_eq!(next_deadline(deadline, late), late + PACKET_INTERVAL);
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
