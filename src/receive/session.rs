use super::{video_worker::Decoder, Picture};
use crate::{
    video::{self, Format},
    wire::{
        self,
        media::{Assembly, Part},
        Tag,
    },
};
use std::{
    net::{SocketAddr, UdpSocket},
    time::Instant,
};

pub struct Session {
    peer: SocketAddr,
    pub tag: Tag,
    pub format: Format,
    decoder: Decoder,
    reported: Option<bool>,
    pub last: Instant,
    pub audio: Assembly,
    video: Assembly,
    sync: Sync,
}
impl Session {
    pub fn new(peer: SocketAddr, tag: Tag, format: Format, picture: Picture) -> Self {
        Self {
            peer,
            tag,
            format,
            decoder: Decoder::new(picture, format),
            reported: None,
            last: Instant::now(),
            audio: Assembly::default(),
            video: Assembly::default(),
            sync: Sync::default(),
        }
    }
    // Send the decision as soon as the worker completes. Echo it on
    // repeated offers in case the original response was lost.
    pub fn reply(&mut self, socket: &UdpSocket, repeat: bool) {
        if let Some(ready) = self.decoder.ready() {
            if repeat || self.reported != Some(ready) {
                let kind = if ready { wire::ACCEPT } else { wire::REJECT };
                let _ = socket.send_to(&self.tag.proposal(kind, self.format), self.peer);
                self.reported = Some(ready);
            }
        }
    }
    pub fn accepted(&self) -> bool {
        self.reported == Some(true)
    }
    pub fn allows(&self, peer: SocketAddr, tag: Tag) -> bool {
        self.peer == peer
            && self.tag.session == tag.session
            && tag.generation.wrapping_sub(self.tag.generation) <= i32::MAX as u32
    }
    pub fn video(&mut self, b: &[u8], socket: &UdpSocket) {
        let (part, gap) = self.video.push(b);
        if matches!(part, Part::Ignore) {
            return;
        }
        self.last = Instant::now();
        if self
            .sync
            .receive(self.format, part, gap, self.last, |frame| {
                self.decoder.submit(frame)
            })
        {
            let _ = socket.send_to(&self.tag.signal(wire::REFRESH), self.peer);
        }
    }
}

#[derive(Default)]
struct Sync {
    synced: bool,
    last_request: Option<Instant>,
}
impl Sync {
    fn receive(
        &mut self,
        format: Format,
        part: Part,
        gap: bool,
        now: Instant,
        submit: impl FnOnce(Vec<u8>) -> bool,
    ) -> bool {
        if gap {
            self.synced = false;
        }
        let complete = matches!(part, Part::Complete(_));
        if let Part::Complete(frame) = part {
            self.synced =
                (self.synced || video::independent(format.codec, &frame)) && submit(frame);
        }
        !self.synced && (gap || complete) && self.request(now)
    }
    fn request(&mut self, now: Instant) -> bool {
        if self
            .last_request
            .is_some_and(|t| now.duration_since(t) < wire::REFRESH_INTERVAL)
        {
            return false;
        }
        self.last_request = Some(now);
        true
    }
}

#[test]
fn loss_feedback_is_rate_limited() {
    let mut stream = Sync::default();
    let now = Instant::now();
    assert!(stream.request(now));
    assert!(!stream.request(now + wire::REFRESH_INTERVAL / 2));
    assert!(stream.request(now + wire::REFRESH_INTERVAL));
}

#[test]
fn queue_overflow_and_loss_require_a_fresh_keyframe() {
    use video::Codec;
    for (codec, key, delta) in [
        (
            Codec::H264,
            vec![0, 0, 1, 103, 77, 0, 0, 1, 104, 1, 0, 0, 1, 101, 2],
            vec![0, 0, 1, 65, 2],
        ),
        (
            Codec::H265,
            vec![
                0, 0, 1, 64, 1, 0, 0, 1, 66, 1, 0, 0, 1, 68, 1, 0, 0, 1, 38, 1,
            ],
            vec![0, 0, 1, 2, 1, 2],
        ),
        (
            Codec::Av1,
            vec![0x0a, 1, 0, 0x32, 1, 0x10],
            vec![0x32, 1, 0x30],
        ),
    ] {
        let format = Format {
            codec,
            size: (2560, 1440),
        };
        let mut sync = Sync::default();
        let now = Instant::now();
        let retry = now + wire::REFRESH_INTERVAL;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let submit = |f| tx.try_send(f).is_ok();
        assert!(!sync.receive(format, Part::Complete(key.clone()), false, now, submit));
        assert!(sync.receive(format, Part::Complete(delta.clone()), false, now, submit));
        assert_eq!(rx.recv().unwrap(), key);
        assert!(sync.receive(format, Part::Complete(delta.clone()), false, retry, submit));
        assert!(rx.try_recv().is_err());
        assert!(!sync.receive(format, Part::Complete(key.clone()), false, retry, submit));
        assert_eq!(rx.recv().unwrap(), key);
        assert!(sync.receive(
            format,
            Part::Complete(delta),
            true,
            retry + wire::REFRESH_INTERVAL,
            submit
        ));
        assert!(rx.try_recv().is_err());
    }
}
