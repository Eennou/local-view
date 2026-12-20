use super::*;
use std::net::UdpSocket;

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
        Ok(Box::new(move |frame, _, _| {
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
        .expect("No decoded picture");
    assert_eq!((frame.width, frame.height), (1920, 1080));
    let q = rx.try_recv().expect("No audio");
    assert!(q.lock().unwrap().iter().any(|v| v.abs() > 0.01));
    assert!(frame.bgra[0].abs_diff(160) < 10);
}
