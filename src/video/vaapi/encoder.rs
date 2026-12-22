use crate::{config, video::Packet, Result};
use kodecs_vaapi::{encode, Codec, Color};
use std::{sync::mpsc, thread};

pub struct EncoderFactory;

impl EncoderFactory {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }

    pub fn create(
        &self,
        width: u32,
        height: u32,
        output: impl FnMut(Packet) + Send + 'static,
    ) -> Result<Encoder> {
        let settings = encode::Config {
            codec: Codec::H264,
            width,
            height,
            framerate: config::FPS,
            bitrate: config::VIDEO_BITRATE.try_into()?,
            gop: std::num::NonZeroU32::new(config::FPS * 5).ok_or("Invalid frame rate")?,
            qp: None,
            device: None,
            color: Color::BT709,
        };
        let (input, frames) = mpsc::sync_channel::<(Vec<u8>, u64, bool)>(1);
        let (ready, startup) = mpsc::sync_channel(1);
        let (errors, failures) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut inner = match encode::Encoder::new(settings) {
                Ok(inner) => {
                    let _ = ready.send(Ok(()));
                    inner
                }
                Err(error) => {
                    let _ = ready.send(Err(format!("VA-API H.264 encoder: {error:#}")));
                    return;
                }
            };
            let mut output = output;
            for (frame, pts, keyframe) in frames {
                match inner.encode_nv12(&frame, keyframe) {
                    Ok(data) => output(Packet {
                        data,
                        pts: Some(pts),
                    }),
                    Err(error) => {
                        let _ = errors.send(format!("VA-API encode: {error:#}"));
                        break;
                    }
                }
            }
        });
        startup
            .recv()
            .map_err(|_| "Video encoder thread failed to start")??;
        Ok(Encoder {
            input: Some(input),
            errors: failures,
            worker: Some(worker),
        })
    }
}

pub struct Encoder {
    input: Option<mpsc::SyncSender<(Vec<u8>, u64, bool)>>,
    errors: mpsc::Receiver<String>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Encoder {
    pub fn encode(&mut self, data: &[u8], pts: u64, keyframe: bool) -> Result<bool> {
        if let Ok(error) = self.errors.try_recv() {
            return Err(error.into());
        }
        match self
            .input
            .as_ref()
            .unwrap()
            .try_send((data.to_vec(), pts, keyframe))
        {
            Ok(()) => Ok(true),
            Err(mpsc::TrySendError::Full(_)) => Ok(false),
            Err(mpsc::TrySendError::Disconnected(_)) => Err(self
                .errors
                .try_recv()
                .unwrap_or_else(|_| "Video encoder thread stopped".into())
                .into()),
        }
    }

    pub fn flush(&mut self) -> Result<()> {
        self.input.take();
        if let Some(worker) = self.worker.take() {
            worker.join().map_err(|_| "Video encoder thread failed")?;
        }
        if let Ok(error) = self.errors.try_recv() {
            return Err(error.into());
        }
        Ok(())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}
