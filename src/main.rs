#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use gpu_video::{parameters::*, InputFrame, RawFrameRef, VideoInstance};
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
mod config;
mod discovery;
static LISTENING: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| format!("Listening on UDP {}", config::STREAM_PORT));
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
mod receive;
mod rtp;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn destination(ip: Ipv4Addr) -> Result<SocketAddrV4> {
    if !(ip.is_private() || ip.is_loopback() || ip.is_link_local()) {
        return Err("Use a local IPv4 address".into());
    }
    Ok(SocketAddrV4::new(ip, config::STREAM_PORT))
}

fn main() {
    if let Err(e) = platform::run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}

#[derive(Default)]
struct Frame {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}
type Samples = Arc<Mutex<std::collections::VecDeque<f32>>>;
type Capture = Box<dyn FnMut(&mut Frame, Option<(u32, u32)>, &AtomicBool) -> Result<()>>;
struct Worker {
    updates: Option<std::sync::mpsc::Receiver<&'static str>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<std::result::Result<(), String>>>,
}
impl Worker {
    fn start(
        addr: SocketAddrV4,
        audio: bool,
        init: impl FnOnce(Option<Samples>) -> Result<Capture> + Send + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let (notify, updates) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let samples = audio.then(Samples::default);
            init(samples.clone())
                .and_then(|capture| run(addr, samples, capture, &flag, notify))
                .map_err(|e| e.to_string())
        });
        Self {
            updates: Some(updates),
            stop,
            worker: Some(worker),
        }
    }
    fn status(&self) -> Option<&'static str> {
        self.updates.as_ref()?.try_iter().last()
    }
    fn ended(&mut self) -> Option<String> {
        if !self.worker.as_ref()?.is_finished() {
            return None;
        }
        Some(match self.worker.take()?.join() {
            Ok(Err(e)) => e,
            Ok(Ok(())) => "Stopped".into(),
            Err(_) => "Capture or Vulkan Video failed".into(),
        })
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
fn run(
    addr: SocketAddrV4,
    samples: Option<Samples>,
    mut capture: Capture,
    stop: &AtomicBool,
    notify: std::sync::mpsc::Sender<&'static str>,
) -> Result<()> {
    let instance = VideoInstance::new(&VideoInstanceDescriptor::default())?;
    let adapter = instance
        .create_adapter(&VideoAdapterDescriptor {
            supports_encoding: true,
            supports_decoding: false,
        })
        .map_err(|e| format!("Vulkan Video H.264 unavailable: {e}"))?;
    let device = adapter.create_device(&VideoDeviceDescriptor::default())?;
    let mut output =
        device.encoder_output_parameters_h264_low_latency(RateControl::VariableBitrate {
            average_bitrate: config::VIDEO_BITRATE,
            max_bitrate: config::MAX_BITRATE,
            virtual_buffer_size: config::VIDEO_BUFFER,
        })?;
    // Loss feedback handles normal recovery. Keep a periodic fallback.
    output.idr_period = (5 * config::FPS).try_into().ok();
    let mut mux = rtp::Mux::new(addr, samples.is_some())?;
    let mut opus = if samples.is_some() {
        Some(opus::Encoder::new(
            config::AUDIO_RATE,
            opus::Channels::Stereo,
            opus::Application::Audio,
        )?)
    } else {
        None
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let mut video: Option<gpu_video::BytesEncoderH264> = None;
    let mut frame = Frame::default();
    let mut size = (0, 0);
    let mut nv12 = Vec::new();
    let mut start = Instant::now();
    let mut next = 0;
    let mut audio_time = 0;
    let mut connected_once = false;
    let mut reconnecting = false;
    let mut keyframe = false;
    let mut last_keyframe: Option<Instant> = None;
    while !stop.load(Ordering::Acquire) {
        match mux.link(Instant::now())? {
            rtp::Link::Closed => return Ok(()),
            rtp::Link::Waiting => {
                if !reconnecting && (connected_once || start.elapsed() >= config::FEEDBACK_TIMEOUT)
                {
                    let _ = notify.send("Reconnecting…");
                    reconnecting = true;
                }
                // Require a reply before the first frame. Later silence only changes the UI.
                if !connected_once {
                    if cfg!(target_os = "linux") {
                        capture(&mut frame, None, stop)?;
                    }
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
            }
            rtp::Link::Streaming if !connected_once || reconnecting => {
                connected_once = true;
                reconnecting = false;
                keyframe = true;
                if size == (0, 0) {
                    start = Instant::now();
                }
                let _ = notify.send(if samples.is_some() {
                    "Sharing your screen with audio"
                } else {
                    "Sharing your screen"
                });
            }
            rtp::Link::Streaming => {}
        }
        if cfg!(target_os = "linux")
            || frame.width == 0
            || start.elapsed().as_micros() * 9 / 100 >= next as u128
        {
            capture(
                &mut frame,
                Some(mux.viewport.unwrap_or(config::DEFAULT_DISPLAY)),
                stop,
            )?;
            if stop.load(Ordering::Acquire) {
                break;
            }
        }
        if frame.width == 0 {
            if start.elapsed() > Duration::from_secs(10) {
                return Err("No PipeWire frames. Shared memory buffers are required.".into());
            }
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        let (width, height) = (frame.width & !1, frame.height & !1);
        if size != (width, height) {
            if let Some(mut old) = video.take() {
                old.flush()?;
            }
            let tx = tx.clone();
            video = Some(device.create_bytes_encoder_h264(
                EncoderParametersH264 {
                    input_parameters: VideoParameters {
                        width: width.try_into()?,
                        height: height.try_into()?,
                        target_framerate: config::FPS.into(),
                    },
                    output_parameters: output,
                    max_in_flight_submissions: Some(2),
                },
                move |chunk| {
                    let _ = tx.send(chunk);
                },
            )?);
            if size == (0, 0) {
                start = Instant::now();
                if let Some(q) = &samples {
                    q.lock().unwrap().clear();
                }
            }
            size = (width, height);
            keyframe = true;
            nv12.resize(width as usize * height as usize * 3 / 2, 0);
        }
        let now = (start.elapsed().as_micros() * 9 / 100) as u64;
        if now >= next {
            if mux.refresh && last_keyframe.is_none_or(|t| t.elapsed() >= rtp::REFRESH_INTERVAL) {
                keyframe = true;
            }
            let (y, uv) = nv12.split_at_mut(width as usize * height as usize);
            let mut img = yuv::YuvBiPlanarImageMut {
                y_plane: yuv::BufferStoreMut::Borrowed(y),
                uv_plane: yuv::BufferStoreMut::Borrowed(uv),
                width,
                height,
                y_stride: width,
                uv_stride: width,
            };
            yuv::bgra_to_yuv_nv12(
                &mut img,
                &frame.bgra,
                frame.width * 4,
                yuv::YuvRange::Limited,
                yuv::YuvStandardMatrix::Bt709,
                yuv::YuvConversionMode::Balanced,
            )?;
            video.as_mut().unwrap().encode(
                &InputFrame {
                    data: RawFrameRef {
                        frame: &nv12,
                        width,
                        height,
                    },
                    pts: Some(now),
                },
                keyframe,
            )?;
            if keyframe {
                last_keyframe = Some(Instant::now());
                mux.refresh = false;
                keyframe = false;
            }
            next = (now / config::VIDEO_TICKS + 1) * config::VIDEO_TICKS;
        }
        for chunk in rx.try_iter() {
            mux.frame(true, chunk.pts.unwrap_or(now), &chunk.data)?;
        }
        if let (Some(q), Some(enc)) = (&samples, &mut opus) {
            while now >= audio_time + config::AUDIO_TICKS {
                let mut pcm = [0.; config::AUDIO_SAMPLES];
                {
                    let mut queue = q.lock().unwrap();
                    for v in &mut pcm {
                        *v = queue.pop_front().unwrap_or_default();
                    }
                }
                let mut buf = [0; 4000];
                let n = enc.encode_float(&pcm, &mut buf)?;
                mux.frame(false, audio_time, &buf[..n])?;
                audio_time += config::AUDIO_TICKS;
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
