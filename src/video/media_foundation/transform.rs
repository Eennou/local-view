use crate::Result;
use windows::{
    core::GUID,
    Win32::{Media::MediaFoundation::*, System::Com::*},
};

pub struct Runtime;
impl Runtime {
    pub fn new() -> Result<Self> {
        unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED)?;
            if let Err(e) = MFStartup(0x20070, MFSTARTUP_FULL) {
                CoUninitialize();
                return Err(e.into());
            }
        }
        Ok(Self)
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

pub unsafe fn create(clsid: GUID) -> Result<IMFTransform> {
    Ok(CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER)?)
}

pub unsafe fn media_type(subtype: GUID, size: Option<(u32, u32)>) -> Result<IMFMediaType> {
    let media = MFCreateMediaType()?;
    media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    media.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
    if let Some((width, height)) = size {
        media.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)?;
        media.SetUINT64(&MF_MT_FRAME_RATE, ((crate::config::FPS as u64) << 32) | 1)?;
        media.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        media.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    }
    Ok(media)
}

pub unsafe fn start(transform: &IMFTransform) -> Result<()> {
    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
    Ok(())
}

pub enum Output {
    Sample(IMFSample),
    NeedInput,
    FormatChanged,
}

pub unsafe fn output(transform: &IMFTransform) -> Result<Output> {
    let info = transform.GetOutputStreamInfo(0)?;
    let sample = if info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0 {
        None
    } else {
        let sample = MFCreateSample()?;
        let buffer = MFCreateMemoryBuffer(info.cbSize.max(1))?;
        sample.AddBuffer(&buffer)?;
        Some(sample)
    };
    let mut output = MFT_OUTPUT_DATA_BUFFER {
        pSample: sample,
        ..Default::default()
    };
    match transform.ProcessOutput(0, std::slice::from_mut(&mut output), &mut 0) {
        Ok(()) => Ok(output.pSample.map_or(Output::NeedInput, Output::Sample)),
        Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Output::NeedInput),
        Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Output::FormatChanged),
        Err(e) => Err(e.into()),
    }
}
