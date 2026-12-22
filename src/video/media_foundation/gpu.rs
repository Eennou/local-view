use crate::Result;
use windows::{
    core::Interface,
    Win32::{
        Graphics::{Direct3D::*, Direct3D11::*, Dxgi::Common::DXGI_FORMAT_NV12},
        Media::MediaFoundation::*,
    },
};

pub struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    _manager: IMFDXGIDeviceManager,
    staging: Option<(u32, u32, ID3D11Texture2D)>,
}
impl Gpu {
    pub unsafe fn new(transform: &IMFTransform) -> Result<Self> {
        if transform.GetAttributes()?.GetUINT32(&MF_SA_D3D11_AWARE)? == 0 {
            return Err("The H.264 decoder does not support Direct3D acceleration".into());
        }
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            None,
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            &[],
            D3D11_SDK_VERSION,
            &mut device,
            std::ptr::null_mut(),
            &mut context,
        )?;
        let device = device.ok_or("Cannot create a Direct3D device")?;
        let context = context.ok_or("Cannot create a Direct3D context")?;
        let multithread: ID3D11Multithread = context.cast()?;
        multithread.SetMultithreadProtected(true);
        let mut token = 0;
        let mut manager = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.ok_or("Cannot create a Direct3D device manager")?;
        manager.ResetDevice(&device, token)?;
        transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
        Ok(Self {
            device,
            context,
            _manager: manager,
            staging: None,
        })
    }
    pub unsafe fn read(&mut self, sample: &IMFSample) -> Result<(Vec<u8>, usize, usize)> {
        let buffer: IMFDXGIBuffer = sample
            .GetBufferByIndex(0)?
            .cast()
            .map_err(|_| "H.264 decoder did not produce an accelerated GPU surface")?;
        let mut texture: Option<ID3D11Texture2D> = None;
        buffer.GetResource(&ID3D11Texture2D::IID, &mut texture as *mut _ as _)?;
        let texture = texture.ok_or("Missing decoded GPU surface")?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        if desc.Format != DXGI_FORMAT_NV12 || desc.Width > 8192 || desc.Height > 4320 {
            return Err("Unsupported decoded GPU surface".into());
        }
        desc.MipLevels = 1;
        desc.ArraySize = 1;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = D3D11_BIND_FLAG(0);
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        desc.MiscFlags = D3D11_RESOURCE_MISC_FLAG(0);
        if self
            .staging
            .as_ref()
            .is_none_or(|(w, h, _)| *w != desc.Width || *h != desc.Height)
        {
            self.staging = Some((
                desc.Width,
                desc.Height,
                self.device.CreateTexture2D(&desc, std::ptr::null())?,
            ));
        }
        let staging = &self.staging.as_ref().unwrap().2;
        self.context.CopySubresourceRegion(
            staging,
            0,
            0,
            0,
            0,
            &texture,
            buffer.GetSubresourceIndex()?,
            std::ptr::null(),
        );
        let mapped = self.context.Map(staging, 0, D3D11_MAP_READ, 0)?;
        let stride = mapped.RowPitch as usize;
        let height = desc.Height as usize;
        let bytes =
            std::slice::from_raw_parts(mapped.pData.cast::<u8>(), stride * height * 3 / 2).to_vec();
        self.context.Unmap(staging, 0);
        Ok((bytes, stride, height))
    }
}
