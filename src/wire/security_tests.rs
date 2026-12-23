use super::{tests::pair, *};

#[test]
fn receiver_code_is_stable_and_zero_padded() {
    assert_eq!(fingerprint(&[7; 32]), "0717 2637");
    assert_ne!(
        Identity::new().unwrap().public,
        Identity::new().unwrap().public
    );
}

#[test]
fn authenticated_datagrams_allow_reordering_and_reject_replays() {
    let (link, peer) = pair();
    let data = link.tag.signal(CLOSED);
    let send = || {
        link.socket.send(&data).unwrap();
        let mut buf = [0; secure::PACKET];
        let (n, _) = peer.socket.recv_from(&mut buf).unwrap();
        assert_eq!(n, data.len() + secure::OVERHEAD);
        assert_ne!(&buf[8..8 + data.len()], &data);
        buf[..n].to_vec()
    };

    let first = send();
    let second = send();
    let mut out = [0; 64];
    assert!(peer.open(&data, &mut out).is_none());
    for i in [0, 8, second.len() - 1] {
        let mut bad = second.clone();
        bad[i] ^= 1;
        assert!(peer.open(&bad, &mut out).is_none());
    }
    for packet in [&second, &first] {
        assert_eq!(peer.open(packet, &mut out), Some(data.len()));
        assert_eq!(&out[..data.len()], &data);
        assert!(peer.open(packet, &mut out).is_none());
    }
    let old = send();
    for _ in 0..127 {
        send();
    }
    assert!(peer.open(&send(), &mut out).is_some());
    assert!(peer.open(&old, &mut out).is_none());
    let (_, other) = pair();
    assert!(other.open(&first, &mut out).is_none());
}

#[test]
fn handshake_pins_the_key_and_retries_the_same_reply() {
    let identity = Identity::new().unwrap();
    let wrong = Identity::new().unwrap();
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let peer = client.local_addr().unwrap();
    let server_public = identity.public;
    let mut server = Server::new(UdpSocket::bind("127.0.0.1:0").unwrap(), identity);
    let request = |key: &[u8]| {
        let mut nk = handshake::builder()
            .unwrap()
            .remote_public_key(key)
            .unwrap()
            .build_initiator()
            .unwrap();
        let mut packet = [0; 52];
        packet[..4].copy_from_slice(b"LV4K");
        nk.write_message(&[], &mut packet[4..]).unwrap();
        packet
    };
    let correct = request(&server_public);
    server.receive(peer, &request(&wrong.public), &mut []);
    assert!(server.active().is_none());
    let mut response = || {
        server.receive(peer, &correct, &mut []);
        let mut buf = [0; 52];
        assert_eq!(client.recv_from(&mut buf).unwrap().0, buf.len());
        buf
    };
    assert_eq!(response(), response());
}
