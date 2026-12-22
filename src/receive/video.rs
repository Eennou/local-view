use super::{shrink, Picture};
use crate::{video, Frame, Result};
use fast_image_resize::Resizer;
use std::{
    sync::{
        atomic::{AtomicU8, Ordering},
        mpsc, Arc,
    },
    thread,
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
    let mut resizer = Resizer::new();
    let delivered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let out = delivered.clone();
    let mut output = move |out_frame: video::Picture| {
        if (out_frame.width, out_frame.height) != format.size {
            return;
        }
        let video::Picture {
            width,
            height,
            nv12,
        } = out_frame;
        let n = width as usize * height as usize;
        if n > 8192 * 4320 || nv12.len() < n + n / 2 {
            return;
        }
        let (y_plane, uv_plane) = nv12.split_at(n);
        let image = yuv::YuvBiPlanarImage {
            width,
            height,
            y_stride: width,
            uv_stride: width,
            y_plane,
            uv_plane,
        };
        let mut bgra = vec![0; n * 4];
        if yuv::yuv_nv12_to_bgra(
            &image,
            &mut bgra,
            width * 4,
            yuv::YuvRange::Limited,
            yuv::YuvStandardMatrix::Bt709,
            yuv::YuvConversionMode::Balanced,
        )
        .is_ok()
        {
            let bounds = picture.lock().unwrap().bounds;
            let frame = shrink(
                &mut resizer,
                Frame {
                    width,
                    height,
                    bgra,
                },
                bounds,
            );
            picture.lock().unwrap().publish(frame);
            out.store(true, Ordering::Relaxed);
        }
    };
    let mut retry = None;
    if let Ok(mut vk) = video::vulkan::Decoder::new(format) {
        status.store(READY, Ordering::Release);
        let mut missing = 0;
        loop {
            let Ok(frame) = frames.recv() else {
                return Ok(());
            };
            let result = vk.decode(&frame, &mut output);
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
