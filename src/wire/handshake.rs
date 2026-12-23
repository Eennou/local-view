use super::*;
use crate::{
    config::{HEARTBEAT_INTERVAL, VIDEO_IDLE},
    Result,
};
use curve25519_dalek::montgomery::MontgomeryPoint;
use snow::Builder;
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};
use zeroize::Zeroizing;

// Both NK messages carry the sender's full version as authenticated payload.
const PREFIX: &[u8; 4] = b"LV:K";
const MESSAGE_LEN: usize = 4 + 32 + Version::LEN + 16;
type Message = [u8; MESSAGE_LEN];

fn builder<'a>() -> Result<Builder<'a>> {
    Ok(Builder::new("Noise_NK_25519_ChaChaPoly_BLAKE2s".parse()?).prologue(PREFIX)?)
}

fn write_version(state: &mut snow::HandshakeState, version: Version) -> Result<Message> {
    let mut packet = [0; MESSAGE_LEN];
    packet[..4].copy_from_slice(PREFIX);
    state.write_message(&version.encode(), &mut packet[4..])?;
    Ok(packet)
}

fn read_version(state: &mut snow::HandshakeState, packet: &Message) -> Result<Version> {
    let mut payload = [0; Version::LEN];
    state.read_message(&packet[4..], &mut payload)?;
    Ok(Version::decode(payload))
}

fn valid_key(key: &[u8]) -> bool {
    // Reject low-order X25519 inputs before using the default Snow resolver.
    MontgomeryPoint(key.try_into().unwrap())
        .mul_clamped([0; 32])
        .to_bytes()
        != [0; 32]
}

pub struct Identity {
    private: Zeroizing<Vec<u8>>,
    pub public: [u8; 32],
}
impl Identity {
    pub fn new() -> Result<Self> {
        let pair = builder()?.generate_keypair()?;
        Ok(Self {
            private: Zeroizing::new(pair.private),
            public: pair.public.try_into().unwrap(),
        })
    }

    fn answer(
        &self,
        socket: Arc<UdpSocket>,
        peer: SocketAddr,
        request: &Message,
    ) -> Result<(Option<Channel>, Message)> {
        let mut state = builder()?
            .local_private_key(&self.private)?
            .build_responder()?;
        let remote = read_version(&mut state, request)?;
        let reply = write_version(&mut state, VERSION)?;
        // Return our version even on mismatch so the sender can explain the failure.
        let Some(protocol) = VERSION.negotiate(remote) else {
            return Ok((None, reply));
        };
        let channel = Channel::new(
            socket,
            peer,
            protocol,
            state.into_stateless_transport_mode()?,
        );
        Ok((Some(channel), reply))
    }
}

pub(super) fn initiate(key: &[u8], version: Version) -> Result<(snow::HandshakeState, Message)> {
    let mut state = builder()?.remote_public_key(key)?.build_initiator()?;
    let request = write_version(&mut state, version)?;
    Ok((state, request))
}

pub(super) fn connect(target: Target, local: Version, stop: &AtomicBool) -> Result<Channel> {
    if !valid_key(&target.key) {
        return Err("Invalid receiver key".into());
    }
    let socket = Arc::new(UdpSocket::bind("0.0.0.0:0")?);
    socket.connect(target.addr)?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    let (mut state, request) = initiate(&target.key, local)?;
    let start = Instant::now();
    let mut next = start;
    let mut buf = [0; 65536];
    while start.elapsed() < CONNECT_TIMEOUT && !stop.load(Ordering::Acquire) {
        if Instant::now() >= next {
            if let Err(e) = socket.send(&request) {
                if !transient(&e) {
                    return Err(e.into());
                }
            }
            next = Instant::now() + HEARTBEAT_INTERVAL;
        }
        let n = match socket.recv(&mut buf) {
            Ok(v) => v,
            Err(e) if transient(&e) => continue,
            Err(e) => return Err(e.into()),
        };
        let Ok(reply) = <&Message>::try_from(&buf[..n]) else {
            continue;
        };
        if !reply.starts_with(PREFIX) || !valid_key(&reply[4..36]) {
            continue;
        }
        let Ok(remote) = read_version(&mut state, reply) else {
            continue;
        };
        let protocol = local.negotiate(remote).ok_or_else(|| {
            format!("Incompatible protocol versions (sender {local}, receiver {remote})")
        })?;
        socket.set_nonblocking(true)?;
        return Ok(Channel::new(
            socket,
            target.addr.into(),
            protocol,
            state.into_stateless_transport_mode()?,
        ));
    }
    Err(format!(
        "No secure Local View reply from {}. Check the receiver code and UDP port.",
        target.addr
    )
    .into())
}

pub struct Server {
    identity: Identity,
    pub socket: Arc<UdpSocket>,
    connection: Option<Connection>,
}
struct Connection {
    channel: Channel,
    request: Message,
    reply: Message,
    last: Instant,
}
impl Server {
    #[cfg(test)]
    pub(super) fn into_channel(self) -> Channel {
        self.connection.unwrap().channel
    }

    pub fn new(socket: UdpSocket, identity: Identity) -> Self {
        Self {
            identity,
            socket: Arc::new(socket),
            connection: None,
        }
    }

    pub fn active(&mut self) -> Option<&Channel> {
        // Release the viewer promptly, but keep the authenticated channel while
        // the sender probes hardware encoders before its first offer.
        let idle = self.connection.as_ref()?.last.elapsed();
        if idle >= CONNECT_TIMEOUT {
            self.connection = None;
        }
        self.connection
            .as_ref()
            .filter(|_| idle < VIDEO_IDLE)
            .map(|c| &c.channel)
    }

    pub fn receive<'a>(
        &'a mut self,
        peer: SocketAddr,
        packet: &[u8],
        out: &mut [u8],
    ) -> Option<(&'a Channel, usize)> {
        if packet.starts_with(PREFIX) {
            let request: &Message = packet.try_into().ok()?;
            if let Some(c) = &self.connection {
                // Retries must never reset transport counters.
                if c.request == *request {
                    if c.channel.peer == peer {
                        let _ = self.socket.send_to(&c.reply, peer);
                    }
                    return None;
                }
                if c.last.elapsed() < VIDEO_IDLE {
                    return None;
                }
            }
            if valid_key(&request[4..36]) {
                let (channel, reply) = self
                    .identity
                    .answer(self.socket.clone(), peer, request)
                    .ok()?;
                let _ = self.socket.send_to(&reply, peer);
                let channel = channel?;
                self.connection = Some(Connection {
                    channel,
                    request: *request,
                    reply,
                    last: Instant::now(),
                });
            }
            return None;
        }
        let c = self.connection.as_mut()?;
        if c.channel.peer != peer {
            return None;
        }
        let len = c.channel.open(packet, out)?;
        c.last = Instant::now();
        Some((&c.channel, len))
    }
}

#[test]
fn mismatched_major_does_not_claim_receiver_and_reconnect_renegotiates() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let SocketAddr::V4(addr) = socket.local_addr().unwrap() else {
        unreachable!()
    };
    let identity = Identity::new().unwrap();
    let target = Target {
        addr,
        key: identity.public,
    };
    let mut server = Server::new(socket, identity);
    let attempt = |server: &mut Server, local| {
        let client = std::thread::spawn(move || {
            connect(target, local, &AtomicBool::new(false)).map_err(|e| e.to_string())
        });
        let mut packet = [0; 128];
        let (n, from) = server.socket.recv_from(&mut packet).unwrap();
        server.receive(from, &packet[..n], &mut []);
        client.join().unwrap()
    };
    let mut bytes = VERSION.encode();
    bytes[1] ^= 1;
    let other = Version::decode(bytes);
    let error = attempt(&mut server, other).err().unwrap();
    assert!(error.contains(&format!("sender {other}, receiver {VERSION}")));
    assert!(server.connection.is_none());

    let client = attempt(&mut server, VERSION).unwrap();
    assert_eq!(client.peer_version(), VERSION);
    assert_eq!(server.active().unwrap().peer_version(), VERSION);
    server.connection.as_mut().unwrap().last -= CONNECT_TIMEOUT;
    assert!(server.active().is_none());
    let mut bytes = VERSION.encode();
    bytes[3] ^= 1;
    bytes[5] ^= 1;
    let newer = Version::decode(bytes);
    let client = attempt(&mut server, newer).unwrap();
    assert_eq!(client.peer_version(), VERSION);
    assert_eq!(server.active().unwrap().peer_version(), newer);
    assert!(client.supports(Feature::AUDIO));
}

#[test]
fn delayed_offer_survives_video_idle_but_not_connection_expiry() {
    let (link, mut server) = super::tests::connected();
    let mut packet = [0; 128];
    let mut out = [0; 64];
    let format = crate::video::Format {
        codec: crate::video::Codec::H264,
        size: (1280, 720),
    };
    for (idle, expected) in [(VIDEO_IDLE, true), (CONNECT_TIMEOUT, false)] {
        server.connection.as_mut().unwrap().last -= idle;
        assert!(server.active().is_none());
        link.socket.send(&link.tag.proposal(OFFER, format)).unwrap();
        let (n, from) = server.socket.recv_from(&mut packet).unwrap();
        let received = server.receive(from, &packet[..n], &mut out);
        assert_eq!(received.is_some(), expected);
    }
}
