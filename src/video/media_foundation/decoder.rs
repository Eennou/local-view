use super::{
    gpu::Gpu,
    hardware, sample,
    transform::{self, Output, Runtime},
};
use crate::{
    video::{Format, Picture},
    Result,
};
use windows::Win32::Media::MediaFoundation::*;

pub struct Decoder {
    transform: IMFTransform,
    gpu: Gpu,
    output: Box<dyn FnMut(Picture) + Send>,
    time: i64,
    _runtime: Runtime,
}
impl Decoder {
    pub fn new(format: Format, output: impl FnMut(Picture) + Send + 'static) -> Result<Self> {
        unsafe {
            let runtime = Runtime::new()?;
            let mut last = String::new();
            for transform in hardware::transforms(format.codec, false)? {
                match Self::configure(&transform, format) {
                    Ok(gpu) => {
                        return Ok(Self {
                            transform,
                            gpu,
                            output: Box::new(output),
                            time: 0,
                            _runtime: runtime,
                        })
                    }
                    Err(e) => last = e.to_string(),
                }
            }
            Err(format!("No usable {} decoder with DXVA: {last}", format.codec).into())
        }
    }

    unsafe fn configure(transform: &IMFTransform, format: Format) -> Result<Gpu> {
        let gpu = Gpu::new(transform, format)?;
        if let Ok(attributes) = transform.GetAttributes() {
            let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
        }
        let input = transform::media_type(hardware::subtype(format.codec), Some(format.size))?;
        transform.SetInputType(0, &input, 0)?;
        let output = transform::media_type(MFVideoFormat_NV12, Some(format.size))?;
        transform.SetOutputType(0, &output, 0)?;
        transform::start(transform)?;
        Ok(gpu)
    }
    pub fn decode(&mut self, data: &[u8]) -> Result<()> {
        unsafe {
            let sample = sample::create(data, Some(self.time))?;
            self.time += 10_000_000 / crate::config::FPS as i64;
            self.transform.ProcessInput(0, &sample, 0)?;
            loop {
                match transform::output(&self.transform)? {
                    Output::NeedInput => break,
                    Output::FormatChanged => self.select_output()?,
                    Output::Sample(sample) => self.deliver(&sample)?,
                }
            }
        }
        Ok(())
    }
    unsafe fn select_output(&self) -> Result<()> {
        for i in 0.. {
            let media = self.transform.GetOutputAvailableType(0, i)?;
            if media.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                self.transform.SetOutputType(0, &media, 0)?;
                return Ok(());
            }
        }
        unreachable!()
    }
    unsafe fn deliver(&mut self, sample: &IMFSample) -> Result<()> {
        let media = self.transform.GetOutputCurrentType(0)?;
        let size = media.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (coded_width, coded_height) = ((size >> 32) as u32, size as u32);
        if coded_width == 0 || coded_height == 0 || coded_width > 8192 || coded_height > 4320 {
            return Err("Invalid video dimensions".into());
        }
        let mut area = [0u8; 16];
        let aperture = media
            .GetBlob(
                &MF_MT_MINIMUM_DISPLAY_APERTURE,
                &mut area,
                std::ptr::null_mut(),
            )
            .is_ok()
            || media
                .GetBlob(&MF_MT_GEOMETRIC_APERTURE, &mut area, std::ptr::null_mut())
                .is_ok();
        let (x, y, width, height) = if aperture {
            (
                i16::from_le_bytes([area[2], area[3]]) as u32,
                i16::from_le_bytes([area[6], area[7]]) as u32,
                u32::from_le_bytes(area[8..12].try_into()?),
                u32::from_le_bytes(area[12..16].try_into()?),
            )
        } else {
            (0, 0, coded_width, coded_height)
        };
        if width == 0
            || height == 0
            || x % 2 != 0
            || y % 2 != 0
            || width % 2 != 0
            || height % 2 != 0
            || x.checked_add(width).is_none_or(|v| v > coded_width)
            || y.checked_add(height).is_none_or(|v| v > coded_height)
        {
            return Err("Invalid video aperture".into());
        }
        let (data, stride, surface_height) = self.gpu.read(sample)?;
        let (w, h) = (width as usize, height as usize);
        if stride < coded_width as usize
            || surface_height < coded_height as usize
            || data.len() < stride * surface_height * 3 / 2
        {
            return Err("Incomplete NV12 frame".into());
        }
        let mut nv12 = Vec::with_capacity(w * h * 3 / 2);
        let (x, y) = (x as usize, y as usize);
        for row in y..y + h {
            nv12.extend_from_slice(&data[row * stride + x..row * stride + x + w]);
        }
        let uv = stride * surface_height;
        for row in y / 2..(y + h) / 2 {
            nv12.extend_from_slice(&data[uv + row * stride + x..uv + row * stride + x + w]);
        }
        (self.output)(Picture {
            width,
            height,
            nv12,
        });
        Ok(())
    }
}
