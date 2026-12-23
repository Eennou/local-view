use crate::{audio_debug, config, Result, Samples};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

pub(super) struct Source {
    pub samples: Samples,
    pub device: Option<cpal::Device>,
}

pub(super) fn devices() -> Vec<(cpal::Device, String)> {
    match cpal::default_host().output_devices() {
        Ok(devices) => devices
            .filter_map(|device| device.name().ok().map(|name| (device, name)))
            .collect(),
        Err(e) => {
            audio_debug::log(format_args!("Cannot list output devices: {e}"));
            Vec::new()
        }
    }
}

pub(super) fn loopback(source: Source) -> Result<cpal::Stream> {
    capture(source).inspect_err(|e| audio_debug::log(format_args!("capture setup failed: {e}")))
}

fn capture(source: Source) -> Result<cpal::Stream> {
    let q = source.samples;
    let device = source
        .device
        .or_else(|| cpal::default_host().default_output_device())
        .ok_or("No output device")?;
    let config = device.default_output_config()?;
    if config.sample_format() != cpal::SampleFormat::F32 {
        return Err("WASAPI requires float32 audio".into());
    }
    let channels = config.channels() as usize;
    let rate = config.sample_rate().0;
    let mut phase = 0;
    let stats = audio_debug::STATS.get();
    if stats.is_some() {
        audio_debug::log(format_args!(
            "capture device={:?} channels={channels} rate={rate}",
            device.name()
        ));
    }
    let stream = device.build_input_stream(
        &config.into(),
        move |data: &[f32], _| {
            if let Some(stats) = stats {
                stats.capture.record(data);
            }
            let mut buf = q.lock().unwrap();
            for f in data.chunks_exact(channels) {
                phase += config::AUDIO_RATE;
                while phase >= rate {
                    buf.push_back(f[0]);
                    buf.push_back(f[1.min(channels - 1)]);
                    phase -= rate;
                }
            }
            while buf.len() > config::AUDIO_QUEUE {
                buf.pop_front();
            }
        },
        |e| {
            audio_debug::log(format_args!("capture error: {e}"));
            eprintln!("{e}");
        },
        None,
    )?;
    stream.play()?;
    Ok(stream)
}
pub fn play(q: Samples) -> Result<cpal::Stream> {
    output(q).inspect_err(|e| audio_debug::log(format_args!("output setup failed: {e}")))
}

fn output(q: Samples) -> Result<cpal::Stream> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("No audio device")?;
    let config = device.default_output_config()?;
    if config.sample_format() != cpal::SampleFormat::F32 {
        return Err("WASAPI requires float32 audio".into());
    }
    let channels = config.channels() as usize;
    let rate = config.sample_rate().0;
    let mut phase = rate;
    let stats = audio_debug::STATS.get();
    if stats.is_some() {
        audio_debug::log(format_args!(
            "output device={:?} channels={channels} rate={rate}",
            device.name()
        ));
    }
    let mut pair = [0.; 2];
    let stream = device.build_output_stream(
        &config.into(),
        move |data: &mut [f32], _| {
            let mut buf = q.lock().unwrap();
            for f in data.chunks_exact_mut(channels) {
                while phase >= rate {
                    pair = [
                        buf.pop_front().unwrap_or_default(),
                        buf.pop_front().unwrap_or_default(),
                    ];
                    phase -= rate;
                }
                f.fill(0.);
                f[0] = pair[0];
                if channels > 1 {
                    f[1] = pair[1];
                }
                phase += config::AUDIO_RATE;
            }
            drop(buf);
            if let Some(stats) = stats {
                stats.output.record(data);
            }
        },
        |e| {
            audio_debug::log(format_args!("output error: {e}"));
            eprintln!("{e}");
        },
        None,
    )?;
    stream.play()?;
    Ok(stream)
}
