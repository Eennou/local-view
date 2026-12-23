//! A sender broadcasts a small query. Ready receivers reply directly to its
//! ephemeral port. The destination comes from the packet source, never its body.
use crate::config::{
    DISCOVERY_INTERVAL as PERIOD, DISCOVERY_PORT as PORT, RECEIVER_TTL as TTL, STREAM_PORT,
};
use crate::wire::{fingerprint, Target};
use std::{
    collections::BTreeMap,
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    time::Instant,
};
static QUERY: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| format!("LocalView/4 discover UDP {STREAM_PORT}"));
const REPLY: &[u8] = b"LocalView/4 ready ";

fn local(addr: SocketAddr) -> Option<Ipv4Addr> {
    let SocketAddr::V4(addr) = addr else {
        return None;
    };
    let ip = *addr.ip();
    (ip.is_private() || ip.is_link_local() || ip.is_loopback()).then_some(ip)
}
fn name(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(32)
        .collect()
}
pub fn receiver_name() -> &'static str {
    static HOST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HOST.get_or_init(|| {
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::fs::read_to_string("/etc/hostname"))
            .unwrap_or_default();
        let label = name(&host);
        if label.is_empty() {
            "Receiver".to_owned()
        } else {
            label
        }
    })
}
pub struct Responder {
    socket: UdpSocket,
    response: Vec<u8>,
}
impl Responder {
    pub fn new(key: &[u8; 32]) -> io::Result<Self> {
        Self::bind(PORT, receiver_name(), key)
    }
    fn bind(port: u16, host: &str, key: &[u8; 32]) -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))?;
        socket.set_nonblocking(true)?;
        let label = name(host);
        let mut response = REPLY.to_vec();
        response.extend_from_slice(key);
        response.extend(if label.is_empty() {
            b"Receiver".as_slice()
        } else {
            label.as_bytes()
        });
        Ok(Self { socket, response })
    }
    pub fn poll(&self, ready: bool) {
        let mut buf = [0; 192];
        for _ in 0..8 {
            let Ok((len, addr)) = self.socket.recv_from(&mut buf) else {
                break;
            };
            if ready && &buf[..len] == QUERY.as_bytes() && local(addr).is_some() {
                let _ = self.socket.send_to(&self.response, addr);
            }
        }
    }
}

pub type Devices = Vec<(Target, String)>;
pub fn hint(receiving: bool) -> &'static str {
    if receiving {
        "Press Start Receiving to make this device available to senders."
    } else {
        "On the other device, select Receive and press Start Receiving."
    }
}

pub struct Browser {
    socket: UdpSocket,
    last: Option<Instant>,
    peers: BTreeMap<Ipv4Addr, ([u8; 32], String, Instant)>,
}
impl Browser {
    pub fn new() -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        socket.set_nonblocking(true)?;
        socket.set_broadcast(true)?;
        Ok(Self {
            socket,
            last: None,
            peers: BTreeMap::new(),
        })
    }
    pub fn poll(&mut self) -> Option<Devices> {
        let now = Instant::now();
        if self.last.is_none_or(|t| now.duration_since(t) >= PERIOD) {
            let _ = self.socket.send_to(
                QUERY.as_bytes(),
                SocketAddrV4::new(Ipv4Addr::BROADCAST, PORT),
            );
            self.last = Some(now);
        }
        self.collect(now, PORT)
    }
    fn collect(&mut self, now: Instant, port: u16) -> Option<Devices> {
        let before = self.peers.len();
        self.peers
            .retain(|_, (_, _, seen)| now.duration_since(*seen) < TTL);
        let mut changed = before != self.peers.len();
        let mut buf = [0; 192];
        for _ in 0..64 {
            let Ok((len, addr)) = self.socket.recv_from(&mut buf) else {
                break;
            };
            let Some(ip) = local(addr) else { continue };
            if addr.port() != port || len == buf.len() {
                continue;
            }
            let Some((key, raw)) = buf[..len]
                .strip_prefix(REPLY)
                .and_then(|b| b.split_first_chunk::<32>())
            else {
                continue;
            };
            let Ok(label) = std::str::from_utf8(raw) else {
                continue;
            };
            if label.is_empty() || name(label) != label {
                continue;
            }
            if self.peers.len() >= 64 && !self.peers.contains_key(&ip) {
                continue;
            }
            let old = self.peers.insert(ip, (*key, label.to_owned(), now));
            changed |=
                old.is_none_or(|(old_key, previous, _)| old_key != *key || previous != label);
        }
        changed.then(|| {
            self.peers
                .iter()
                .map(|(ip, (key, label, _))| {
                    let target = Target {
                        addr: SocketAddrV4::new(*ip, STREAM_PORT),
                        key: *key,
                    };
                    (target, format!("{label} · {ip} · {}", fingerprint(key)))
                })
                .collect()
        })
    }
}
#[test]
fn discovery_cycle() {
    let mut server = Responder::bind(0, "Office-PC", &[7; 32]).unwrap();
    let port = server.socket.local_addr().unwrap().port();
    let mut client = Browser::new().unwrap();
    let now = Instant::now();
    let query = |browser: &Browser, ready| {
        browser
            .socket
            .send_to(QUERY.as_bytes(), (Ipv4Addr::LOCALHOST, port))
            .unwrap();
        server.poll(ready);
    };
    query(&client, false);
    assert_eq!(client.collect(now, port), None);
    query(&client, true);
    assert_eq!(
        client.collect(now, port),
        Some(vec![(
            Target {
                addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, STREAM_PORT),
                key: [7; 32]
            },
            format!("Office-PC · 127.0.0.1 · {}", fingerprint(&[7; 32]))
        )])
    );
    query(&client, true);
    assert_eq!(client.collect(now + PERIOD, port), None);
    server.response[REPLY.len()] = 8;
    server
        .socket
        .send_to(
            &server.response,
            (
                Ipv4Addr::LOCALHOST,
                client.socket.local_addr().unwrap().port(),
            ),
        )
        .unwrap();
    let changed = client.collect(now + PERIOD, port).unwrap();
    assert_eq!(changed[0].0.key[0], 8);
    assert_eq!(client.collect(now + TTL, port), None);
    assert_eq!(client.collect(now + TTL + PERIOD, port), Some(vec![]));
}
