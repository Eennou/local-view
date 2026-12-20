use std::time::Duration;

pub const STREAM_PORT: u16 = 5004;
pub const DISCOVERY_PORT: u16 = 5006;
pub const DISCOVERY_INTERVAL: Duration = Duration::from_secs(2);
pub const RECEIVER_TTL: Duration = Duration::from_secs(7);
pub const UI_REFRESH: Duration = Duration::from_millis(300);
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(500);
pub const FEEDBACK_TIMEOUT: Duration = Duration::from_secs(2);
pub const VIDEO_IDLE: Duration = Duration::from_secs(2);

pub const FPS: u32 = 30;
pub const VIDEO_BITRATE: u64 = 6_000_000;
pub const MAX_BITRATE: u64 = 10_000_000;
pub const VIDEO_BUFFER: Duration = Duration::from_millis(300);
pub const VIDEO_TICKS: u64 = 90_000 / FPS as u64;

// Opus stereo, 20 ms per packet. PipeWire uses the same rate in pipewire.c.
pub const AUDIO_RATE: u32 = 48_000;
pub const AUDIO_SAMPLES: usize = AUDIO_RATE as usize * 2 / 50;
pub const AUDIO_TICKS: u64 = 90_000 / 50;
pub const AUDIO_QUEUE: usize = AUDIO_SAMPLES * 10;
