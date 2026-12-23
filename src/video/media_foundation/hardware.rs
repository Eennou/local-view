use crate::{video::Codec, Result};
use std::sync::atomic::{AtomicU8, Ordering};
use windows::{
    core::{Interface, GUID},
    Win32::{Media::MediaFoundation::*, System::Com::CoTaskMemFree},
};

pub fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::H265 => MFVideoFormat_HEVC,
        Codec::Av1 => MFVideoFormat_AV1,
    }
}

// Cache only a successful enumeration with zero registrations. Activation
// and configuration failures can depend on resolution or current GPU load.
static MISSING: AtomicU8 = AtomicU8::new(0);

pub fn encoder_missing(codec: Codec) -> bool {
    MISSING.load(Ordering::Relaxed) & codec as u8 != 0
}

pub fn probe_encoders() {
    let Ok(_runtime) = super::transform::Runtime::new() else {
        return;
    };
    let mut missing = 0;
    for codec in crate::config::VIDEO_CODEC_PRIORITY {
        if matches!(unsafe { enumerate(codec, true) }, Ok(list) if list.is_empty()) {
            missing |= codec as u8;
        }
    }
    MISSING.store(missing, Ordering::Relaxed);
}

unsafe fn enumerate(codec: Codec, encode: bool) -> Result<Vec<IMFActivate>> {
    let raw = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let compressed = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype(codec),
    };
    let mut list = std::ptr::null_mut();
    let mut count = 0;
    let (category, flags, input, output) = if encode {
        (
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE,
            &raw,
            &compressed as *const _,
        )
    } else {
        (
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_SYNCMFT
                | MFT_ENUM_FLAG_LOCALMFT
                | MFT_ENUM_FLAG_FIELDOFUSE
                | MFT_ENUM_FLAG_SORTANDFILTER,
            &compressed,
            std::ptr::null(),
        )
    };
    MFTEnumEx(category, flags, input, output, &mut list, &mut count)?;
    let mut activations = Vec::new();
    if count > 0 {
        for activation in std::slice::from_raw_parts_mut(list, count as usize) {
            if let Some(activation) = activation.take() {
                activations.push(activation);
            }
        }
    }
    CoTaskMemFree(list.cast());
    Ok(activations)
}

// Synchronous decoder MFTs use DXVA through the D3D manager. Hardware
// encoder MFTs use the asynchronous event interface.
pub unsafe fn transforms(codec: Codec, encode: bool) -> Result<Vec<IMFTransform>> {
    let mut transforms = Vec::new();
    let mut last = None;
    for activation in enumerate(codec, encode)? {
        match activation.ActivateObject::<IMFTransform>() {
            Ok(t) => transforms.push(t),
            Err(e) => last = Some(e),
        }
    }
    if transforms.is_empty() {
        if let Some(error) = last {
            return Err(format!("Cannot activate {codec} MFT: {error}").into());
        }
        let role = if encode {
            "hardware encoder"
        } else {
            "decoder"
        };
        return Err(format!("No {codec} {role} MFT registered").into());
    }
    Ok(transforms)
}

pub unsafe fn unlock(transform: &IMFTransform) -> Result<IMFMediaEventGenerator> {
    transform
        .GetAttributes()?
        .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
    Ok(transform.cast()?)
}
