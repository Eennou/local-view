use super::*;
use crate::{
    config::{FEEDBACK_TIMEOUT, HEARTBEAT_INTERVAL},
    Result,
};
use std::{hash::BuildHasher, net::SocketAddrV4, time::Instant};

#[derive(Debug, PartialEq)]
pub enum State {
    Waiting,
    Connected,
    Streaming,
    Rejected,
    Closed,
    Reconnect,
}

pub struct Link {
    pub socket: UdpSocket,
    pub tag: Tag,
    pub viewport: Option<(u32, u32)>,
    pub refresh: bool,
    format: Option<Format>,
    next: Instant,
    last: Option<Instant>,
    started: Instant,
    audio: u32,
}

impl Link {
    pub fn new(addr: SocketAddrV4) -> io::Result<Self> {
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        socket.connect(addr)?;
        socket.set_nonblocking(true)?;
        let session = std::collections::hash_map::RandomState::new().hash_one(addr) as u32;
        let now = Instant::now();
        Ok(Self {
            socket,
            tag: Tag {
                session,
                generation: 0,
            },
            viewport: None,
            refresh: false,
            format: None,
            next: now,
            last: None,
            started: now,
            audio: 0,
        })
    }

    pub fn begin(&mut self, now: Instant, format: Option<Format>) {
        self.tag.generation = self.tag.generation.wrapping_add(1);
        self.format = format;
        self.last = None;
        self.started = now;
        self.next = now;
        self.refresh = false;
        self.audio = 0;
    }

    pub fn poll(&mut self, now: Instant) -> Result<State> {
        if self
            .last
            .is_some_and(|t| now.duration_since(t) >= FEEDBACK_TIMEOUT)
        {
            self.begin(now, None);
            return Ok(State::Reconnect);
        }
        let mut buf = [0; 64];
        for _ in 0..16 {
            let n = match self.socket.recv(&mut buf) {
                Ok(n) => n,
                Err(e) if transient(&e) => break,
                Err(e) => return Err(e.into()),
            };
            let b = &buf[..n];
            if Tag::parse(b) != Some(self.tag) {
                continue;
            }
            if b == self.tag.signal(CLOSED) {
                return Ok(State::Closed);
            }
            if b == self.tag.signal(REFRESH) {
                self.refresh = true;
            }
            if n == 16 && &b[..4] == VIEW {
                let (w, h) = dimensions(b);
                if w > 0 && h > 0 {
                    self.viewport = Some((w, h));
                }
                if self.format.is_none() {
                    self.last = Some(now);
                }
            }
            if let Some(format) = self.format {
                if b == self.tag.proposal(REJECT, format) {
                    return Ok(State::Rejected);
                }
                if b == self.tag.proposal(ACCEPT, format) {
                    self.last = Some(now);
                }
            }
        }
        if now >= self.next {
            self.next = now + HEARTBEAT_INTERVAL;
            if let Some(format) = self.format {
                send(&self.socket, &self.tag.proposal(OFFER, format))?;
            } else {
                send(&self.socket, &self.tag.signal(HELLO))?;
            }
        }
        if self.last.is_none() {
            if now.duration_since(self.started) >= Duration::from_secs(10) {
                return Err(
                    "No Local View v3 reply. Check the connection and update both devices.".into(),
                );
            }
            return Ok(State::Waiting);
        }
        Ok(if self.format.is_some() {
            State::Streaming
        } else {
            State::Connected
        })
    }
    pub fn audio(&mut self, bytes: &[u8]) -> io::Result<()> {
        media::send_frame(&self.socket, self.tag, AUDIO, self.audio, bytes)?;
        self.audio = self.audio.wrapping_add(1);
        Ok(())
    }
}
