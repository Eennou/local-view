//! Vulkan device extension inventory. Extension presence alone does not
//! establish that a particular profile, resolution or queue is supported.
use ash::{vk, Entry};
use std::{ffi::CStr, sync::Once};

pub(crate) fn report_once() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if let Err(error) = report() {
            eprintln!("Vulkan video inventory unavailable: {error}");
        }
    });
}

fn report() -> Result<(), Box<dyn std::error::Error>> {
    let entry = unsafe { Entry::load()? };
    let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
    let instance = unsafe {
        entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None)?
    };
    let result = (|| {
        for device in unsafe { instance.enumerate_physical_devices()? } {
            let properties = unsafe { instance.get_physical_device_properties(device) };
            let name = unsafe { CStr::from_ptr(properties.device_name.as_ptr()) }.to_string_lossy();
            let extensions = unsafe { instance.enumerate_device_extension_properties(device)? };
            let supported = |extension: &str| {
                extensions.iter().any(|e| {
                    unsafe { CStr::from_ptr(e.extension_name.as_ptr()) }.to_bytes()
                        == extension.as_bytes()
                })
            };
            let features = [
                ("H264 decode", "VK_KHR_video_decode_h264"),
                ("H265 decode", "VK_KHR_video_decode_h265"),
                ("AV1 decode", "VK_KHR_video_decode_av1"),
                ("H264 encode", "VK_KHR_video_encode_h264"),
                ("H265 encode", "VK_KHR_video_encode_h265"),
                ("AV1 encode", "VK_KHR_video_encode_av1"),
            ];
            let available = features
                .iter()
                .filter_map(|(label, extension)| supported(extension).then_some(*label))
                .collect::<Vec<_>>();
            eprintln!("Vulkan device {name}: extensions [{}]", available.join(", "));
            if supported("VK_KHR_video_queue") {
                let count = unsafe {
                    instance.get_physical_device_queue_family_properties2_len(device)
                };
                let mut video = vec![vk::QueueFamilyVideoPropertiesKHR::default(); count];
                let mut queues: Vec<_> = video
                    .iter_mut()
                    .map(|v| vk::QueueFamilyProperties2::default().push_next(v))
                    .collect();
                unsafe { instance.get_physical_device_queue_family_properties2(device, &mut queues) };
                for (index, properties) in video.iter().enumerate() {
                    if !properties.video_codec_operations.is_empty() {
                        eprintln!("Vulkan device {name}: queue {index} codec operations {:?}", properties.video_codec_operations);
                    }
                }
            }
        }
        Ok::<(), vk::Result>(())
    })();
    unsafe { instance.destroy_instance(None) };
    result?;
    Ok(())
}
