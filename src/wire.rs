//! Local View. All integers use network byte order. A session is scoped
//! to one UDP endpoint. Each encoder attempt has a fresh generation.
use crate::video::{self, Codecs, Format};
use std::{io, net::UdpSocket, time::Duration};

mod handshake;
mod link;
mod secure;
mod version;
pub use handshake::{Identity, Server};
pub use link::{Link, State};
pub use secure::{fingerprint, Channel, Target};
pub use version::{Feature, Version, VERSION};
pub mod media;

pub const HELLO: &[u8; 4] = b"LV:?";
pub const VIEW: &[u8; 4] = b"LV:R";
pub const OFFER: &[u8; 4] = b"LV:O";
pub const ACCEPT: &[u8; 4] = b"LV:+";
pub const REJECT: &[u8; 4] = b"LV:!";
pub const CLOSED: &[u8; 4] = b"LV:-";
pub const REFRESH: &[u8; 4] = b"LV:I";
pub const VIDEO: &[u8; 4] = b"LV:V";
pub const AUDIO: &[u8; 4] = b"LV:A";
pub const REFRESH_INTERVAL: Duration = Duration::from_millis(300);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Tag {
    pub session: u32,
    pub generation: u32,
}
impl Tag {
    pub fn parse(b: &[u8]) -> Option<Self> {
        Some(Self {
            session: u32::from_be_bytes(b.get(4..8)?.try_into().ok()?),
            generation: u32::from_be_bytes(b.get(8..12)?.try_into().ok()?),
        })
    }
    pub fn signal(self, kind: &[u8; 4]) -> [u8; 12] {
        let mut b = [0; 12];
        b[..4].copy_from_slice(kind);
        b[4..8].copy_from_slice(&self.session.to_be_bytes());
        b[8..].copy_from_slice(&self.generation.to_be_bytes());
        b
    }
    pub fn view(self, size: (u32, u32)) -> [u8; 16] {
        let mut b = [0; 16];
        b[..12].copy_from_slice(&self.signal(VIEW));
        b[12..14].copy_from_slice(&(size.0.min(65535) as u16).to_be_bytes());
        b[14..].copy_from_slice(&(size.1.min(65535) as u16).to_be_bytes());
        b
    }
    pub fn proposal(self, kind: &[u8; 4], format: Format) -> [u8; 17] {
        let mut b = [0; 17];
        b[..16].copy_from_slice(&self.view(format.size));
        b[..4].copy_from_slice(kind);
        b[16] = format.codec as u8;
        b
    }
}
pub fn dimensions(b: &[u8]) -> (u32, u32) {
    (
        u16::from_be_bytes([b[12], b[13]]) as u32,
        u16::from_be_bytes([b[14], b[15]]) as u32,
    )
}
pub fn offer(b: &[u8]) -> Option<Format> {
    if b.len() != 17 || &b[..4] != OFFER {
        return None;
    }
    let size = dimensions(b);
    let codec = Codecs(b[16]).next()?;
    (video::valid(size) && b[16] == codec as u8).then_some(Format { codec, size })
}

pub fn transient(e: &io::Error) -> bool {
    use io::ErrorKind::*;
    matches!(
        e.kind(),
        WouldBlock
            | TimedOut
            | ConnectionRefused
            | ConnectionReset
            | ConnectionAborted
            | NetworkDown
            | NetworkUnreachable
            | HostUnreachable
            | AddrNotAvailable
            | Interrupted
            | NotConnected
    )
}

#[cfg(test)]
mod security_tests;
#[cfg(test)]
mod tests;
