use std::time::Duration;

// 26.12.3 can start without a monitor on Windows 10 x64 (upstream #486).
#[allow(dead_code)]
pub const VDD_X64: (&str, &str) = (
    "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/24.12.24/Signed-Driver-v24.12.24-x64.zip",
    "f93e7ce3d640c83c419b1b72d2c83b2d8e34d83e8b7ba11f3328a40d2da82fa4",
);
#[allow(dead_code)]
pub const VDD_ARM64: (&str, &str) = (
    "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/26.12.3/VirtualDisplayDriver-ARM64.Driver.Only.zip",
    "7cab01391c58219fd37d04d01114a1f9b55241c321b3b0b074ffbaa3868c2274",
);

pub const STREAM_PORT: u16 = 5004;
pub const DISCOVERY_PORT: u16 = 5006;
pub const DISCOVERY_INTERVAL: Duration = Duration::from_secs(2);
pub const RECEIVER_TTL: Duration = Duration::from_secs(7);
pub const UI_REFRESH: Duration = Duration::from_millis(300);
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(500);
pub const FEEDBACK_TIMEOUT: Duration = Duration::from_secs(2);
pub const VIDEO_IDLE: Duration = Duration::from_secs(2);
pub const RESIZE_DELAY: Duration = Duration::from_millis(500);
#[cfg(windows)]
pub const DISPLAY_TIMEOUT: Duration = Duration::from_secs(25);
pub const DEFAULT_DISPLAY: (u32, u32) = (1920, 1080);
pub const MAX_VIRTUAL_DISPLAY: (u32, u32) = (3840, 2160); // long and short sides
#[cfg(windows)]
pub const DISPLAY_HOST_GRACE: Duration = Duration::from_secs(8);
#[cfg(windows)]
pub const DRIVER_UNPACK_TIMEOUT: Duration = Duration::from_secs(15);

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
