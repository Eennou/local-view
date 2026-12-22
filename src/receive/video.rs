use super::{shrink, Picture};
use crate::{video, Frame, Result};
use fast_image_resize::Resizer;
use std::{sync::mpsc, thread};

pub struct Decoder {
    input: Option<mpsc::SyncSender<Vec<u8>>>,
    errors: mpsc::Receiver<String>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Decoder {
    pub fn new(picture: Picture) -> Result<Self> {
        let (input, frames) = mpsc::sync_channel::<Vec<u8>>(3);
        let (ready, startup) = mpsc::sync_channel(1);
        let (errors, failures) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut resizer = Resizer::new();
            let decoder = video::Decoder::new(move |out: video::Picture| {
                let video::Picture {
                    width,
                    height,
                    nv12,
                } = out;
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
                }
            });
            let mut decoder = match decoder {
                Ok(decoder) => {
                    let _ = ready.send(Ok(()));
                    decoder
                }
                Err(error) => {
                    let _ = ready.send(Err(error.to_string()));
                    return;
                }
            };
            for frame in frames {
                if let Err(error) = decoder.decode(&frame) {
                    let _ = errors.send(error.to_string());
                    break;
                }
            }
        });
        startup
            .recv()
            .map_err(|_| "Video decoder thread failed to start")??;
        Ok(Self {
            input: Some(input),
            errors: failures,
            worker: Some(worker),
        })
    }

    pub fn submit(&self, frame: &[u8]) -> Result<bool> {
        self.check()?;
        match self.input.as_ref().unwrap().try_send(frame.to_vec()) {
            Ok(()) => Ok(true),
            Err(mpsc::TrySendError::Full(_)) => Ok(false),
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.check()?;
                Err("Video decoder thread stopped".into())
            }
        }
    }

    pub fn check(&self) -> Result<()> {
        match self.errors.try_recv() {
            Ok(error) => Err(error.into()),
            Err(mpsc::TryRecvError::Disconnected) => Err("Video decoder thread stopped".into()),
            Err(mpsc::TryRecvError::Empty) => Ok(()),
        }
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
