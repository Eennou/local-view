use super::{scale::Scaler, Picture};
use crate::{video, Result};
use std::{
    sync::{
        atomic::{AtomicU8, Ordering},
        mpsc, Arc,
    },
    thread,
    time::Duration,
};

const STARTING: u8 = 0;
const READY: u8 = 1;
const FAILED: u8 = 2;
const REFRESH: u8 = 3;

pub struct Decoder {
    codec: video::Codec,
    input: Option<mpsc::SyncSender<Vec<u8>>>,
    state: Arc<AtomicU8>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Decoder {
    pub fn new(picture: Picture, format: video::Format) -> Self {
        let (input, frames) = mpsc::sync_channel::<Vec<u8>>(3);
        let state = Arc::new(AtomicU8::new(STARTING));
        let status = state.clone();
        let worker = thread::spawn(move || {
            if let Err(e) = decode(picture, format, &status, frames) {
                eprintln!("{} decoder failed: {e}", format.codec);
                status.store(FAILED, Ordering::Release);
            }
        });
        Self {
            codec: format.codec,
            input: Some(input),
            state,
            worker: Some(worker),
        }
    }
    pub fn ready(&self) -> Option<bool> {
        if self.worker.as_ref().unwrap().is_finished() {
            return Some(false);
        }
        match self.state.load(Ordering::Acquire) {
            READY | REFRESH => Some(true),
            FAILED => Some(false),
            _ => None,
        }
    }
    pub fn submit(&self, frame: Vec<u8>) -> bool {
        if self.state.load(Ordering::Acquire) == REFRESH && !video::independent(self.codec, &frame)
        {
            return false;
        }
        self.input.as_ref().unwrap().try_send(frame).is_ok()
    }
}
impl Drop for Decoder {
    fn drop(&mut self) {
        self.input.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn decode(
    picture: Picture,
    format: video::Format,
    status: &AtomicU8,
    frames: mpsc::Receiver<Vec<u8>>,
) -> Result<()> {
    let mut scaler = Scaler::default();
    let delivered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let out = delivered.clone();
    let mut output = move |out_frame: video::Picture| {
        if (out_frame.width, out_frame.height) != format.size {
            return;
        }
        let bounds = picture.lock().unwrap().bounds;
        if let Some(frame) = scaler.convert(&out_frame.nv12, format.size, bounds) {
            picture.lock().unwrap().publish(frame);
            out.store(true, Ordering::Relaxed);
        }
    };
    let mut retry = None;
    if let Ok(mut vk) = video::vulkan::Decoder::new(format) {
        status.store(READY, Ordering::Release);
        let mut missing = 0;
        loop {
            let frame = match frames.recv_timeout(Duration::from_millis(10)) {
                Ok(frame) => frame,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if status.load(Ordering::Acquire) != REFRESH {
                        if let Err(error) = vk.poll(&mut output) {
                            eprintln!("Vulkan decoder output failed, switching to platform decoder: {error}");
                            status.store(REFRESH, Ordering::Release);
                            break;
                        }
                    }
                    continue;
                }
            };
            if status.load(Ordering::Acquire) == REFRESH {
                if !video::independent(format.codec, &frame) {
                    continue;
                }
                if let Err(error) = vk.reset() {
                    eprintln!(
                        "Vulkan decoder reset failed, switching to platform decoder: {error}"
                    );
                    break;
                }
                missing = 0;
            }
            let result = vk.decode(&frame, &mut output);
            if matches!(result, Ok(true)) {
                status.store(REFRESH, Ordering::Release);
                continue;
            }
            if result.is_ok() {
                status.store(READY, Ordering::Release);
            }
            if delivered.swap(false, Ordering::Relaxed) {
                missing = 0;
            } else {
                missing += 1;
            }
            if result.is_err() || missing > crate::config::FPS {
                eprintln!("Vulkan decode failed, switching to platform decoder: {result:?}");
                if video::independent(format.codec, &frame) {
                    retry = Some(frame);
                } else {
                    status.store(REFRESH, Ordering::Release);
                }
                break;
            }
        }
    }
    let mut decoder = video::Decoder::new(format, output)?;
    let mut synced = status.load(Ordering::Acquire) != REFRESH;
    if synced {
        status.store(READY, Ordering::Release);
    }
    let mut missing = 0;
    for frame in retry.into_iter().chain(frames) {
        if !synced {
            if !video::independent(format.codec, &frame) {
                continue;
            }
            synced = true;
            status.store(READY, Ordering::Release);
        }
        decoder.decode(&frame)?;
        if delivered.swap(false, Ordering::Relaxed) {
            missing = 0;
        } else {
            missing += 1;
            if missing > crate::config::FPS * 2 {
                return Err("No decoded output at negotiated size".into());
            }
        }
    }
    Ok(())
}
