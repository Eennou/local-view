//! Keep GPU callbacks short. Conversion and packet pacing run on our own workers.
use super::{Codec, Format, Picture};
use crate::{config, Result};
use gpu_video::{capabilities::DeviceType, parameters::*, *};
use std::{num::NonZeroU32, sync::mpsc, time::Duration};

fn open<T>(mut create: impl FnMut(VideoDevice) -> Result<T>) -> Result<T> {
    let instance = VideoInstance::new(&VideoInstanceDescriptor::default())?;
    let mut error: Box<dyn std::error::Error> = "No compatible Vulkan Video device".into();
    for adapter in instance.iter_adapters()? {
        if matches!(adapter.info().device_type, DeviceType::Cpu) {
            continue;
        }
        let Ok(device) = adapter.create_device(&VideoDeviceDescriptor::default()) else {
            continue;
        };
        match create(device) {
            Ok(codec) => return Ok(codec),
            Err(e) => error = e,
        }
    }
    Err(error)
}

enum Engine {
    Avc(BytesEncoderH264),
    Hevc(BytesEncoderH265),
}
pub struct Encoder {
    engine: Engine,
    size: (u32, u32),
    packets: mpsc::Receiver<Vec<u8>>,
}

fn params<P>(profile: P) -> EncoderOutputParameters<P> {
    let mut settings = VideoDevice::encoder_output_parameters_low_latency(
        profile,
        RateControl::ConstantBitrate {
            bitrate: config::VIDEO_BITRATE,
            virtual_buffer_size: Duration::from_secs(1),
        },
    );
    settings.color_space = Some(ColorSpace::BT709);
    settings.color_range = Some(ColorRange::Limited);
    settings.idr_period = NonZeroU32::new(config::FPS * 5);
    settings.max_references = NonZeroU32::new(1);
    settings.inline_stream_params = Some(true);
    settings
}

impl Encoder {
    pub fn new(format: Format) -> Result<Self> {
        if format.codec == Codec::Av1 {
            return Err("No Vulkan AV1 encoder backend".into());
        }
        let (w, h) = format.size;
        let input_parameters = VideoParameters {
            width: w.try_into()?,
            height: h.try_into()?,
            target_framerate: config::FPS.into(),
        };
        open(|device| {
            let caps = device.encode_capabilities();
            let cap = match format.codec {
                Codec::H264 => caps.h264.and_then(|c| c.main_profile),
                Codec::H265 => caps.h265.and_then(|c| c.main_profile),
                Codec::Av1 => None,
            }
            .ok_or("Vulkan encode profile unavailable")?;
            if !(cap.min_width..=cap.max_width).contains(&w)
                || !(cap.min_height..=cap.max_height).contains(&h)
                || !cap.rate_control.cbr_supported
            {
                return Err("Unsupported Vulkan encode size or rate control".into());
            }
            let (tx, packets) = mpsc::sync_channel(1);
            let output = move |chunk: EncodedOutputChunk<Vec<u8>>| {
                let _ = tx.try_send(chunk.data);
            };
            let engine = match format.codec {
                Codec::H264 => Engine::Avc(device.create_bytes_encoder_h264(
                    EncoderParametersH264 {
                        input_parameters,
                        output_parameters: params(ProfileH264::Main),
                        max_in_flight_submissions: Some(1),
                    },
                    output,
                )?),
                Codec::H265 => Engine::Hevc(device.create_bytes_encoder_h265(
                    EncoderParametersH265 {
                        input_parameters,
                        output_parameters: params(ProfileH265::Main),
                        max_in_flight_submissions: Some(1),
                    },
                    output,
                )?),
                Codec::Av1 => unreachable!(),
            };
            Ok(Self {
                engine,
                packets,
                size: format.size,
            })
        })
    }
    pub fn encode(&mut self, frame: &[u8], pts: u64, key: bool) -> Result<Vec<u8>> {
        let input = InputFrame {
            data: RawFrameRef {
                frame,
                width: self.size.0,
                height: self.size.1,
            },
            pts: Some(pts),
        };
        match &mut self.engine {
            Engine::Avc(enc) => enc.encode(&input, key)?,
            Engine::Hevc(enc) => enc.encode(&input, key)?,
        }
        Ok(self.packets.recv_timeout(Duration::from_secs(2))?)
    }
}

pub struct Decoder {
    decoder: BytesDecoderH264,
    pictures: mpsc::Receiver<Picture>,
}
impl Decoder {
    pub fn new(format: Format) -> Result<Self> {
        if format.codec != Codec::H264 {
            return Err("Vulkan decoder backend supports only H.264".into());
        }
        let (w, h) = format.size;
        open(|device| {
            let caps = device
                .decode_capabilities()
                .h264
                .and_then(|c| c.main_profile)
                .ok_or("Vulkan H.264 Main unavailable")?;
            if !(caps.min_width..=caps.max_width).contains(&w)
                || !(caps.min_height..=caps.max_height).contains(&h)
            {
                return Err("Unsupported Vulkan decode size".into());
            }
            let (tx, pictures) = mpsc::sync_channel(3);
            let decoder = device.create_bytes_decoder_h264(
                DecoderParameters {
                    usage_flags: DecoderUsage::Streaming,
                    max_in_flight_submissions: 0,
                    ..Default::default()
                },
                move |out| {
                    let raw = out.data;
                    let _ = tx.try_send(Picture {
                        width: raw.width,
                        height: raw.height,
                        nv12: raw.frame,
                    });
                },
            )?;
            Ok(Self { decoder, pictures })
        })
    }
    pub fn decode(&mut self, bytes: &[u8], mut output: impl FnMut(Picture)) -> Result<()> {
        self.decoder.decode(EncodedInputChunk {
            data: bytes,
            pts: None,
        })?;
        self.decoder.process_event(DecoderEvent::SignalFrameEnd)?;
        for p in self.pictures.try_iter() {
            output(p);
        }
        Ok(())
    }
}

#[test]
#[ignore = "Requires hardware Vulkan H.264 encode/decode and H.265 encode"]
fn vulkan_video_frames() {
    use super::{bitstream::Headers, independent};
    for codec in [Codec::H264, Codec::H265] {
        let format = Format {
            codec,
            size: (2560, 1440),
        };
        let mut encoder = Encoder::new(format).unwrap();
        let mut decoder = (codec == Codec::H264).then(|| Decoder::new(format).unwrap());
        let mut headers = Headers::default();
        let mut decoded = 0;
        let frame = vec![128; 2560 * 1440 * 3 / 2];
        for i in 0..10 {
            let key = i % 5 == 0;
            let mut data = encoder.encode(&frame, i * 3000, key).unwrap();
            assert!(headers.prepare(codec, &mut data).unwrap());
            if key {
                assert!(independent(codec, &data));
            }
            if let Some(decoder) = &mut decoder {
                decoder
                    .decode(&data, |p| {
                        assert_eq!((p.width, p.height), format.size);
                        assert_eq!(p.nv12.len(), frame.len());
                        assert!(p.nv12[2000].abs_diff(128) < 6);
                        decoded += 1;
                    })
                    .unwrap();
            }
        }
        eprintln!("{codec} 10 encoded, {decoded} decoded");
        if decoder.is_some() {
            assert!(decoded >= 7);
        }
    }
}
