use super::*;
#[path = "receive/video.rs"]
mod video_worker;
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

pub fn listen(picture: Picture) -> Result<(Worker, String)> {
    let identity = wire::Identity::new()?;
    let code = wire::fingerprint(&identity.public);
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, config::STREAM_PORT))?;
    // Keep IDR bursts queued while the driver submits the preceding frame.
    socket2::SockRef::from(&socket).set_recv_buffer_size(4 * 1024 * 1024)?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let worker = thread::spawn(move || {
        receive(socket, identity, picture, &flag, platform::play).map_err(|e| e.to_string())
    });
    Ok((
        Worker {
            updates: None,
            worker: Some(worker),
            stop,
        },
        code,
    ))
}

pub(super) fn receive<P>(
    socket: UdpSocket,
    identity: wire::Identity,
    picture: Picture,
    stop: &AtomicBool,
    play: impl Fn(Samples) -> Result<P>,
) -> Result<()> {
    let mut audio = opus::Decoder::new(config::AUDIO_RATE, opus::Channels::Stereo)?;
    let samples = Samples::default();
    let mut playback = None;
    let mut packet = [0; 65536];
    let mut plain = [0; wire::media::MTU];
    let mut source: Option<Session> = None;
    let mut last_tag = None;
    let discovery = if socket.local_addr()?.port() == config::STREAM_PORT {
        Some(discovery::Responder::new(&identity.public).map_err(|e| {
            format!(
                "Cannot start receiver discovery on UDP {}: {e}",
                config::DISCOVERY_PORT
            )
        })?)
    } else {
        None
    };
    let normal_timeout = socket.read_timeout()?;
    let mut negotiating = false;
    let mut server = wire::Server::new(socket, identity);
    while !stop.load(Ordering::Acquire) {
        let channel = server.active();
        if channel.is_none() {
            last_tag = None;
        }
        if source
            .as_ref()
            .is_some_and(|s| channel.is_none() || s.last.elapsed() >= IDLE)
        {
            source = None;
            samples.lock().unwrap().clear();
            playback = None;
        }
        if let (Some(active), Some(socket)) = (&mut source, channel) {
            active.reply(socket, false);
        }
        if let Some(responder) = &discovery {
            responder.poll(channel.is_none());
        }
        // The decoder becomes ready on another thread while the sender waits
        // for ACCEPT. Poll briefly only until the first decision is sent.
        let pending = source.as_ref().is_some_and(Session::negotiating);
        if pending != negotiating {
            let timeout = if pending {
                Some(Duration::from_millis(5))
            } else {
                normal_timeout
            };
            server.socket.set_read_timeout(timeout)?;
            negotiating = pending;
        }
        let (n, from) = match server.socket.recv_from(&mut packet) {
            Ok(v) => v,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                continue
            }
            Err(e) if wire::transient(&e) => continue,
            Err(e) => return Err(e.into()),
        };
        let std::net::IpAddr::V4(ip) = from.ip() else {
            continue;
        };
        if !(ip.is_private() || ip.is_loopback() || ip.is_link_local()) {
            continue;
        }
        let Some((socket, n)) = server.receive(from, &packet[..n], &mut plain) else {
            continue;
        };
        let b = &plain[..n];
        let Some(tag) = wire::Tag::parse(b) else {
            continue;
        };
        if let Some(active) = &source {
            if !active.allows(tag) {
                continue;
            }
        }
        let proposal = wire::offer(b);
        if b == tag.signal(wire::HELLO) || proposal.is_some() {
            last_tag = Some(tag);
            let (bounds, changed) = {
                let p = picture.lock().unwrap();
                (p.bounds, p.resized)
            };
            let view = if changed.is_some_and(|t| t.elapsed() < config::RESIZE_DELAY) {
                (0, 0)
            } else {
                bounds
            };
            let _ = socket.send(&tag.view(view));
            let Some(format) = proposal else { continue };
            if source.as_ref().is_none_or(|s| s.tag != tag) {
                drop(source.take());
                picture.lock().unwrap().pending = None;
                samples.lock().unwrap().clear();
                audio.reset_state()?;
                source = Some(Session::new(tag, format, picture.clone()));
            }
            let active = source.as_mut().unwrap();
            if active.format != format {
                continue;
            }
            active.last = Instant::now();
            active.reply(socket, true);
            continue;
        }
        let Some(active) = source.as_mut() else {
            continue;
        };
        if tag != active.tag || !active.accepted() {
            continue;
        }
        if &b[..4] == wire::VIDEO {
            active.video(b, socket);
        } else if &b[..4] == wire::AUDIO && socket.supports(wire::Feature::AUDIO) {
            if let (wire::media::Part::Complete(bytes), _) = active.audio.push(b) {
                let mut pcm = [0.; config::AUDIO_SAMPLES];
                let missing = active.audio.missing().min(3);
                for index in 0..missing {
                    // The following packet may carry FEC for its immediate predecessor.
                    let fec = index + 1 == missing;
                    let input = if fec { bytes.as_slice() } else { &[] };
                    if let Ok(count) = audio.decode_float(input, &mut pcm, fec) {
                        samples.lock().unwrap().extend(&pcm[..count * 2]);
                    }
                }
                if let Ok(count) = audio.decode_float(&bytes, &mut pcm, false) {
                    let mut q = samples.lock().unwrap();
                    q.extend(&pcm[..count * 2]);
                    while q.len() > 11520 {
                        q.pop_front();
                    }
                    let ready = q.len() >= config::AUDIO_SAMPLES * 3;
                    drop(q);
                    if playback.is_none() && ready {
                        playback = Some(play(samples.clone())?);
                    }
                }
            }
        }
    }
    if let (Some(socket), Some(tag)) = (server.active(), last_tag) {
        for _ in 0..3 {
            let _ = socket.send(&tag.signal(wire::CLOSED));
        }
    }
    Ok(())
}

mod session;
use session::Session;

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
