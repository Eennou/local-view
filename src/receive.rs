use super::*;
use gpu_video::{EncodedInputChunk, OutputFrame, RawFrameData};
use std::net::UdpSocket;

use fast_image_resize::{
    images::{Image, ImageRef},
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
};

use crate::config::VIDEO_IDLE as IDLE;
pub const WAITING: &str = "Waiting for sender";
pub type Picture = Arc<Mutex<Playback>>;
#[derive(Default)]
pub struct Playback {
    bounds: (u32, u32),
    resized: Option<Instant>,
    pub(super) pending: Option<Frame>,
    last_frame: Option<Instant>,
}
pub enum Update {
    Video(Frame),
    Waiting,
    Unchanged,
}
impl Playback {
    pub fn poll(&mut self, w: i32, h: i32) -> Update {
        if w > 0 && h > 0 && self.bounds != (w as u32, h as u32) {
            if self.bounds != (0, 0) {
                self.resized = Some(Instant::now());
            }
            self.bounds = (w as u32, h as u32);
        }
        if self.last_frame.is_some_and(|last| last.elapsed() >= IDLE) {
            self.last_frame = None;
            self.pending = None;
            return Update::Waiting;
        }
        self.pending.take().map_or(Update::Unchanged, Update::Video)
    }
    fn publish(&mut self, frame: Frame) {
        self.pending = Some(frame);
        self.last_frame = Some(Instant::now());
    }
}

// Filter at physical pixel resolution outside the UI thread and the picture lock.
fn shrink(resizer: &mut Resizer, frame: Frame, (w, h): (u32, u32)) -> Frame {
    if w == 0 || h == 0 || (w >= frame.width && h >= frame.height) {
        return frame;
    }
    let scale = (w as f64 / frame.width as f64).min(h as f64 / frame.height as f64);
    let width = ((frame.width as f64 * scale).round() as u32).max(1);
    let height = ((frame.height as f64 * scale).round() as u32).max(1);
    let Ok(input) = ImageRef::new(frame.width, frame.height, &frame.bgra, PixelType::U8x4) else {
        return frame;
    };
    let mut output = Image::new(width, height, PixelType::U8x4);
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3))
        .use_alpha(false);
    if resizer.resize(&input, &mut output, &options).is_err() {
        return frame;
    }
    Frame {
        width,
        height,
        bgra: output.into_vec(),
    }
}

#[derive(Default)]
struct Continuity {
    next: Option<u16>,
    last_request: Option<Instant>,
}

impl Continuity {
    fn gap(&mut self, number: u16) -> bool {
        self.next
            .replace(number.wrapping_add(1))
            .is_some_and(|n| n != number)
    }

    fn request(&mut self, now: Instant) -> bool {
        if self
            .last_request
            .is_some_and(|t| now.duration_since(t) < rtp::REFRESH_INTERVAL)
        {
            return false;
        }
        self.last_request = Some(now);
        true
    }
}

#[test]
fn loss_feedback_is_rate_limited() {
    let mut stream = Continuity::default();
    assert!(!stream.gap(u16::MAX));
    assert!(!stream.gap(0));
    assert!(stream.gap(2));
    let now = Instant::now();
    assert!(stream.request(now));
    assert!(stream.gap(4));
    assert!(!stream.request(now + rtp::REFRESH_INTERVAL / 2));
    assert!(stream.request(now + rtp::REFRESH_INTERVAL));
}

pub fn listen(picture: Picture) -> Result<Worker> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, config::STREAM_PORT))?;
    // Keep IDR bursts queued while the driver submits the preceding frame.
    socket2::SockRef::from(&socket).set_recv_buffer_size(4 * 1024 * 1024)?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let worker = thread::spawn(move || {
        receive(socket, picture, &flag, platform::play).map_err(|e| e.to_string())
    });
    Ok(Worker {
        updates: None,
        worker: Some(worker),
        stop,
    })
}

pub(super) fn receive<P>(
    socket: UdpSocket,
    picture: Picture,
    stop: &AtomicBool,
    play: impl Fn(Samples) -> Result<P>,
) -> Result<()> {
    let instance = VideoInstance::new(&VideoInstanceDescriptor::default())?;
    let adapter = instance.create_adapter(&VideoAdapterDescriptor {
        supports_decoding: true,
        supports_encoding: false,
    })?;
    let device = adapter.create_device(&VideoDeviceDescriptor::default())?;
    let mut resizer = Resizer::new();
    let viewport = picture.clone();
    let mut decoder = device.create_bytes_decoder_h264(
        DecoderParameters::default(),
        move |out: OutputFrame<RawFrameData>| {
            let RawFrameData {
                width,
                height,
                frame,
            } = out.data;
            let n = width as usize * height as usize;
            if n > 8192 * 4320 || frame.len() < n + n / 2 {
                return;
            }
            let (y_plane, uv_plane) = frame.split_at(n);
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
        },
    )?;
    let mut audio = opus::Decoder::new(config::AUDIO_RATE, opus::Channels::Stereo)?;
    let samples = Samples::default();
    let mut playback = None;
    let mut packet = [0; 65536];
    let mut source = None;
    let mut last_peer = None;
    let mut last = Instant::now();
    let mut continuity = Continuity::default();
    let mut video = Vec::new();
    let mut audio_pes = Vec::new();
    let mut synced = false;
    let discovery = if socket.local_addr()?.port() == config::STREAM_PORT {
        Some(discovery::Responder::new().map_err(|e| {
            format!(
                "Cannot start receiver discovery on UDP {}: {e}",
                config::DISCOVERY_PORT
            )
        })?)
    } else {
        None
    };
    while !stop.load(Ordering::Acquire) {
        if source.is_some() && last.elapsed() >= IDLE {
            source = None;
            continuity = Continuity::default();
            video.clear();
            audio_pes.clear();
            synced = false;
            samples.lock().unwrap().clear();
            playback = None;
        }
        if let Some(server) = &discovery {
            server.poll(source.is_none());
        }
        let (n, from) = match socket.recv_from(&mut packet) {
            Ok(v) => v,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                continue
            }
            Err(e) if rtp::transient(&e) => continue,
            Err(e) => return Err(e.into()),
        };
        let std::net::IpAddr::V4(ip) = from.ip() else {
            continue;
        };
        if !(ip.is_private() || ip.is_loopback() || ip.is_link_local()) {
            continue;
        }
        if n == 8 && &packet[..4] == rtp::PING {
            let id = [packet[4], packet[5], packet[6], packet[7]];
            if source.is_none() || source == Some((from, id)) {
                last_peer = Some((from, id));
                let (bounds, changed) = {
                    let p = viewport.lock().unwrap();
                    (p.bounds, p.resized)
                };
                if bounds != (0, 0) && !changed.is_some_and(|t| t.elapsed() < config::RESIZE_DELAY)
                {
                    let mut msg = [0; 12];
                    msg[..8].copy_from_slice(&rtp::signal(rtp::RESIZE, id));
                    msg[8..10].copy_from_slice(&(bounds.0.min(65535) as u16).to_be_bytes());
                    msg[10..].copy_from_slice(&(bounds.1.min(65535) as u16).to_be_bytes());
                    let _ = socket.send_to(&msg, from);
                }
                let _ = socket.send_to(&rtp::signal(rtp::ALIVE, id), from);
            }
            continue;
        }
        if !(200..=1328).contains(&n) || packet[..2] != [128, 33] || (n - 12) % 188 != 0 {
            continue;
        }
        let id = (from, [packet[8], packet[9], packet[10], packet[11]]);
        if source != Some(id) {
            if source.is_some() {
                continue;
            }
            source = Some(id);
            last_peer = Some(id);
        }
        last = Instant::now();
        let number = u16::from_be_bytes([packet[2], packet[3]]);
        if continuity.gap(number) {
            video.clear();
            audio_pes.clear();
            synced = false;
            if continuity.request(last) {
                let _ = socket.send_to(&rtp::signal(rtp::REFRESH, id.1), from);
            }
        }
        for ts in packet[12..n].chunks_exact(188) {
            if ts[0] != 0x47 || ts[1] & 128 != 0 || ts[3] & 16 == 0 {
                continue;
            }
            let pid = u16::from_be_bytes([ts[1] & 31, ts[2]]);
            let offset = if ts[3] & 32 != 0 {
                5 + ts[4] as usize
            } else {
                4
            };
            if offset >= 188 {
                continue;
            }
            let data = &ts[offset..];
            let start = ts[1] & 64 != 0;
            // Local View uses fixed PIDs and one PES per encoded access unit.
            if pid == 0x101 {
                if start {
                    if !synced
                        && video
                            .windows(4)
                            .any(|s| s[..3] == [0, 0, 1] && s[3] & 31 == 7)
                    {
                        synced = true;
                    }
                    if synced && !video.is_empty() {
                        decoder.decode(EncodedInputChunk {
                            data: &video,
                            pts: None,
                        })?;
                    } else if !synced && !video.is_empty() && continuity.request(last) {
                        // Retry lost feedback, including when we joined mid-GOP.
                        let _ = socket.send_to(&rtp::signal(rtp::REFRESH, id.1), from);
                    }
                    video.clear();
                    if let Some(payload) = payload(data, 0xe0) {
                        video.extend(payload);
                    }
                } else if !video.is_empty() {
                    if video.len() + data.len() > 8 * 1024 * 1024 {
                        video.clear();
                        synced = false;
                    } else {
                        video.extend(data);
                    }
                }
            } else if pid == 0x102 {
                if start {
                    audio_pes.clear();
                    if payload(data, 0xbd).is_none() {
                        continue;
                    }
                } else if audio_pes.is_empty() {
                    continue;
                }
                audio_pes.extend(data);
                let size = 6 + u16::from_be_bytes([audio_pes[4], audio_pes[5]]) as usize;
                if audio_pes.len() >= size {
                    if let Some(bytes) = opus_data(&audio_pes[..size]) {
                        let mut pcm = [0.; config::AUDIO_SAMPLES];
                        if let Ok(count) = audio.decode_float(bytes, &mut pcm, false) {
                            if playback.is_none() {
                                playback = Some(play(samples.clone())?);
                            }
                            let mut q = samples.lock().unwrap();
                            q.extend(&pcm[..count * 2]);
                            while q.len() > 11520 {
                                q.pop_front();
                            }
                        }
                    }
                    audio_pes.clear();
                }
            }
        }
    }
    // Only a local Stop or closing the viewer sets the stop flag. Silence is not a close.
    if let Some((peer, id)) = last_peer {
        for _ in 0..3 {
            let _ = socket.send_to(&rtp::signal(rtp::CLOSED, id), peer);
        }
    }
    Ok(())
}

fn payload(pes: &[u8], kind: u8) -> Option<&[u8]> {
    if pes.get(..4)? != [0, 0, 1, kind] {
        return None;
    }
    pes.get(9 + *pes.get(8)? as usize..)
}
fn opus_data(pes: &[u8]) -> Option<&[u8]> {
    let mut bytes = payload(pes, 0xbd)?.strip_prefix(&[127, 224])?;
    let mut len = 0;
    loop {
        let (&n, rest) = bytes.split_first()?;
        bytes = rest;
        len += n as usize;
        if n != 255 {
            break;
        }
    }
    bytes.get(..len)
}
#[test]
fn resize_and_reconnect() {
    let mut p = Playback::default();
    assert!(matches!(p.poll(80, 60), Update::Unchanged));
    // Fine stripes must average to grey rather than aliasing to black or white.
    let bgra = (0..320 * 180)
        .flat_map(|x| [if x % 2 == 0 { 0 } else { 255 }; 4])
        .collect();
    let frame = Frame {
        width: 320,
        height: 180,
        bgra,
    };
    let small = shrink(&mut Resizer::new(), frame, p.bounds);
    assert_eq!((small.width, small.height), (80, 45));
    assert!(small.bgra[(22 * 80 + 40) * 4].abs_diff(128) < 5);
    p.publish(small);
    p.last_frame = Some(Instant::now() - IDLE);
    assert!(matches!(p.poll(80, 60), Update::Waiting));
    assert!(matches!(p.poll(80, 60), Update::Unchanged));
    p.publish(Frame::default());
    assert!(matches!(p.poll(80, 60), Update::Video(_)));
}
