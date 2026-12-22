use windows::Win32::{Foundation::*, Graphics::Gdi::*};

pub(super) fn monitors() -> Vec<(isize, String)> {
    unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let list = &mut *(data.0 as *mut Vec<(isize, String)>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(m, &mut info.monitorInfo).as_bool() {
            let device = String::from_utf16_lossy(&info.szDevice);
            let number = device
                .trim_end_matches('\0')
                .trim_start_matches(r"\\.\DISPLAY");
            let r = info.monitorInfo.rcMonitor;
            let primary = info.monitorInfo.dwFlags & 1 != 0;
            let suffix = if primary { " (Primary)" } else { "" };
            let label = format!(
                "Monitor {number} · {} × {}{suffix}",
                r.right - r.left,
                r.bottom - r.top
            );
            list.insert(if primary { 0 } else { list.len() }, (m.0, label));
        }
        BOOL(1)
    }
    let mut list = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            None,
            std::ptr::null(),
            Some(collect),
            LPARAM(std::ptr::addr_of_mut!(list) as isize),
        );
    }
    list
}
