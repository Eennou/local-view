use super::*;
use video::{Codec, Codecs, Format};
use wire::{Link, State};

struct Stream {
    format: Format,
    sender: video::Sender,
    last_key: Option<Instant>,
    streaming: bool,
}

fn open(
    link: &mut Link,
    size: (u32, u32),
    remaining: &mut Codecs,
    failures: &mut Vec<String>,
) -> Result<Stream> {
    while let Some(codec) = remaining.next() {
        let format = Format { codec, size };
        link.begin(Instant::now(), Some(format));
        match video::Sender::new(link.socket.try_clone()?, link.tag, format) {
            Ok(sender) => {
                return Ok(Stream {
                    format,
                    sender,
                    last_key: None,
                    streaming: false,
                })
            }
            Err(err) => {
                eprintln!("{codec} encoder unavailable: {err}");
                failures.push(format!("{codec}: {err}"));
            }
        }
    }
    Err(format!(
        "No common hardware video codec for {}x{}. {}",
        size.0,
        size.1,
        failures.join(". ")
    )
    .into())
}

fn status(codec: Codec, audio: bool) -> &'static str {
    match (codec, audio) {
        (Codec::Av1, true) => "Sharing screen with audio (AV1)",
        (Codec::H265, true) => "Sharing screen with audio (H.265)",
        (Codec::H264, true) => "Sharing screen with audio (H.264)",
        (Codec::Av1, false) => "Sharing screen (AV1)",
        (Codec::H265, false) => "Sharing screen (H.265)",
        (Codec::H264, false) => "Sharing screen (H.264)",
    }
}

pub(super) fn run(
    addr: SocketAddrV4,
    samples: Option<Samples>,
    mut capture: Capture,
    stop: &AtomicBool,
    notify: std::sync::mpsc::Sender<&'static str>,
    allowed: Codecs,
) -> Result<()> {
    let mut link = Link::new(addr)?;
    let mut opus = if samples.is_some() {
        Some(opus::Encoder::new(
            config::AUDIO_RATE,
            opus::Channels::Stereo,
            opus::Application::Audio,
        )?)
    } else {
        None
    };
    let mut stream: Option<Stream> = None;
    let mut remaining = allowed;
    let mut failures = Vec::new();
    let mut frame = Frame::default();
    let mut nv12 = Vec::new();
    let mut start = Instant::now();
    let mut next = 0;
    let mut audio_time = 0;
    while !stop.load(Ordering::Acquire) {
        match link.poll(Instant::now())? {
            State::Closed => return Ok(()),
            State::Waiting => {
                if cfg!(target_os = "linux") {
                    capture(&mut frame, link.viewport, stop)?;
                }
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            State::Reconnect => {
                let _ = notify.send("Reconnecting...");
                stream = None;
                start = Instant::now();
                next = 0;
                continue;
            }
            State::Rejected => {
                let old = stream.take().unwrap();
                let size = old.format.size;
                eprintln!("{} rejected by receiver", old.format.codec);
                failures.push(format!("{}: receiver could not decode", old.format.codec));
                drop(old);
                stream = Some(open(&mut link, size, &mut remaining, &mut failures)?);
                continue;
            }
            State::Connected => {}
            State::Streaming => {
                let active = stream.as_mut().unwrap();
                if !active.streaming {
                    eprintln!(
                        "Streaming {} at {}x{}",
                        active.format.codec, active.format.size.0, active.format.size.1
                    );
                    active.streaming = true;
                    start = Instant::now();
                    next = 0;
                    audio_time = 0;
                    if let Some(q) = &samples {
                        q.lock().unwrap().clear();
                    }
                    let _ = notify.send(status(active.format.codec, samples.is_some()));
                }
            }
        }
        if cfg!(target_os = "linux")
            || frame.width == 0
            || start.elapsed().as_micros() * 9 / 100 >= next as u128
        {
            capture(
                &mut frame,
                Some(link.viewport.unwrap_or(config::DEFAULT_DISPLAY)),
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
        let size = (frame.width & !1, frame.height & !1);
        let (width, height) = size;
        if !video::valid(size) {
            return Err(format!("Unsupported frame size {width}x{height}").into());
        }
        if stream.as_ref().is_none_or(|s| s.format.size != size) {
            drop(stream.take());
            remaining = allowed;
            failures.clear();
            nv12.resize(width as usize * height as usize * 3 / 2, 0);
            stream = Some(open(&mut link, size, &mut remaining, &mut failures)?);
            continue;
        }
        let active = stream.as_mut().unwrap();
        let now = (start.elapsed().as_micros() * 9 / 100) as u64;
        if let (Some(q), Some(enc)) = (&samples, &mut opus) {
            while now >= audio_time + config::AUDIO_TICKS {
                let mut pcm = [0.; config::AUDIO_SAMPLES];
                {
                    let mut queue = q.lock().unwrap();
                    for v in &mut pcm {
                        *v = queue.pop_front().unwrap_or_default();
                    }
                }
                let mut buf = [0; wire::media::PAYLOAD];
                let n = enc.encode_float(&pcm, &mut buf)?;
                link.audio(&buf[..n])?;
                audio_time += config::AUDIO_TICKS;
            }
        }
        if now >= next {
            let key = active
                .last_key
                .is_none_or(|t| link.refresh && t.elapsed() >= wire::REFRESH_INTERVAL);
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
            match active.sender.submit(&nv12, now, key) {
                Ok(true) if key => {
                    active.last_key = Some(Instant::now());
                    link.refresh = false;
                }
                Err(e) => {
                    eprintln!("{} encoder failed: {e}", active.format.codec);
                    failures.push(format!("{}: {e}", active.format.codec));
                    drop(stream.take());
                    stream = Some(open(&mut link, size, &mut remaining, &mut failures)?);
                    continue;
                }
                _ => {}
            }
            next = (now / config::VIDEO_TICKS + 1) * config::VIDEO_TICKS;
        }
        thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}
