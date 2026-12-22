use crate::Result;
use windows::Win32::Media::MediaFoundation::*;

pub unsafe fn create(data: &[u8], time: Option<i64>) -> Result<IMFSample> {
    let sample = MFCreateSample()?;
    let buffer = MFCreateMemoryBuffer(data.len().try_into()?)?;
    let mut ptr = std::ptr::null_mut();
    buffer.Lock(&mut ptr, std::ptr::null_mut(), std::ptr::null_mut())?;
    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    buffer.Unlock()?;
    buffer.SetCurrentLength(data.len().try_into()?)?;
    sample.AddBuffer(&buffer)?;
    if let Some(time) = time {
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(10_000_000 / crate::config::FPS as i64)?;
    }
    Ok(sample)
}

pub unsafe fn bytes(sample: &IMFSample) -> Result<Vec<u8>> {
    let buffer = sample.ConvertToContiguousBuffer()?;
    let mut ptr = std::ptr::null_mut();
    let mut length = 0;
    buffer.Lock(&mut ptr, std::ptr::null_mut(), &mut length)?;
    let bytes = std::slice::from_raw_parts(ptr, length as usize).to_vec();
    buffer.Unlock()?;
    Ok(bytes)
}
