use super::*;
use crate::{
    config::{FEEDBACK_TIMEOUT, HEARTBEAT_INTERVAL},
    video::Codec,
};
use std::time::Instant;

pub(super) fn pair() -> (Link, Channel) {
    let (link, server) = connected();
    (link, server.into_channel())
}

pub(super) fn connected() -> (Link, Server) {
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let std::net::SocketAddr::V4(addr) = peer.local_addr().unwrap() else {
        unreachable!()
    };
    let identity = Identity::new().unwrap();
    let target = Target {
        addr,
        key: identity.public,
    };
    let client = std::thread::spawn(move || {
        Link::connect(target, &std::sync::atomic::AtomicBool::new(false)).unwrap()
    });
    let mut server = Server::new(peer, identity);
    let mut request = [0; 128];
    let (n, from) = server.socket.recv_from(&mut request).unwrap();
    server.receive(from, &request[..n], &mut []);
    server.socket.connect(from).unwrap();
    (client.join().unwrap(), server)
}
fn read(peer: &Channel) -> Vec<u8> {
    let mut b = [0; media::MTU];
    let n = peer.recv(&mut b).unwrap().unwrap();
    b[..n].to_vec()
}
// A loopback send can return before the nonblocking socket becomes readable.
fn response(link: &mut Link, now: Instant, previous: State) -> State {
    let start = Instant::now();
    loop {
        let state = link.poll(now).unwrap();
        if state != previous || start.elapsed() >= Duration::from_secs(1) {
            return state;
        }
        std::thread::yield_now();
    }
}
const HEVC: Format = Format {
    codec: Codec::H265,
    size: (2560, 1440),
};

#[test]
fn offer_timeout_starts_after_encoder_setup() {
    let (mut link, peer) = pair();
    let now = Instant::now();
    link.begin(now, Some(HEVC));
    assert_eq!(link.poll(now + CONNECT_TIMEOUT).unwrap(), State::Waiting);
    assert_eq!(offer(&read(&peer)), Some(HEVC));
}

#[test]
fn retry_confirm_reconnect_and_close() {
    let (mut link, peer) = pair();
    let now = Instant::now();
    assert_eq!(link.poll(now).unwrap(), State::Waiting);
    assert_eq!(read(&peer), link.tag.signal(HELLO));
    peer.send(&link.tag.view((1024, 768))).unwrap();
    assert_eq!(response(&mut link, now, State::Waiting), State::Connected);
    assert_eq!(link.viewport, Some((1024, 768)));

    link.begin(now, Some(HEVC));
    let old = link.tag;
    assert_eq!(link.poll(now).unwrap(), State::Waiting);
    let first = read(&peer);
    assert_eq!(offer(&first), Some(HEVC));
    // Lost reply and a resize packet are not acceptance.
    peer.send(&old.view((640, 480))).unwrap();
    let later = now + HEARTBEAT_INTERVAL;
    assert_eq!(link.poll(later).unwrap(), State::Waiting);
    assert_eq!(read(&peer), first);
    let accept = old.proposal(ACCEPT, HEVC);
    for _ in 0..2 {
        peer.send(&accept).unwrap();
    }
    assert_eq!(response(&mut link, later, State::Waiting), State::Streaming);
    let timeout = later + FEEDBACK_TIMEOUT;
    assert_eq!(link.poll(timeout).unwrap(), State::Reconnect);
    assert_ne!(link.tag, old);
    peer.send(&accept).unwrap();
    assert_eq!(link.poll(timeout).unwrap(), State::Waiting);
    assert_eq!(read(&peer), link.tag.signal(HELLO));
    peer.send(&link.tag.view((1920, 1080))).unwrap();
    assert_eq!(
        response(&mut link, timeout, State::Waiting),
        State::Connected
    );
    let resized = Format {
        size: (1920, 1080),
        ..HEVC
    };
    link.begin(timeout, Some(resized));
    peer.send(&old.signal(CLOSED)).unwrap();
    peer.send(&link.tag.proposal(ACCEPT, HEVC)).unwrap();
    peer.send(&link.tag.proposal(
        ACCEPT,
        Format {
            codec: Codec::Av1,
            ..resized
        },
    ))
    .unwrap();
    assert_eq!(link.poll(timeout).unwrap(), State::Waiting);
    peer.send(&link.tag.proposal(ACCEPT, resized)).unwrap();
    assert_eq!(
        response(&mut link, timeout, State::Waiting),
        State::Streaming
    );
    peer.send(&link.tag.signal(CLOSED)).unwrap();
    assert_eq!(
        response(&mut link, timeout, State::Streaming),
        State::Closed
    );
}

#[test]
fn legacy_silence_and_invalid_formats_never_start_video() {
    let (mut link, peer) = pair();
    let now = Instant::now();
    let mut alive = b"LV2+".to_vec();
    alive.extend(link.tag.session.to_be_bytes());
    peer.send(&alive).unwrap();
    assert_eq!(link.poll(now).unwrap(), State::Waiting);
    assert!(link
        .poll(now + Duration::from_secs(11))
        .unwrap_err()
        .to_string()
        .contains("video negotiation timed out"));
    let mut bad = link.tag.proposal(OFFER, HEVC);
    for mask in [0, 3, 7, 8, 255] {
        bad[16] = mask;
        assert!(offer(&bad).is_none());
    }
    for size in [(0, 2), (1921, 1080), (8200, 2160), (2, 5000)] {
        assert!(offer(&link.tag.proposal(OFFER, Format { size, ..HEVC })).is_none());
    }
}

#[test]
fn only_sender_encode_and_receiver_decode_must_intersect() {
    fn negotiate(mut encoders: Codecs, decoders: Codecs) -> Option<Codec> {
        let (mut link, peer) = pair();
        let now = Instant::now();
        let mut previous: Option<(Tag, Format)> = None;
        while let Some(codec) = encoders.next() {
            link.begin(now, Some(Format { codec, ..HEVC }));
            if let Some((tag, format)) = previous {
                peer.send(&tag.proposal(ACCEPT, format)).unwrap();
                peer.send(&tag.proposal(REJECT, format)).unwrap();
            }
            assert_eq!(link.poll(now).unwrap(), State::Waiting);
            let format = offer(&read(&peer)).unwrap();
            let kind = if decoders.0 & format.codec as u8 != 0 {
                ACCEPT
            } else {
                REJECT
            };
            peer.send(&link.tag.proposal(kind, format)).unwrap();
            match response(&mut link, now, State::Waiting) {
                State::Streaming => return Some(codec),
                State::Rejected => previous = Some((link.tag, format)),
                state => panic!("{state:?}"),
            }
        }
        None
    }
    assert_eq!(negotiate(Codecs(4), Codecs(6)), Some(Codec::Av1));
    let expected = crate::config::VIDEO_CODEC_PRIORITY
        .into_iter()
        .find(|codec| 3 & *codec as u8 != 0);
    assert_eq!(negotiate(Codecs::ALL, Codecs(3)), expected);
    assert_eq!(negotiate(Codecs(3), Codecs(5)), Some(Codec::H264));
    assert_eq!(negotiate(Codecs(4), Codecs(3)), None);
    assert_eq!(negotiate(Codecs(0), Codecs::ALL), None);
    assert_eq!(negotiate(Codecs::ALL, Codecs(0)), None);
}

#[test]
fn fragmented_access_units_loss_recovery_and_audio() {
    use media::{send_frame, Assembly, Part};
    let (link, peer) = pair();
    for (codec, head) in [
        (
            Codec::H264,
            vec![0, 0, 1, 103, 77, 0, 0, 1, 104, 1, 0, 0, 1, 101, 2],
        ),
        (
            Codec::H265,
            vec![
                0, 0, 1, 64, 1, 0, 0, 1, 66, 1, 0, 0, 1, 68, 1, 0, 0, 1, 38, 1,
            ],
        ),
        (
            Codec::Av1,
            vec![0x12, 0, 0x0a, 1, 0, 0x32, 0xb8, 0x17, 0x10],
        ),
    ] {
        let mut video = Assembly::default();
        let mut audio = Assembly::default();
        let mut key = head.clone();
        key.resize(head.len() + 2999, 88);
        assert!(video::independent(codec, &key));
        let send = |i| send_frame(&link.socket, link.tag, VIDEO, i, &key).unwrap();
        send(u32::MAX);
        let first = read(&peer);
        assert!(matches!(video.push(&first), (Part::Pending, false)));
        assert!(matches!(video.push(&first), (Part::Ignore, false)));
        let late = read(&peer);
        assert!(matches!(video.push(&read(&peer)), (Part::Pending, false)));
        assert!(matches!(video.push(&late), (Part::Complete(x), false) if x == key));
        send_frame(&link.socket, link.tag, AUDIO, 1, &[9, 7]).unwrap();
        assert!(matches!(audio.push(&read(&peer)),(Part::Complete(x),false) if x==[9,7]));
        send(0);
        assert!(matches!(video.push(&read(&peer)), (Part::Pending, false)));
        assert!(matches!(video.push(&read(&peer)), (Part::Pending, false)));
        assert!(
            matches!(video.push(&read(&peer)),(Part::Complete(x),false) if x==key && video::independent(codec,&x))
        );
        send(2);
        assert!(matches!(video.push(&read(&peer)), (Part::Pending, true)));
        read(&peer);
        read(&peer);
    }
}
