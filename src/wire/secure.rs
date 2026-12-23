use super::*;
use blake2::{Blake2s256, Digest};
use snow::StatelessTransportState;
use std::{
    net::{SocketAddr, SocketAddrV4},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

pub const PACKET: usize = 1328;
pub const OVERHEAD: usize = 8 + 16; // nonce and Poly1305 tag

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target {
    pub addr: SocketAddrV4,
    pub key: [u8; 32],
}

pub fn fingerprint(key: &[u8; 32]) -> String {
    let hash = Blake2s256::digest(key);
    let code = u64::from_be_bytes(hash[..8].try_into().unwrap()) % 100_000_000;
    format!("{:04} {:04}", code / 10_000, code % 10_000)
}

// Audio, video and control share a single sequence space in each direction.
pub struct Channel {
    pub(super) socket: Arc<UdpSocket>,
    pub(super) peer: SocketAddr,
    protocol: version::Protocol,
    noise: StatelessTransportState,
    next: AtomicU64,
    seen: Mutex<Window>,
}

impl Channel {
    pub(super) fn new(
        socket: Arc<UdpSocket>,
        peer: SocketAddr,
        protocol: version::Protocol,
        noise: StatelessTransportState,
    ) -> Self {
        Self {
            socket,
            peer,
            protocol,
            noise,
            next: AtomicU64::new(0),
            seen: Mutex::default(),
        }
    }

    pub fn peer_version(&self) -> Version {
        self.protocol.peer
    }

    pub fn supports(&self, feature: Feature) -> bool {
        self.protocol.supports(feature)
    }

    pub fn send(&self, data: &[u8]) -> io::Result<()> {
        let n = self
            .next
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| io::Error::other("Noise counter exhausted"))?;
        let mut buf = [0; PACKET];
        buf[..8].copy_from_slice(&n.to_be_bytes());
        let len = self
            .noise
            .write_message(n, data, &mut buf[8..])
            .map_err(io::Error::other)?;
        match self.socket.send_to(&buf[..8 + len], self.peer) {
            Err(e) if !transient(&e) => Err(e),
            _ => Ok(()),
        }
    }

    pub(super) fn recv(&self, out: &mut [u8]) -> io::Result<Option<usize>> {
        let mut buf = [0; PACKET + 1];
        // The socket is connected to the selected peer before the handshake.
        let n = match self.socket.recv(&mut buf) {
            #[cfg(windows)]
            Err(e) if e.raw_os_error() == Some(10040) => return Ok(None), // WSAEMSGSIZE
            result => result?,
        };
        Ok(self.open(&buf[..n], out))
    }

    pub(super) fn open(&self, packet: &[u8], out: &mut [u8]) -> Option<usize> {
        if !(OVERHEAD..=PACKET).contains(&packet.len()) || packet.len() - OVERHEAD > out.len() {
            return None;
        }
        let n = u64::from_be_bytes(packet[..8].try_into().ok()?);
        let len = self.noise.read_message(n, &packet[8..], out).ok()?;
        // Never advance the window on an unauthenticated counter.
        self.seen.lock().unwrap().accept(n).then_some(len)
    }
}

#[derive(Default)]
struct Window {
    high: u64,
    bits: u128,
}
impl Window {
    fn accept(&mut self, n: u64) -> bool {
        if n > self.high {
            let shift = n - self.high;
            self.bits = if shift >= 128 { 0 } else { self.bits << shift };
            self.high = n;
        }
        let age = self.high - n;
        if age >= 128 || self.bits & (1 << age) != 0 {
            return false;
        }
        self.bits |= 1 << age;
        true
    }
}
