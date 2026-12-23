//! Vulkan Video adapter for CPU-resident NV12 frames.
use super::{Codec, Format, Picture};
use crate::{config, Result};
use pixelforge::{
    decoder::{DecodeConfig, DecodeStatus, FramePoll},
    BitDepth, ChromaFormat, EncodeConfig, Frame, RateControl, VideoContext, VideoContextBuilder,
    VideoInstance, YuvDownloader, YuvLayout, YuvUploader,
};
use std::sync::Mutex;

fn codec(codec: Codec) -> pixelforge::Codec {
    match codec {
        Codec::H264 => pixelforge::Codec::H264,
        Codec::H265 => pixelforge::Codec::H265,
        Codec::Av1 => pixelforge::Codec::AV1,
    }
}

fn require_hardware(context: &VideoContext) -> Result<()> {
    // pixelforge uses its own ash build, so compare Vulkan's numeric device type.
    if context.device_properties().device_type.as_raw() == ash::vk::PhysicalDeviceType::CPU.as_raw()
    {
        return Err("Vulkan Video selected a software device".into());
    }
    Ok(())
}

// Keep the loader alive across attempts, but give each stream its own device.
// PixelForge retains retired encoder semaphores until the device is dropped.
struct Cache {
    instance: Option<VideoInstance>,
    prepared: Option<VideoContext>,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    instance: None,
    prepared: None,
});

impl Cache {
    fn build(&mut self, builder: VideoContextBuilder) -> Result<VideoContext> {
        if self.instance.is_none() {
            self.instance = Some(builder.build_instance()?);
        }
        let context = builder.build_on(self.instance.as_ref().unwrap())?;
        require_hardware(&context)?;
        Ok(context)
    }
}

pub(super) fn prepare() {
    let mut cache = CACHE.lock().unwrap();
    if cache.prepared.is_none() {
        // PixelForge enables the available video codecs on the selected GPU.
        // Don't require any particular codec or direction during warm-up.
        cache.prepared = cache
            .build(VideoContextBuilder::new().app_name("Local View"))
            .ok();
    }
}

fn context(codec: pixelforge::Codec, encode: bool) -> Result<VideoContext> {
    let mut cache = CACHE.lock().unwrap();
    if let Some(context) = cache.prepared.take_if(|ctx| {
        if encode {
            ctx.supports_encode(codec)
        } else {
            ctx.supports_decode(codec)
        }
    }) {
        return Ok(context);
    }
    // Another GPU may support this codec. Keep the spare for the next
    // candidate if this one fails, including on machines without AV1 encode.
    let builder = VideoContextBuilder::new().app_name("Local View");
    cache.build(if encode {
        builder.require_encode(codec)
    } else {
        builder.require_decode(codec)
    })
}

pub struct Encoder {
    encoder: pixelforge::Encoder,
    uploader: YuvUploader,
    size: (u32, u32),
    bitrate: u32,
}

impl Encoder {
    pub fn new(format: Format) -> Result<Self> {
        if !super::valid(format.size) {
            return Err("Invalid video size".into());
        }
        let codec = codec(format.codec);
        let context = context(codec, true)?;
        let settings = EncodeConfig::new(codec, format.size.0, format.size.1)
            .with_frame_rate(config::FPS, 1)
            .with_rate_control(RateControl::Cbr {
                bitrate: config::VIDEO_BITRATE.try_into()?,
            })
            .with_gop_size(config::FPS * 5)
            .with_max_reference_frames(1);
        let encoder = pixelforge::Encoder::new(context, settings)?;
        let uploader = YuvUploader::for_encoder(&encoder)?;
        Ok(Self {
            encoder,
            uploader,
            size: format.size,
            bitrate: config::VIDEO_BITRATE.try_into()?,
        })
    }

    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        if bitrate != self.bitrate {
            self.encoder
                .set_rate_control(RateControl::Cbr { bitrate })?;
            self.bitrate = bitrate;
        }
        Ok(())
    }

    pub fn encode(&mut self, frame: &[u8], _pts: u64, key: bool) -> Result<Vec<u8>> {
        let expected = YuvLayout::Nv12.frame_size(self.size.0, self.size.1);
        if frame.len() != expected {
            return Err("Invalid NV12 frame size".into());
        }
        if key {
            self.encoder.request_idr();
        }
        let slot = self.encoder.input_slot()?;
        self.uploader.upload_to(&slot, YuvLayout::Nv12, frame)?;
        let packet = pollster::block_on(self.encoder.submit(Frame::input(slot))?)?;
        Ok(packet.data)
    }
}

pub struct Decoder {
    decoder: pixelforge::decoder::Decoder,
    downloader: YuvDownloader,
    sequence: u64,
}

impl Decoder {
    pub fn new(format: Format) -> Result<Self> {
        if !super::valid(format.size) {
            return Err("Invalid video size".into());
        }
        let codec = codec(format.codec);
        let context = context(codec, false)?;
        let decoder = pixelforge::decoder::Decoder::new(context.clone(), DecodeConfig::new(codec))?;
        let downloader = YuvDownloader::new(&context)?;
        Ok(Self {
            decoder,
            downloader,
            sequence: 0,
        })
    }

    /// Returns true if the stream needs a new keyframe.
    pub fn decode(&mut self, bytes: &[u8], mut output: impl FnMut(Picture)) -> Result<bool> {
        let status = self.decoder.decode(bytes, self.sequence)?;
        self.sequence = self.sequence.wrapping_add(1);
        self.drain(&mut output)?;
        Ok(matches!(status, DecodeStatus::NeedsKeyframe))
    }

    pub fn reset(&mut self) -> Result<()> {
        self.decoder.reset()?;
        self.drain(|_| {})
    }

    pub fn poll(&mut self, output: impl FnMut(Picture)) -> Result<()> {
        self.drain(output)
    }

    fn drain(&mut self, mut output: impl FnMut(Picture)) -> Result<()> {
        while let FramePoll::Frame(frame) = self.decoder.try_next_frame()? {
            let mut raw = self.downloader.download(&frame)?;
            if raw.bit_depth != BitDepth::Eight || raw.chroma_format != ChromaFormat::Yuv420 {
                return Err("Vulkan decoder returned unsupported pixel format".into());
            }
            raw.y.append(&mut raw.uv);
            output(Picture {
                width: raw.width,
                height: raw.height,
                nv12: raw.y,
            });
        }
        Ok(())
    }
}

#[test]
#[ignore = "Requires Vulkan Video AV1 decode hardware"]
fn hardware_av1_decode() {
    // A 12-frame 320x240 low-overhead AV1 stream generated from a gray image;
    // each range is one temporal unit, as it arrives over the wire.
    let data = include_bytes!("fixtures/av1-gray.obu");
    let offsets = [0, 40, 65, 88, 110, 135, 156, 196, 221, 244, 266, 291, 312];
    let format = Format {
        codec: Codec::Av1,
        size: (320, 240),
    };
    let mut decoder = Decoder::new(format).unwrap();
    let mut count = 0;
    let mut output = |p: Picture| {
        assert_eq!((p.width, p.height), format.size);
        assert_eq!(p.nv12.len(), 320 * 240 * 3 / 2);
        assert!(p.nv12[2000].abs_diff(126) < 8);
        count += 1;
    };
    assert!(decoder
        .decode(&data[offsets[1]..offsets[2]], &mut output)
        .unwrap());
    decoder.reset().unwrap();
    for (i, range) in offsets.windows(2).enumerate() {
        let frame = &data[range[0]..range[1]];
        if i == 0 || i == 6 {
            assert!(super::independent(Codec::Av1, frame));
        }
        decoder.decode(frame, &mut output).unwrap();
    }
    decoder.decoder.flush().unwrap();
    decoder.drain(&mut output).unwrap();
    assert_eq!(count, 12);
}

#[test]
#[ignore = "Requires Vulkan Video AV1 decode hardware"]
fn hardware_delivers_frame_without_following_input() {
    use std::{
        cell::Cell,
        time::{Duration, Instant},
    };
    let data = include_bytes!("fixtures/av1-gray.obu");
    let mut decoder = Decoder::new(Format {
        codec: Codec::Av1,
        size: (320, 240),
    })
    .unwrap();
    let count = Cell::new(0);
    let output = |_: Picture| count.set(count.get() + 1);
    assert!(!decoder.decode(&data[..40], &output).unwrap());
    let deadline = Instant::now() + Duration::from_secs(2);
    while count.get() == 0 && Instant::now() < deadline {
        decoder.poll(&output).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(count.get(), 1);
}

#[test]
#[ignore = "Requires Vulkan Video H.264 and H.265 encode/decode hardware"]
fn hardware_roundtrip() {
    use super::{bitstream::Headers, independent};
    for codec in [Codec::H264, Codec::H265] {
        let format = Format {
            codec,
            size: (2560, 1440),
        };
        let mut encoder = Encoder::new(format).unwrap();
        let mut decoder = Decoder::new(format).unwrap();
        let mut headers = Headers::default();
        let frame = vec![128; 2560 * 1440 * 3 / 2];
        let mut decoded = 0;
        for i in 0..15 {
            if i == 5 {
                encoder.set_bitrate(3_000_000).unwrap();
            }
            let key = i % 5 == 0;
            let mut data = encoder.encode(&frame, i * 3000, key).unwrap();
            assert!(headers.prepare(codec, &mut data).unwrap());
            if key {
                assert!(independent(codec, &data));
            }
            decoder
                .decode(&data, |p| {
                    assert_eq!((p.width, p.height), format.size);
                    assert_eq!(p.nv12.len(), frame.len());
                    assert!(p.nv12[2000].abs_diff(128) < 6);
                    decoded += 1;
                })
                .unwrap();
        }
        assert!(decoded >= 7, "{codec}: only {decoded} frames decoded");
    }
}

#[test]
#[ignore = "Requires Vulkan Video AV1 encode and decode hardware"]
fn hardware_av1_roundtrip_if_available() {
    let format = Format {
        codec: Codec::Av1,
        size: (2560, 1440),
    };
    let context = match VideoContextBuilder::new()
        .require_encode(pixelforge::Codec::AV1)
        .build()
    {
        Ok(context) => context,
        Err(error) => {
            eprintln!("SKIPPED Vulkan AV1 encoding: {error}");
            return;
        }
    };
    require_hardware(&context).expect("AV1 encode selected a software device");
    drop(context);
    let mut encoder = Encoder::new(format).expect("AV1 encoder initialization failed");
    let mut decoder = Decoder::new(format).expect("AV1 encode available but decoder unavailable");
    let mut headers = super::bitstream::Headers::default();
    let frame = vec![128; 2560 * 1440 * 3 / 2];
    let mut decoded = 0;
    for i in 0..15 {
        let key = i % 5 == 0;
        let mut data = encoder.encode(&frame, i * 3000, key).unwrap();
        assert!(headers.prepare(Codec::Av1, &mut data).unwrap());
        if key {
            assert!(super::independent(Codec::Av1, &data));
        }
        assert!(!decoder
            .decode(&data, |p| {
                assert_eq!((p.width, p.height), format.size);
                assert_eq!(p.nv12.len(), frame.len());
                decoded += 1;
            })
            .unwrap());
    }
    decoder.decoder.flush().unwrap();
    decoder
        .drain(|p| {
            assert_eq!((p.width, p.height), format.size);
            decoded += 1;
        })
        .unwrap();
    assert!(decoded >= 12, "AV1: only {decoded} frames decoded");
}
