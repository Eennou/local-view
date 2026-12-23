//! A sender broadcasts or unicasts a small query. Ready receivers reply to its
//! ephemeral port. The destination comes from the packet source, never its body.
use crate::config::{
    DISCOVERY_INTERVAL as PERIOD, DISCOVERY_PORT as PORT, RECEIVER_TTL as TTL, STREAM_PORT,
};
use crate::wire::{fingerprint, Target, Version, VERSION};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    time::Instant,
};
// Keep discovery framing stable across majors so incompatible devices remain visible.
const QUERY: &[u8] = b"LocalView discover ";
const REPLY: &[u8] = b"LocalView ready ";

fn query(version: Version) -> Vec<u8> {
    let mut packet = QUERY.to_vec();
    packet.extend(STREAM_PORT.to_be_bytes());
    packet.extend(version.encode());
    packet
}

fn is_query(packet: &[u8]) -> bool {
    packet.strip_prefix(QUERY).is_some_and(|body| {
        body.len() == 2 + Version::LEN && body.starts_with(&STREAM_PORT.to_be_bytes())
    })
}

pub fn allowed(ip: Ipv4Addr) -> bool {
    ip.is_private()
        || ip.is_link_local()
        || ip.is_loopback()
        || matches!(ip.octets(), [100, 64..=127, _, _])
}

pub fn manual_ip(text: &str) -> Result<Option<Ipv4Addr>, &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse()
        .ok()
        .filter(|&ip| allowed(ip))
        .map(Some)
        .ok_or("Enter a local or VPN IPv4 address.")
}

fn local(addr: SocketAddr) -> Option<Ipv4Addr> {
    let SocketAddr::V4(addr) = addr else {
        return None;
    };
    let ip = *addr.ip();
    allowed(ip).then_some(ip)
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
        let label = if label.is_empty() { "Receiver" } else { &label };
        let mut response = REPLY.to_vec();
        response.extend(VERSION.encode());
        response.extend_from_slice(key);
        response.push(label.len() as u8);
        response.extend_from_slice(label.as_bytes());
        Ok(Self { socket, response })
    }
    pub fn poll(&self, ready: bool) {
        let mut buf = [0; 192];
        for _ in 0..8 {
            let Ok((len, addr)) = self.socket.recv_from(&mut buf) else {
                break;
            };
            if ready && is_query(&buf[..len]) && local(addr).is_some() {
                let _ = self.socket.send_to(&self.response, addr);
            }
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Device {
    pub target: Option<Target>,
    pub caption: String,
}

pub type Devices = Vec<Device>;

#[derive(PartialEq)]
struct Announcement {
    version: Version,
    key: [u8; 32],
    label: String,
}

impl Announcement {
    fn parse(packet: &[u8]) -> Option<Self> {
        let (version, rest) = packet
            .strip_prefix(REPLY)?
            .split_first_chunk::<{ Version::LEN }>()?;
        let (key, rest) = rest.split_first_chunk::<32>()?;
        let (&len, raw) = rest.split_first()?;
        let label = std::str::from_utf8(raw).ok()?;
        if raw.len() != len as usize || label.is_empty() || name(label) != label {
            return None;
        }
        Some(Self {
            version: Version::decode(*version),
            key: *key,
            label: label.to_owned(),
        })
    }

    fn device(&self, ip: Ipv4Addr) -> Device {
        let Self {
            version,
            key,
            label,
        } = self;
        if VERSION.negotiate(*version).is_none() {
            return Device {
                target: None,
                caption: format!(
                    "{label} · {ip}\nIncompatible protocol {version} (local {VERSION})"
                ),
            };
        }
        Device {
            target: Some(Target {
                addr: SocketAddrV4::new(ip, STREAM_PORT),
                key: *key,
            }),
            caption: format!("{label} · v{version} · {ip} · {}", fingerprint(key)),
        }
    }
}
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
    manual: Option<Ipv4Addr>,
    peers: BTreeMap<Ipv4Addr, (Announcement, Instant)>,
}
impl Browser {
    pub fn new() -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        socket.set_nonblocking(true)?;
        socket.set_broadcast(true)?;
        Ok(Self {
            socket,
            last: None,
            manual: None,
            peers: BTreeMap::new(),
        })
    }
    fn search(&self, manual: Option<Ipv4Addr>, port: u16) {
        let packet = query(VERSION);
        let send = |ip: Ipv4Addr| {
            let _ = self.socket.send_to(&packet, (ip, port));
        };
        if let Some(ip) = manual {
            send(ip);
        }
        let mut sent = false;
        if let Ok(interfaces) = if_addrs::get_if_addrs() {
            for interface in interfaces {
                let if_addrs::IfAddr::V4(addr) = interface.addr else {
                    continue;
                };
                if !addr.ip.is_loopback() && u32::from(addr.netmask) < 0xffff_fffe {
                    if let Some(ip) = addr.broadcast {
                        send(ip);
                        sent = true;
                    }
                }
            }
        }
        if !sent {
            send(Ipv4Addr::BROADCAST);
        }
    }
    pub fn poll(&mut self, manual: Option<Ipv4Addr>) -> Option<Devices> {
        let now = Instant::now();
        if self.last.is_none_or(|t| now.duration_since(t) >= PERIOD) {
            self.search(manual, PORT);
            self.last = Some(now);
        }
        let changed = self.manual != manual;
        self.manual = manual;
        self.collect(now, PORT)
            .or_else(|| changed.then(|| self.devices()))
    }
    fn collect(&mut self, now: Instant, port: u16) -> Option<Devices> {
        let before = self.peers.len();
        self.peers
            .retain(|_, (_, seen)| now.duration_since(*seen) < TTL);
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
            let Some(announcement) = Announcement::parse(&buf[..len]) else {
                continue;
            };
            if self.peers.len() >= 64 && !self.peers.contains_key(&ip) {
                continue;
            }
            changed |= self
                .peers
                .get(&ip)
                .is_none_or(|(old, _)| *old != announcement);
            self.peers.insert(ip, (announcement, now));
        }
        changed.then(|| self.devices())
    }

    fn devices(&self) -> Devices {
        // Keep per-address expiry, but show each receiver once, manual address first.
        let preferred = self.manual.and_then(|ip| self.peers.get_key_value(&ip));
        let mut seen = BTreeSet::new();
        preferred
            .into_iter()
            .chain(&self.peers)
            .filter(|(_, (announcement, _))| seen.insert(&announcement.key))
            .map(|(ip, (announcement, _))| announcement.device(*ip))
            .collect()
    }
}
#[test]
fn vpn_addresses() {
    assert_eq!(manual_ip(" "), Ok(None));
    for ip in ["100.64.0.0", "100.127.255.255", "10.1.2.3", "169.254.1.1"] {
        let addr = ip.parse::<Ipv4Addr>().unwrap();
        assert_eq!(manual_ip(ip), Ok(Some(addr)));
        assert_eq!(local((addr, PORT).into()), Some(addr));
    }
    for ip in ["100.63.255.255", "100.128.0.0", "8.8.8.8", "::1", "10.1.2"] {
        assert!(manual_ip(ip).is_err());
    }
}

#[test]
fn multiple_interfaces_share_one_receiver() {
    let mut client = Browser::new().unwrap();
    let now = Instant::now();
    let lan = Ipv4Addr::new(10, 0, 0, 1);
    let vpn = Ipv4Addr::new(100, 64, 0, 1);
    let other = Ipv4Addr::new(192, 168, 0, 1);
    for (ip, key, seen) in [
        (vpn, 1, now + PERIOD),
        (lan, 1, now),
        (other, 2, now + PERIOD),
    ] {
        let announcement = Announcement {
            version: VERSION,
            key: [key; 32],
            label: "Office-PC".into(),
        };
        client.peers.insert(ip, (announcement, seen));
    }
    let addresses = |devices: Devices| {
        devices
            .into_iter()
            .map(|device| *device.target.unwrap().addr.ip())
            .collect::<Vec<_>>()
    };
    assert_eq!(addresses(client.devices()), [lan, other]);
    client.manual = Some(vpn);
    assert_eq!(addresses(client.devices()), [vpn, other]);
    client.manual = None;
    assert_eq!(
        addresses(client.collect(now + TTL, PORT).unwrap()),
        [vpn, other]
    );
}

#[test]
fn discovery_cycle() {
    let mut server = Responder::bind(0, "Office-PC", &[7; 32]).unwrap();
    let port = server.socket.local_addr().unwrap().port();
    let mut client = Browser::new().unwrap();
    let now = Instant::now();
    let request = |browser: &Browser, ready| {
        browser
            .socket
            .send_to(&query(VERSION), (Ipv4Addr::LOCALHOST, port))
            .unwrap();
        server.poll(ready);
    };
    request(&client, false);
    assert_eq!(client.collect(now, port), None);
    request(&client, true);
    assert_eq!(
        client.collect(now, port),
        Some(vec![Device {
            target: Some(Target {
                addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, STREAM_PORT),
                key: [7; 32]
            }),
            caption: format!(
                "Office-PC · v{VERSION} · 127.0.0.1 · {}",
                fingerprint(&[7; 32])
            )
        }])
    );
    request(&client, true);
    assert_eq!(client.collect(now + PERIOD, port), None);
    server.response[REPLY.len() + Version::LEN] = 8;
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
    assert_eq!(changed[0].target.unwrap().key[0], 8);
    assert_eq!(client.collect(now + TTL, port), None);
    assert_eq!(client.collect(now + TTL + PERIOD, port), Some(vec![]));
}

#[test]
fn incompatible_receivers_are_visible_but_unavailable() {
    let mut server = Responder::bind(0, "Office-PC", &[7; 32]).unwrap();
    let port = server.socket.local_addr().unwrap().port();
    let mut client = Browser::new().unwrap();
    let now = Instant::now();
    let mut bytes = VERSION.encode();
    bytes[1] ^= 1;
    let other = Version::decode(bytes);
    let discover = |server: &Responder, client: &mut Browser| {
        client
            .socket
            .send_to(&query(other), (Ipv4Addr::LOCALHOST, port))
            .unwrap();
        server.poll(true);
        client.collect(now, port).unwrap().pop().unwrap()
    };
    assert!(discover(&server, &mut client).target.is_some());
    server.response[REPLY.len()..REPLY.len() + Version::LEN].copy_from_slice(&bytes);
    let device = discover(&server, &mut client);
    assert!(device.target.is_none());
    assert!(device
        .caption
        .contains(&format!("Incompatible protocol {other}")));
}

#[test]
fn discovery_rejects_truncated_and_oversized_packets() {
    let mut request = query(VERSION);
    let mut reply = Responder::bind(0, "Office-PC", &[7; 32]).unwrap().response;
    for len in 0..request.len() {
        assert!(!is_query(&request[..len]));
    }
    for len in 0..reply.len() {
        assert!(Announcement::parse(&reply[..len]).is_none());
    }
    request.push(0);
    reply.push(0);
    assert!(!is_query(&request));
    assert!(Announcement::parse(&reply).is_none());
}
