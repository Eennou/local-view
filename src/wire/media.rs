use super::*;

// Header: kind, session, generation, frame number, fragment index, count.
// Independent audio and video numbering keeps audio loss from invalidating video.
pub const MTU: usize = secure::PACKET - secure::OVERHEAD;
const HEADER: usize = 20;
pub const PAYLOAD: usize = MTU - HEADER;
const LIMIT: usize = 8 * 1024 * 1024;

pub fn send_frame(
    socket: &Channel,
    tag: Tag,
    kind: &[u8; 4],
    number: u32,
    data: &[u8],
) -> io::Result<()> {
    if data.is_empty() || data.len() > LIMIT || (kind == AUDIO && data.len() > PAYLOAD) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid encoded frame length",
        ));
    }
    let count = data.len().div_ceil(PAYLOAD) as u16;
    // Spread a frame over at most about 30 ms, including large keyframes.
    // Audio has its own sender and does not wait for these pauses.
    let burst = count.div_ceil(15).max(4) as usize;
    let mut packet = [0; MTU];
    packet[..12].copy_from_slice(&tag.signal(kind));
    packet[12..16].copy_from_slice(&number.to_be_bytes());
    packet[18..20].copy_from_slice(&count.to_be_bytes());
    for (i, chunk) in data.chunks(PAYLOAD).enumerate() {
        if i > 0 && i % burst == 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
        packet[16..18].copy_from_slice(&(i as u16).to_be_bytes());
        packet[HEADER..HEADER + chunk.len()].copy_from_slice(chunk);
        socket.send(&packet[..HEADER + chunk.len()])?;
    }
    Ok(())
}

#[derive(Default)]
pub struct Assembly {
    number: Option<u32>,
    count: u16,
    next: u16,
    data: Vec<u8>,
    received: Vec<bool>,
    final_len: usize,
    missing: u32,
}
pub enum Part {
    Ignore,
    Pending,
    Lost,
    Complete(Vec<u8>),
}
impl Assembly {
    pub fn missing(&self) -> u32 {
        self.missing
    }
    // Keep fragments of the current frame until the next frame arrives.
    pub fn push(&mut self, b: &[u8]) -> (Part, bool) {
        if !(HEADER + 1..=MTU).contains(&b.len()) {
            return (Part::Ignore, false);
        }
        let number = u32::from_be_bytes(b[12..16].try_into().unwrap());
        let index = u16::from_be_bytes([b[16], b[17]]);
        let count = u16::from_be_bytes([b[18], b[19]]);
        if index >= count
            || count as usize > LIMIT.div_ceil(PAYLOAD)
            || (index + 1 < count && b.len() != MTU)
            || (&b[..4] == AUDIO && count != 1)
        {
            return (Part::Ignore, false);
        }
        let mut gap = false;
        if self.number != Some(number) {
            self.missing = 0;
            if let Some(prev) = self.number {
                let delta = number.wrapping_sub(prev);
                if delta > i32::MAX as u32 {
                    return (Part::Ignore, false);
                }
                gap = delta != 1 || self.next != self.count;
                self.missing = delta.saturating_sub(1);
            }
            self.number = Some(number);
            self.data.clear();
            self.next = 0;
            self.count = count;
            self.received.clear();
            self.received.resize(count as usize, false);
            self.data.resize(count as usize * PAYLOAD, 0);
            self.final_len = 0;
        }
        if count != self.count {
            return (Part::Lost, true);
        }
        if self.received[index as usize] {
            return (Part::Ignore, false);
        }
        let start = index as usize * PAYLOAD;
        let end = start + b.len() - HEADER;
        if end > LIMIT {
            return (Part::Lost, true);
        }
        self.data[start..end].copy_from_slice(&b[HEADER..]);
        self.received[index as usize] = true;
        if index + 1 == count {
            self.final_len = end;
        }
        self.next += 1;
        if self.next == count {
            self.data.truncate(self.final_len);
            (Part::Complete(std::mem::take(&mut self.data)), gap)
        } else {
            (Part::Pending, gap)
        }
    }
}
