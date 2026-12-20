use super::*;
use std::{
    io::Write,
    net::UdpSocket,
    process::{Command, Stdio},
};
#[test]
#[ignore = "Vulkan Video H.264 + FFmpeg"]
fn loopback() {
    for audio in [false, true] {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let mut sender = Worker::start(
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, sock.local_addr().unwrap().port()),
            audio,
            |samples| {
                let mut pos = 0;
                Ok(Box::new(move |frame| {
                    frame.width = 640;
                    frame.height = 360;
                    frame.bgra.resize(640 * 360 * 4, 80);
                    frame.bgra[pos % 360 * 2560..(pos % 360 + 1) * 2560].fill(240);
                    if let Some(q) = &samples {
                        let mut q = q.lock().unwrap();
                        while q.len() < 3840 {
                            let f = ((q.len() as f32) * 0.03).sin() * 0.1;
                            q.extend([f, f]);
                        }
                    }
                    pos += 1;
                    Ok(())
                }))
            },
        );
        let mut data = Vec::new();
        let mut buf = [0; 1600];
        let mut last = None;
        let begin = Instant::now();
        let mut late = None;
        while begin.elapsed() < Duration::from_secs(8) {
            if let Some(msg) = sender.ended() {
                panic!("{msg}")
            }
            if let Ok(n) = sock.recv(&mut buf) {
                let t = Instant::now();
                if t.duration_since(*late.get_or_insert(t)) < Duration::from_millis(500) {
                    continue;
                }
                assert_eq!(buf[1], 33);
                assert_eq!((n - 12) % 188, 0);
                let seq = u16::from_be_bytes([buf[2], buf[3]]);
                if let Some(s) = last {
                    assert_eq!(s, seq)
                }
                last = Some(seq.wrapping_add(1));
                data.extend_from_slice(&buf[12..n]);
                if t.duration_since(late.unwrap()) > Duration::from_secs(2) {
                    break;
                }
            }
        }
        drop(sender);
        assert!(!data.is_empty());
        let mut probe = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-f",
                "mpegts",
                "-i",
                "pipe:0",
                "-map",
                "0:v",
                "-map",
                "0:a?",
                "-f",
                "null",
                "-",
            ])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = probe.stdin.take().unwrap();
        let writer = thread::spawn(move || pipe.write_all(&data));
        let out = probe.wait_with_output().unwrap();
        writer.join().unwrap().unwrap();
        let log = String::from_utf8_lossy(&out.stderr);
        eprintln!("{log}");
        assert!(out.status.success());
        assert!(log.contains("Video: h264") && log.contains("640x360"));
        assert_eq!(log.contains("Audio: opus"), audio);
    }
}
#[test]
#[ignore = "Vulkan Video H.264 encode and decode"]
fn native_roundtrip() {
    let picture = receive::Picture::default();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, socket.local_addr().unwrap().port());
    socket
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let stop = flag.clone();
    let out = picture.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = thread::spawn(move || {
        receive::receive(socket, out, true, &flag, |q| Ok(tx.send(q)?)).map_err(|e| e.to_string())
    });
    let mut sender = Worker::start(addr, true, |samples| {
        let q = samples.unwrap();
        Ok(Box::new(move |frame| {
            frame.width = 1920;
            frame.height = 1080;
            frame.bgra.resize(1920 * 1080 * 4, 160);
            let mut pcm = q.lock().unwrap();
            while pcm.len() < 6000 {
                let a = (pcm.len() as f32 * 0.03).sin() * 0.1;
                pcm.extend([a, a]);
            }
            Ok(())
        }))
    });
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline
        && !reader.is_finished()
        && picture.lock().unwrap().pending.is_none()
    {
        if let Some(msg) = sender.ended() {
            panic!("{msg}")
        }
        thread::sleep(Duration::from_millis(30));
    }
    stop.store(true, Ordering::Release);
    reader.join().unwrap().unwrap();
    let frame = picture
        .lock()
        .unwrap()
        .pending
        .take()
        .expect("No decoded picture");
    assert_eq!((frame.width, frame.height), (1920, 1080));
    let q = rx.try_recv().expect("No audio");
    assert!(q.lock().unwrap().iter().any(|v| v.abs() > 0.01));
    assert!(frame.bgra[0].abs_diff(160) < 10);
}
