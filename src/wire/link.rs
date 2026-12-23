use super::*;
use crate::{
    config::{FEEDBACK_TIMEOUT, HEARTBEAT_INTERVAL},
    Result,
};
use std::{
    hash::BuildHasher,
    sync::{atomic::AtomicBool, Arc},
    time::Instant,
};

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
    pub socket: Arc<Channel>,
    pub tag: Tag,
    pub viewport: Option<(u32, u32)>,
    pub refresh: bool,
    format: Option<Format>,
    next: Instant,
    last: Option<Instant>,
    started: Option<Instant>,
}

impl Link {
    pub fn connect(target: Target, stop: &AtomicBool) -> Result<Self> {
        let socket = Arc::new(handshake::connect(target, VERSION, stop)?);
        let addr = target.addr;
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
            started: None,
        })
    }

    pub fn begin(&mut self, now: Instant, format: Option<Format>) {
        self.tag.generation = self.tag.generation.wrapping_add(1);
        self.format = format;
        self.last = None;
        self.started = None;
        self.next = now;
        self.refresh = false;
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
                Ok(Some(n)) => n,
                Ok(None) => continue,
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
            // Count only time spent waiting for a reply, not encoder startup.
            self.started.get_or_insert(now);
            self.next = now + HEARTBEAT_INTERVAL;
            if let Some(format) = self.format {
                self.socket.send(&self.tag.proposal(OFFER, format))?;
            } else {
                self.socket.send(&self.tag.signal(HELLO))?;
            }
        }
        if self.last.is_none() {
            if self
                .started
                .is_some_and(|t| now.duration_since(t) >= CONNECT_TIMEOUT)
            {
                return Err(format!(
                    "Connected to Local View {}, but video negotiation timed out.",
                    self.socket.peer_version()
                )
                .into());
            }
            return Ok(State::Waiting);
        }
        Ok(if self.format.is_some() {
            State::Streaming
        } else {
            State::Connected
        })
    }
}
