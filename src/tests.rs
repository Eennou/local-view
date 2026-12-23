use super::*;
use std::net::{SocketAddrV4, UdpSocket};

#[test]
#[ignore = "H.264 encode and decode integration test"]
fn native_roundtrip() {
    roundtrip(false, video::Codec::H264);
}

#[test]
#[ignore = "H.264 encode and decode integration test"]
fn detailed_desktop_roundtrip() {
    roundtrip(true, video::Codec::H264);
}

#[test]
#[ignore = "Requires H.265 hardware encode and decode"]
fn h265_loss_recovery_with_audio() {
    roundtrip(true, video::Codec::H265);
}

fn roundtrip(detailed: bool, codec: video::Codec) {
    let picture = receive::Picture::default();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, socket.local_addr().unwrap().port());
    socket
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let stop = flag.clone();
    let proxy = UdpSocket::bind("127.0.0.1:0").unwrap();
    let relay_addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, proxy.local_addr().unwrap().port());
    let running = stop.clone();
    let relay = detailed.then(move || {
        thread::spawn(move || {
            proxy
                .set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            let mut packet = [0; 1500];
            let mut sender = None;
            let mut dropped = false;
            let mut requested = false;
            while !running.load(Ordering::Acquire) {
                let Ok((n, from)) = proxy.recv_from(&mut packet) else {
                    continue;
                };
                if from == addr.into() {
                    // Encrypted REFRESH is 12 bytes plus the counter and tag.
                    assert!(!packet[..n].starts_with(wire::REFRESH));
                    requested |= dropped && n == 36;
                    proxy.send_to(&packet[..n], sender.unwrap()).unwrap();
                } else {
                    sender = Some(from);
                    // Lose a fragment of the first IDR, before the decoder can sync.
                    if n == 1328 && !dropped {
                        dropped = true;
                        continue;
                    }
                    proxy.send_to(&packet[..n], addr).unwrap();
                }
            }
            assert!(dropped && requested);
        })
    });
    let addr = if detailed { relay_addr } else { addr };
    let out = picture.clone();
    let identity = wire::Identity::new().unwrap();
    let addr = Target {
        addr,
        key: identity.public,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = thread::spawn(move || {
        receive::receive(socket, identity, out, &flag, |q| Ok(tx.send(q)?))
            .map_err(|e| e.to_string())
    });
    let mut sender = Worker::start_with(addr, true, video::Codecs(codec as u8), move |samples| {
        let q = samples.unwrap();
        Ok(Box::new(move |frame, _, _| {
            frame.width = 1920;
            frame.height = 1080;
            if frame.bgra.is_empty() {
                frame.bgra.resize(1920 * 1080 * 4, 160);
                if detailed {
                    // Fixed rows of high-contrast, text-sized strokes.
                    let mut seed = 42u32;
                    for y in 40..1040 {
                        for x in 40..1880 {
                            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                            if y % 18 < 11 && x % 9 < 6 && seed >> 30 == 0 {
                                let i = (y * 1920 + x) * 4;
                                frame.bgra[i..i + 3].fill(20);
                            }
                        }
                    }
                }
            }
            let mut pcm = q.lock().unwrap();
            while pcm.len() < 6000 {
                let a = (pcm.len() as f32 * 0.03).sin() * 0.1;
                pcm.extend([a, a]);
            }
            Ok(())
        }))
    });
    let started = Instant::now();
    let deadline = started + Duration::from_secs(6);
    while Instant::now() < deadline
        && !reader.is_finished()
        && picture.lock().unwrap().pending.is_none()
    {
        if let Some(msg) = sender.ended() {
            panic!("{msg}")
        }
        thread::sleep(Duration::from_millis(30));
    }
    let mut delivered = 0;
    let first_frame = started.elapsed();
    let mut latest = None;
    if detailed {
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            if let Some(frame) = picture.lock().unwrap().pending.take() {
                latest = Some(frame);
                delivered += 1;
            }
            thread::sleep(Duration::from_millis(5));
        }
        eprintln!("Received {delivered} desktop frames in 3s");
    }
    let q = rx.recv_timeout(Duration::from_secs(2)).expect("No audio");
    stop.store(true, Ordering::Release);
    if let Some(relay) = relay {
        relay.join().unwrap();
        sender.stop.store(true, Ordering::Release);
    }
    reader.join().unwrap().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !sender.worker.as_ref().unwrap().is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(sender.ended().as_deref(), Some("Stopped"));
    let frame = picture
        .lock()
        .unwrap()
        .pending
        .take()
        .or(latest)
        .expect("No decoded picture");
    assert_eq!((frame.width, frame.height), (1920, 1080));
    assert!(q.lock().unwrap().iter().any(|v| v.abs() > 0.01));
    assert!(frame.bgra[0].abs_diff(160) < 10);
    if detailed {
        assert!(
            first_frame < Duration::from_secs(3),
            "Recovery took {first_frame:?}"
        );
        assert!(delivered >= 45);
    }
}

#[test]
#[ignore = "Requires a shared hardware codec for both sizes"]
fn negotiate_and_resize() {
    video::prepare();
    let picture = receive::Picture::default();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, socket.local_addr().unwrap().port());
    socket
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let monitor = socket.try_clone().unwrap();
    let normal_timeout = monitor.read_timeout().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let out = picture.clone();
    let identity = wire::Identity::new().unwrap();
    let addr = Target {
        addr,
        key: identity.public,
    };
    let (audio_tx, audio_rx) = std::sync::mpsc::channel();
    let reader = thread::spawn(move || {
        receive::receive(socket, identity, out, &flag, |q| Ok(audio_tx.send(q)?))
            .map_err(|e| e.to_string())
    });
    let large = Arc::new(AtomicBool::new(false));
    let resize = large.clone();
    let mut sender = Worker::start(addr, true, move |samples| {
        let q = samples.unwrap();
        Ok(Box::new(move |frame, _, _| {
            q.lock().unwrap().resize(6000, 0.12);
            (frame.width, frame.height) = if resize.load(Ordering::Acquire) {
                (2560, 1440)
            } else {
                (640, 360)
            };
            frame
                .bgra
                .resize((frame.width * frame.height * 4) as usize, 160);
            Ok(())
        }))
    });
    for expected in [(640, 360), (2560, 1440)] {
        let start = Instant::now();
        loop {
            if let Some(msg) = sender.ended() {
                panic!("{msg}");
            }
            if let Some(msg) = sender.status() {
                eprintln!("{expected:?} {msg}");
            }
            if picture
                .lock()
                .unwrap()
                .pending
                .take()
                .is_some_and(|f| (f.width, f.height) == expected)
            {
                eprintln!("{expected:?} first picture in {:?}", start.elapsed());
                assert_eq!(monitor.read_timeout().unwrap(), normal_timeout);
                break;
            }
            assert!(
                !reader.is_finished() && start.elapsed() < Duration::from_secs(15),
                "Missing {expected:?}"
            );
            thread::sleep(Duration::from_millis(15));
        }
        large.store(true, Ordering::Release);
    }
    let audio = audio_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("No audio after negotiation");
    assert!(!audio.lock().unwrap().is_empty());
    stop.store(true, Ordering::Release);
    reader.join().unwrap().unwrap();
}
