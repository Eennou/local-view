use crate::Result;
use windows::{
    core::Interface,
    Win32::{Media::MediaFoundation::*, System::Com::CoTaskMemFree},
};

pub unsafe fn encoders() -> Result<Vec<IMFTransform>> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut list = std::ptr::null_mut();
    let mut count = 0;
    MFTEnumEx(
        MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG_HARDWARE,
        &input,
        &output,
        &mut list,
        &mut count,
    )?;
    let mut transforms = Vec::new();
    if count > 0 {
        for activation in std::slice::from_raw_parts_mut(list, count as usize) {
            if let Some(activation) = activation.take() {
                if let Ok(transform) = activation.ActivateObject::<IMFTransform>() {
                    transforms.push(transform);
                }
            }
        }
    }
    CoTaskMemFree(list.cast());
    Ok(transforms)
}

pub unsafe fn unlock(transform: &IMFTransform) -> Result<IMFMediaEventGenerator> {
    transform
        .GetAttributes()?
        .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
    Ok(transform.cast()?)
}
