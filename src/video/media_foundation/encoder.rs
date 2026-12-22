use super::{
    hardware, sample,
    transform::{self, Output, Runtime},
};
use crate::{config, video::Packet, Result};
use windows::{
    core::{Interface, GUID},
    Win32::{Media::MediaFoundation::*, System::Com::VARIANT},
};

pub struct EncoderFactory {
    runtime: std::rc::Rc<Runtime>,
}
impl EncoderFactory {
    pub fn new() -> Result<Self> {
        Ok(Self {
            runtime: std::rc::Rc::new(Runtime::new()?),
        })
    }
    pub fn create(
        &self,
        width: u32,
        height: u32,
        output: impl FnMut(Packet) + Send + 'static,
    ) -> Result<Encoder> {
        unsafe {
            let candidates = hardware::encoders()?;
            let mut last_error = String::new();
            for transform in candidates {
                match configure(&transform, width, height) {
                    Ok((events, codec)) => {
                        return Ok(Encoder {
                            transform,
                            codec,
                            events,
                            credits: 0,
                            drained: false,
                            output: Box::new(output),
                            _runtime: self.runtime.clone(),
                        })
                    }
                    Err(e) => last_error = e.to_string(),
                }
            }
            Err(
                format!("No usable hardware H.264 encoder in Media Foundation: {last_error}")
                    .into(),
            )
        }
    }
}

unsafe fn configure(
    transform: &IMFTransform,
    width: u32,
    height: u32,
) -> Result<(IMFMediaEventGenerator, ICodecAPI)> {
    let events = hardware::unlock(transform)?;
    let encoded = transform::media_type(MFVideoFormat_H264, Some((width, height)))?;
    encoded.SetUINT32(&MF_MT_AVG_BITRATE, config::VIDEO_BITRATE.try_into()?)?;
    transform.SetOutputType(0, &encoded, 0)?;
    let input = transform::media_type(MFVideoFormat_NV12, Some((width, height)))?;
    transform.SetInputType(0, &input, 0)?;
    let codec: ICodecAPI = transform.cast()?;
    let _ = setting(&codec, &CODECAPI_AVEncMPVGOPSize, config::FPS * 5);
    let _ = setting(&codec, &CODECAPI_AVEncMPVDefaultBPictureCount, 0);
    transform::start(transform)?;
    Ok((events, codec))
}

unsafe fn setting(codec: &ICodecAPI, key: &GUID, value: u32) -> Result<()> {
    let mut v = VARIANT::default();
    (*v.Anonymous.Anonymous).vt = 19;
    (*v.Anonymous.Anonymous).Anonymous.ulVal = value;
    codec.SetValue(key, &v)?;
    Ok(())
}

pub struct Encoder {
    transform: IMFTransform,
    codec: ICodecAPI,
    events: IMFMediaEventGenerator,
    credits: usize,
    drained: bool,
    output: Box<dyn FnMut(Packet) + Send>,
    _runtime: std::rc::Rc<Runtime>,
}
impl Encoder {
    pub fn encode(&mut self, data: &[u8], pts: u64, keyframe: bool) -> Result<bool> {
        unsafe {
            self.wait_for(|encoder| encoder.credits > 0)?;
            if keyframe {
                setting(&self.codec, &CODECAPI_AVEncVideoForceKeyFrame, 1)?;
            }
            let time = (pts as u128 * 10_000_000 / 90_000) as i64;
            self.transform
                .ProcessInput(0, &sample::create(data, Some(time))?, 0)
                .map_err(|e| format!("Hardware encoder input: {e}"))?;
            self.credits -= 1;
            self.poll()?;
        }
        Ok(true)
    }
    unsafe fn poll(&mut self) -> Result<()> {
        loop {
            let event = match self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(event) => event,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e.into()),
            };
            event
                .GetStatus()?
                .ok()
                .map_err(|e| format!("Hardware encoder event: {e}"))?;
            match event.GetType()? as i32 {
                kind if kind == METransformNeedInput.0 => self.credits += 1,
                kind if kind == METransformDrainComplete.0 => self.drained = true,
                kind if kind == METransformHaveOutput.0 => {
                    match transform::output(&self.transform)
                        .map_err(|e| format!("Hardware encoder output: {e}"))?
                    {
                        Output::Sample(sample) => {
                            let pts = sample
                                .GetSampleTime()
                                .ok()
                                .map(|t| (t as u128 * 90_000 / 10_000_000) as u64);
                            (self.output)(Packet {
                                data: sample::bytes(&sample)?,
                                pts,
                            });
                        }
                        Output::NeedInput => {
                            return Err("Hardware encoder signaled output without a sample".into())
                        }
                        Output::FormatChanged => {
                            let media = self
                                .transform
                                .GetOutputAvailableType(0, 0)
                                .map_err(|e| format!("Hardware encoder output format: {e}"))?;
                            if media.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_H264 {
                                return Err(
                                    "Hardware encoder changed to an unsupported video format"
                                        .into(),
                                );
                            }
                            self.transform.SetOutputType(0, &media, 0).map_err(|e| {
                                format!("Hardware encoder select output format: {e}")
                            })?;
                        }
                    }
                }
                _ => {}
            };
        }
    }
    unsafe fn wait_for(&mut self, ready: impl Fn(&Self) -> bool) -> Result<()> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ready(self) {
            self.poll()?;
            if std::time::Instant::now() >= deadline {
                return Err("Hardware encoder timed out".into());
            }
            if !ready(self) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        Ok(())
    }
    pub fn flush(&mut self) -> Result<()> {
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
            self.wait_for(|encoder| encoder.drained)
        }
    }
}
