//! Keep hardware waits and paced video bursts off the audio/capture loop.
use super::{bitstream::Headers, independent, EncoderFactory, Format};
use crate::{
    wire::{self, media, Tag},
    Result,
};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant},
};

struct Input {
    nv12: Vec<u8>,
    pts: u64,
    key: bool,
    bitrate: u32,
}
pub struct Sender {
    input: Option<mpsc::SyncSender<Input>>,
    worker: Option<thread::JoinHandle<std::result::Result<(), String>>>,
}

impl Sender {
    pub fn new(socket: &Arc<wire::Channel>, tag: Tag, format: Format) -> Result<Self> {
        let (input, frames) = mpsc::sync_channel::<Input>(1);
        let (ready, startup) = mpsc::sync_channel(1);
        let output = socket.clone();
        let worker = thread::spawn(move || {
            encode(output, tag, format, frames, ready).map_err(|e| e.to_string())
        });
        let mut sender = Self {
            input: Some(input),
            worker: Some(worker),
        };
        // Driver initialization can take longer than the receiver's idle timeout.
        loop {
            match startup.recv_timeout(crate::config::HEARTBEAT_INTERVAL) {
                Ok(()) => return Ok(sender),
                Err(mpsc::RecvTimeoutError::Timeout) => socket.send(&tag.signal(wire::HELLO))?,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    sender.finish()?;
                    return Err("Encoder stopped during startup".into());
                }
            }
        }
    }
    pub fn submit(&mut self, nv12: &[u8], pts: u64, key: bool, bitrate: u32) -> Result<bool> {
        match self.input.as_ref().unwrap().try_send(Input {
            nv12: nv12.to_vec(),
            pts,
            key,
            bitrate,
        }) {
            Ok(()) => Ok(true),
            Err(mpsc::TrySendError::Full(_)) => Ok(false),
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.finish()?;
                Err("Video encoder stopped".into())
            }
        }
    }
    fn finish(&mut self) -> Result<()> {
        self.input.take();
        if let Some(worker) = self.worker.take() {
            worker.join().map_err(|_| "Video encoder thread failed")??;
        }
        Ok(())
    }
}
impl Drop for Sender {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn encode(
    socket: Arc<wire::Channel>,
    tag: Tag,
    format: Format,
    frames: mpsc::Receiver<Input>,
    ready: mpsc::SyncSender<()>,
) -> Result<()> {
    let mut headers = Headers::default();
    let mut first_packet = true;
    let mut number = 0u32;
    let last = Rc::new(Cell::new(None));
    let out = last.clone();
    let mut output = move |mut data: Vec<u8>, reset: bool| -> Result<()> {
        if reset {
            headers = Headers::default();
            first_packet = true;
        }
        if !headers.prepare(format.codec, &mut data)? {
            return Ok(());
        }
        if first_packet && !independent(format.codec, &data) {
            return Err("Encoder did not start with a self-contained keyframe".into());
        }
        media::send_frame(&socket, tag, wire::VIDEO, number, &data)?;
        first_packet = false;
        number = number.wrapping_add(1);
        out.set(Some(Instant::now()));
        Ok(())
    };
    let mut retry = None;
    if let Ok(mut vk) = super::vulkan::Encoder::new(format) {
        ready.send(())?;
        loop {
            let Ok(frame) = frames.recv() else {
                return Ok(());
            };
            vk.set_bitrate(frame.bitrate)?;
            match vk
                .encode(&frame.nv12, frame.pts, frame.key)
                .and_then(|packet| output(packet, false))
            {
                Ok(()) => {}
                Err(e) => {
                    eprintln!("Vulkan encoder failed, switching to platform encoder: {e}");
                    retry = Some(frame);
                    break;
                }
            }
        }
    }
    #[cfg(windows)]
    if super::media_foundation::encoder_missing(format.codec) {
        return Err(format!("No {} hardware encoder MFT registered", format.codec).into());
    }
    let factory = EncoderFactory::new()?;
    let mut reset = retry.is_some();
    let mut encoder = factory.create(format, move |packet| {
        output(packet, std::mem::take(&mut reset))
    })?;
    if retry.is_none() {
        ready.send(())?;
    }
    last.set(None);
    let mut start = None;
    for frame in retry.into_iter().chain(frames) {
        let key = frame.key || start.is_none();
        let first = *start.get_or_insert_with(Instant::now);
        encoder.encode(&frame.nv12, frame.pts, key)?;
        if last.get().unwrap_or(first).elapsed() > Duration::from_secs(5) {
            return Err("Encoder produced no usable video".into());
        }
    }
    Ok(())
}
