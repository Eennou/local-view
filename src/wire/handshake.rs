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

// NK with empty payloads: ephemeral public key and authentication tag.
const PREFIX: &[u8; 4] = b"LV4K";
const MESSAGE_LEN: usize = 4 + 32 + 16;
type Message = [u8; MESSAGE_LEN];

pub(super) fn builder<'a>() -> Result<Builder<'a>> {
    Ok(Builder::new("Noise_NK_25519_ChaChaPoly_BLAKE2s".parse()?).prologue(PREFIX)?)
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
    ) -> Result<(Channel, Message)> {
        let mut state = builder()?
            .local_private_key(&self.private)?
            .build_responder()?;
        state.read_message(&request[4..], &mut [])?;
        let mut reply = [0; MESSAGE_LEN];
        reply[..4].copy_from_slice(PREFIX);
        state.write_message(&[], &mut reply[4..])?;
        Ok((
            Channel::new(socket, peer, state.into_stateless_transport_mode()?),
            reply,
        ))
    }
}

pub fn connect(target: Target, stop: &AtomicBool) -> Result<Channel> {
    if !valid_key(&target.key) {
        return Err("Invalid receiver key".into());
    }
    let socket = Arc::new(UdpSocket::bind("0.0.0.0:0")?);
    socket.connect(target.addr)?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    let mut state = builder()?
        .remote_public_key(&target.key)?
        .build_initiator()?;
    let mut request = [0; MESSAGE_LEN];
    request[..4].copy_from_slice(PREFIX);
    state.write_message(&[], &mut request[4..])?;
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
        if n == request.len()
            && buf.starts_with(PREFIX)
            && valid_key(&buf[4..36])
            && state.read_message(&buf[4..n], &mut []).is_ok()
        {
            socket.set_nonblocking(true)?;
            return Ok(Channel::new(
                socket,
                target.addr.into(),
                state.into_stateless_transport_mode()?,
            ));
        }
    }
    Err(format!(
        "No secure LV4 reply from {}. Check the receiver code and UDP port.",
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
