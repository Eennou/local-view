//! One MPEG-TS program in RTP (static payload 33). All times use 90 kHz.
use std::io;
use std::time::{Duration, Instant};

use crate::config::{FEEDBACK_TIMEOUT, HEARTBEAT_INTERVAL};
pub const PING: &[u8; 4] = b"LV2?";
pub const ALIVE: &[u8; 4] = b"LV2+";
pub const CLOSED: &[u8; 4] = b"LV2-";
pub const RESIZE: &[u8; 4] = b"LV2R";
pub const REFRESH: &[u8; 4] = b"LV2I";
pub const REFRESH_INTERVAL: Duration = Duration::from_millis(300);

pub fn signal(kind: &[u8; 4], id: [u8; 4]) -> [u8; 8] {
    let mut bytes = [0; 8];
    bytes[..4].copy_from_slice(kind);
    bytes[4..].copy_from_slice(&id);
    bytes
}
pub enum Link {
    Waiting,
    Streaming,
    Closed,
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
use std::net::{SocketAddrV4, UdpSocket};

pub struct Mux {
    pub viewport: Option<(u32, u32)>,
    pub refresh: bool,
    socket: UdpSocket,
    seq: u16,
    next_ping: Instant,
    last_reply: Option<Instant>,
    ssrc: u32,
    cc: [u8; 4],
    audio: bool,
    last_tables: Option<u64>,
    timestamp: u32,
}

fn crc(data: &[u8]) -> [u8; 4] {
    let mut c = u32::MAX;
    for &b in data {
        c ^= (b as u32) << 24;
        for _ in 0..8 {
            c = if c >> 31 == 1 {
                (c << 1) ^ 0x04c11db7
            } else {
                c << 1
            };
        }
    }
    c.to_be_bytes()
}
impl Mux {
    pub fn new(addr: SocketAddrV4, audio: bool) -> io::Result<Self> {
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        socket.connect(addr)?;
        socket.set_nonblocking(true)?;
        let ssrc = std::collections::hash_map::RandomState::new();
        use std::hash::BuildHasher;
        let id = ssrc.hash_one(addr);
        Ok(Self {
            viewport: None,
            refresh: false,
            socket,
            next_ping: Instant::now(),
            last_reply: None,
            seq: id as u16,
            ssrc: (id >> 16) as u32,
            cc: [0; 4],
            audio,
            last_tables: None,
            timestamp: 0,
        })
    }
    // The connected socket filters replies by peer. The SSRC separates consecutive streams.
    pub fn link(&mut self, now: Instant) -> io::Result<Link> {
        let id = self.ssrc.to_be_bytes();
        let mut buf = [0; 64];
        for _ in 0..16 {
            match self.socket.recv(&mut buf) {
                Ok(8) if buf[..8] == signal(CLOSED, id) => return Ok(Link::Closed),
                Ok(8) if buf[..8] == signal(ALIVE, id) => self.last_reply = Some(now),
                Ok(8) if buf[..8] == signal(REFRESH, id) => self.refresh = true,
                Ok(12) if buf[..8] == signal(RESIZE, id) => {
                    let w = u16::from_be_bytes([buf[8], buf[9]]);
                    let h = u16::from_be_bytes([buf[10], buf[11]]);
                    if w > 0 && h > 0 {
                        self.viewport = Some((w.into(), h.into()));
                    }
                }
                Ok(_) => continue,
                Err(e) if transient(&e) => break,
                Err(e) => return Err(e),
            }
        }
        if now >= self.next_ping {
            self.next_ping = now + HEARTBEAT_INTERVAL;
            if let Err(e) = self.socket.send(&signal(PING, id)) {
                if !transient(&e) {
                    return Err(e);
                }
            }
        }
        Ok(
            if self
                .last_reply
                .is_some_and(|t| now.duration_since(t) < FEEDBACK_TIMEOUT)
            {
                Link::Streaming
            } else {
                Link::Waiting
            },
        )
    }
    fn send(&mut self, ts: &[u8]) -> io::Result<()> {
        for chunk in ts.chunks(188 * 7) {
            let mut packet = [0u8; 1328];
            packet[..2].copy_from_slice(&[0x80, 33]);
            packet[2..4].copy_from_slice(&self.seq.to_be_bytes());
            packet[4..8].copy_from_slice(&self.timestamp.to_be_bytes());
            packet[8..12].copy_from_slice(&self.ssrc.to_be_bytes());
            packet[12..12 + chunk.len()].copy_from_slice(chunk);
            if let Err(e) = self.socket.send(&packet[..12 + chunk.len()]) {
                if !transient(&e) {
                    return Err(e);
                }
            }
            self.seq = self.seq.wrapping_add(1);
        }
        Ok(())
    }
    // Slots 0..3 correspond to PAT, PMT, H.264, Opus.
    fn packetize(&mut self, slot: usize, mut data: &[u8], pcr: Option<u64>) -> io::Result<()> {
        let pid = [0, 0x100, 0x101, 0x102][slot];
        let mut batch = [0xff; 188 * 7];
        let mut used = 0;
        let mut first = true;
        // A detailed desktop can fill the encoder's entire rate-control buffer
        // in one IDR. Spread large frames across several small UDP bursts.
        let burst = data.len().div_ceil(184 * 7 * 30).max(12);
        let mut packets = 0;
        while !data.is_empty() {
            let b = &mut batch[used..used + 188];
            b.fill(0xff);
            b[0] = 0x47;
            b[1] = (pid >> 8) as u8 | if first { 64 } else { 0 };
            b[2] = pid as u8;
            let clock = pcr.filter(|_| first);
            let n = data.len().min(if clock.is_some() { 176 } else { 184 });
            b[3] = if n < 184 { 0x30 } else { 0x10 } | self.cc[slot];
            self.cc[slot] = (self.cc[slot] + 1) & 15;
            if n < 184 {
                b[4] = (183 - n) as u8;
                if n < 183 {
                    b[5] = 0;
                }
            }
            if let Some(t) = clock {
                b[5] = 0x10;
                b[6..10].copy_from_slice(&((t >> 1) as u32).to_be_bytes());
                b[10] = ((t & 1) << 7) as u8 | 0x7e;
                b[11] = 0;
            }
            b[188 - n..].copy_from_slice(&data[..n]);
            data = &data[n..];
            first = false;
            used += 188;
            if used == batch.len() || data.is_empty() {
                if packets == burst {
                    std::thread::sleep(Duration::from_millis(2));
                    packets = 0;
                }
                self.send(&batch[..used])?;
                packets += 1;
                used = 0
            }
        }
        Ok(())
    }
    fn table(&mut self, slot: usize, mut section: Vec<u8>) -> io::Result<()> {
        section[2] = (section.len() + 1) as u8;
        let sum = crc(&section);
        section.extend(sum);
        section.insert(0, 0);
        section.resize(184, 255);
        self.packetize(slot, &section, None)
    }
    pub fn frame(&mut self, video: bool, t: u64, bytes: &[u8]) -> io::Result<()> {
        if video {
            self.timestamp = t as u32;
            if self
                .last_tables
                .is_none_or(|last| t.saturating_sub(last) >= 9000)
            {
                self.table(0, vec![0, 0xb0, 0, 0, 1, 0xc1, 0, 0, 0, 1, 0xe1, 0])?;
                let mut pmt = vec![
                    2, 0xb0, 0, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
                ];
                if self.audio {
                    // Opus registration and DVB extension descriptor, stereo.
                    pmt.extend([
                        6, 0xe1, 2, 0xf0, 10, 5, 4, b'O', b'p', b'u', b's', 0x7f, 2, 0x80, 2,
                    ]);
                }
                self.table(1, pmt)?;
                self.last_tables = Some(t);
            }
        }
        let pts = t + 9000;
        let mut pes = vec![
            0,
            0,
            1,
            if video { 0xe0 } else { 0xbd },
            0,
            0,
            0x80,
            0x80,
            5,
            0x21 | (((pts >> 30) & 7) as u8) << 1,
            (pts >> 22) as u8,
            (pts >> 14) as u8 | 1,
            (pts >> 7) as u8,
            (pts << 1) as u8 | 1,
        ];
        if video {
            pes.extend([0, 0, 0, 1, 9, 0xf0]);
        } else {
            pes.extend([0x7f, 0xe0]);
            pes.extend(std::iter::repeat_n(255, bytes.len() / 255));
            pes.push((bytes.len() % 255) as u8);
            let len = (pes.len() + bytes.len() - 6) as u16;
            pes[4..6].copy_from_slice(&len.to_be_bytes());
        }
        pes.extend(bytes);
        self.packetize(if video { 2 } else { 3 }, &pes, video.then_some(t))
    }
}

#[test]
fn silence_retries_but_close_ends_the_session() {
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .unwrap();
    let mut mux = Mux::new(
        SocketAddrV4::new(
            std::net::Ipv4Addr::LOCALHOST,
            peer.local_addr().unwrap().port(),
        ),
        false,
    )
    .unwrap();
    let now = Instant::now();
    assert!(matches!(mux.link(now).unwrap(), Link::Waiting));
    let mut ping = [0; 8];
    let (_, sender) = peer.recv_from(&mut ping).unwrap();
    let id = mux.ssrc.to_be_bytes();
    assert_eq!(ping, signal(PING, id));
    peer.send_to(&signal(ALIVE, id), sender).unwrap();
    assert!(matches!(mux.link(now).unwrap(), Link::Streaming));
    let later = now + FEEDBACK_TIMEOUT;
    assert!(matches!(mux.link(later).unwrap(), Link::Waiting));
    peer.recv_from(&mut ping).unwrap();
    peer.send_to(&signal(ALIVE, id), sender).unwrap();
    assert!(matches!(mux.link(later).unwrap(), Link::Streaming));
    peer.send_to(&signal(CLOSED, id), sender).unwrap();
    assert!(matches!(mux.link(later).unwrap(), Link::Closed));
}
