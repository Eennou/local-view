use super::*;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::cell::RefCell;
use windows::Win32::Graphics::Gdi::*;
use windows::{
    core::{Interface, HSTRING},
    Foundation::TypedEventHandler,
    Win32::{
        Foundation::*,
        Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE},
        System::{
            LibraryLoader::GetModuleHandleW,
            WinRT::{Xaml::*, *},
        },
        UI::{
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            WindowsAndMessaging::*,
        },
    },
    UI::Xaml::{
        Controls::{
            ContentControl, Control, ItemsControl, MenuFlyout, MenuFlyoutItem,
            Primitives::{ButtonBase, Selector, ToggleButton},
            SplitButton, SplitButtonClickEventArgs, TextBlock,
        },
        ElementTheme, FrameworkElement,
        Hosting::*,
        Markup::XamlReader,
        RoutedEventHandler, UIElement, Visibility,
    },
};

struct Desktop {
    screen: HDC,
    dc: CreatedHDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
}
impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
            ReleaseDC(None, self.screen);
        }
    }
}
fn loopback(q: Samples) -> Result<cpal::Stream> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("No output device")?;
    let config = device.default_output_config()?;
    if config.sample_format() != cpal::SampleFormat::F32 {
        return Err("WASAPI requires float32 audio".into());
    }
    let channels = config.channels() as usize;
    let rate = config.sample_rate().0;
    let mut phase = 0;
    let stream = device.build_input_stream(
        &config.into(),
        move |data: &[f32], _| {
            let mut buf = q.lock().unwrap();
            for f in data.chunks_exact(channels) {
                phase += 48000;
                while phase >= rate {
                    buf.push_back(f[0]);
                    buf.push_back(f[1.min(channels - 1)]);
                    phase -= rate;
                }
            }
            while buf.len() > 19200 {
                buf.pop_front();
            }
        },
        |e| eprintln!("{e}"),
        None,
    )?;
    stream.play()?;
    Ok(stream)
}
fn monitors() -> Vec<(isize, String)> {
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
fn capture(q: Option<Samples>, monitor: isize) -> Result<Capture> {
    let sound = q.map(loopback).transpose()?;
    unsafe {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(HMONITOR(monitor), &mut info).as_bool() {
            return Err("Monitor disconnected. Reopen Local View.".into());
        }
        let r = info.rcMonitor;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let screen = GetDC(None);
        let mut desktop = Desktop {
            screen,
            dc: CreateCompatibleDC(screen),
            bitmap: HBITMAP(0),
            previous: HGDIOBJ(0),
        };
        let mut bits = std::ptr::null_mut();
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        desktop.bitmap = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        desktop.previous = SelectObject(desktop.dc, desktop.bitmap);
        Ok(Box::new(move |frame| {
            let _keep = (&desktop, &sound);
            let mut current = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(HMONITOR(monitor), &mut current).as_bool() || current.rcMonitor != r
            {
                return Err("Display layout changed. Restart sharing.".into());
            }
            if !BitBlt(
                desktop.dc,
                0,
                0,
                w,
                h,
                screen,
                r.left,
                r.top,
                ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
            )
            .as_bool()
            {
                return Err("Desktop capture failed".into());
            }
            let mut cursor = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut cursor).as_bool() && cursor.flags == CURSOR_SHOWING {
                let mut icon = ICONINFO::default();
                let handle = HICON(cursor.hCursor.0);
                if GetIconInfo(handle, &mut icon).as_bool() {
                    DrawIconEx(
                        desktop.dc,
                        cursor.ptScreenPos.x - r.left - icon.xHotspot as i32,
                        cursor.ptScreenPos.y - r.top - icon.yHotspot as i32,
                        handle,
                        0,
                        0,
                        0,
                        None,
                        DI_NORMAL,
                    );
                    DeleteObject(icon.hbmMask);
                    DeleteObject(icon.hbmColor);
                }
            }
            GdiFlush();
            frame.width = w as u32;
            frame.height = h as u32;
            frame.bgra.clear();
            frame.bgra.extend_from_slice(std::slice::from_raw_parts(
                bits.cast::<u8>(),
                w as usize * h as usize * 4,
            ));
            Ok(())
        }))
    }
}
pub fn play(q: Samples) -> Result<cpal::Stream> {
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
                phase += 48000;
            }
        },
        |e| eprintln!("{e}"),
        None,
    )?;
    stream.play()?;
    Ok(stream)
}
#[path = "viewer.rs"]
mod viewer;

struct View {
    hwnd: HWND,
    picture: receive::Picture,
}
impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}
struct Active {
    worker: Worker,
    view: Option<View>,
}
fn start(target: Option<(Ipv4Addr, isize)>, audio: bool, theme: ElementTheme) -> Result<Active> {
    if let Some((ip, monitor)) = target {
        return Ok(Active {
            worker: Worker::start(destination(ip)?, audio, move |q| capture(q, monitor)),
            view: None,
        });
    }
    let picture = receive::Picture::default();
    let worker = receive::listen(picture.clone(), audio)?;
    let view = create_view(picture, theme)?;
    unsafe {
        ShowWindow(view.hwnd, SW_SHOW);
    }
    Ok(Active {
        worker,
        view: Some(view),
    })
}
fn create_view(picture: receive::Picture, theme: ElementTheme) -> Result<View> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let title = "Local View • Receive\0".encode_utf16().collect::<Vec<_>>();
        let name = windows::core::PCWSTR(title.as_ptr());
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(viewer::proc),
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            hInstance: instance,
            lpszClassName: name,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            Default::default(),
            name,
            name,
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            instance,
            std::ptr::null(),
        );
        if hwnd.0 == 0 {
            return Err(windows::core::Error::from_win32().into());
        }
        let view = View { hwnd, picture };
        size_client(hwnd, WS_OVERLAPPEDWINDOW, 960, 540);
        viewer::add_button(hwnd, instance)?;
        theme_caption(hwnd, theme);
        Ok(view)
    }
}
impl Active {
    fn poll(&mut self) -> Option<String> {
        if let Some(view) = &self.view {
            unsafe {
                if !IsWindow(view.hwnd).as_bool() {
                    return Some("Stopped".into());
                }
                let mut rect = RECT::default();
                GetClientRect(view.hwnd, &mut rect);
                let update = view.picture.lock().unwrap().poll(rect.right, rect.bottom);
                match update {
                    receive::Update::Unchanged => {}
                    receive::Update::Waiting => viewer::display(view.hwnd, None),
                    receive::Update::Video(frame) => viewer::display(view.hwnd, Some(frame)),
                }
            }
        }
        self.worker.ended()
    }
}
// XAML uses device-independent pixels. The island HWND uses physical pixels.
unsafe fn size_client(hwnd: HWND, style: WINDOW_STYLE, width: i32, height: i32) {
    let dpi = GetDpiForWindow(hwnd);
    let pixels = |dip: i32| (dip * dpi as i32 + 48) / 96;
    let mut r = RECT {
        right: pixels(width),
        bottom: pixels(height),
        ..Default::default()
    };
    AdjustWindowRectExForDpi(&mut r, style, false, Default::default(), dpi);
    SetWindowPos(
        hwnd,
        None,
        0,
        0,
        r.right - r.left,
        r.bottom - r.top,
        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
}

unsafe fn theme_caption(hwnd: HWND, theme: ElementTheme) {
    let dark = BOOL::from(theme == ElementTheme::Dark);
    // Windows 10 versions before 20H1 used attribute 19.
    for attr in [DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE(19)] {
        if DwmSetWindowAttribute(
            hwnd,
            attr,
            std::ptr::addr_of!(dark).cast(),
            std::mem::size_of::<BOOL>() as u32,
        )
        .is_ok()
        {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            break;
        }
    }
}

unsafe fn fit_island(hwnd: HWND) {
    let child = HWND(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if child.0 != 0 {
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r);
        SetWindowPos(
            child,
            None,
            0,
            0,
            r.right,
            r.bottom,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_DPICHANGED {
        let r = &*(l.0 as *const RECT);
        SetWindowPos(
            hwnd,
            None,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, w, l)
}

unsafe extern "system" fn wnd(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    if msg == WM_SIZE && w.0 != SIZE_MINIMIZED as usize {
        fit_island(hwnd);
    }
    window_proc(hwnd, msg, w, l)
}
fn box_bool(value: bool) -> windows::core::Result<windows::Foundation::IReference<bool>> {
    windows::Foundation::PropertyValue::CreateBoolean(value)?.cast()
}
// Only real receivers appear in the XAML collection. Keep the addresses
// alongside it on the UI thread, independent of how captions are formatted.
thread_local! {
    static RECEIVERS: RefCell<discovery::Devices> = const { RefCell::new(Vec::new()) };
}
fn selected_ip(selector: &Selector) -> windows::core::Result<Option<Ipv4Addr>> {
    let index = selector.SelectedIndex()?;
    Ok(RECEIVERS.with_borrow(|devices| devices.get(index as usize).map(|d| d.0)))
}
fn visible(element: &impl Interface, show: bool) -> windows::core::Result<()> {
    element.cast::<UIElement>()?.SetVisibility(if show {
        Visibility::Visible
    } else {
        Visibility::Collapsed
    })
}
fn show_devices(
    selector: &Selector,
    empty: &TextBlock,
    devices: discovery::Devices,
) -> windows::core::Result<()> {
    let old = selected_ip(selector)?;
    let items = selector.cast::<ItemsControl>()?.Items()?;
    selector.SetSelectedIndex(-1)?;
    items.Clear()?;
    visible(empty, devices.is_empty())?;
    let mut index = -1;
    for (i, (addr, name)) in devices.iter().enumerate() {
        let label = HSTRING::from(format!("{name} · {addr}"));
        items.Append(windows::Foundation::PropertyValue::CreateString(label)?)?;
        if Some(*addr) == old {
            index = i as i32;
        }
    }
    selector
        .cast::<Control>()?
        .SetIsEnabled(!devices.is_empty())?;
    RECEIVERS.set(devices);
    selector.SetSelectedIndex(index)
}
pub fn run() -> Result<()> {
    unsafe {
        RoInitialize(RO_INIT_SINGLETHREADED)?;
        let _manager = WindowsXamlManager::InitializeForCurrentThread()?;
        let instance = GetModuleHandleW(None)?;
        let title = "Local View\0".encode_utf16().collect::<Vec<_>>();
        let name = windows::core::PCWSTR(title.as_ptr());
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd),
            hInstance: instance,
            lpszClassName: name,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&class);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let hwnd = CreateWindowExW(
            Default::default(),
            name,
            name,
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            instance,
            std::ptr::null(),
        );
        if hwnd.0 == 0 {
            return Err(windows::core::Error::from_win32().into());
        }
        size_client(hwnd, style, 434, 508);
        let host = DesktopWindowXamlSource::new()?;
        let native: IDesktopWindowXamlSourceNative2 = host.cast()?;
        native.AttachToWindow(hwnd)?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, native.WindowHandle()?.0);
        fit_island(hwnd);
        let root: FrameworkElement =
            XamlReader::Load(HSTRING::from(include_str!("view.xaml")))?.cast()?;
        let selector: Selector = root.FindName(HSTRING::from("Devices"))?.cast()?;
        let picker_box: UIElement = root.FindName(HSTRING::from("Picker"))?.cast()?;
        let monitor: Selector = root.FindName(HSTRING::from("Monitor"))?.cast()?;
        let displays = monitors();
        let items = monitor.cast::<ItemsControl>()?.Items()?;
        for (_, label) in &displays {
            items.Append(windows::Foundation::PropertyValue::CreateString(
                HSTRING::from(label.as_str()),
            )?)?;
        }
        if !displays.is_empty() {
            monitor.SetSelectedIndex(0)?;
        }
        let empty: TextBlock = root.FindName(HSTRING::from("Empty"))?.cast()?;
        show_devices(&selector, &empty, vec![])?;
        let audio: ToggleButton = root.FindName(HSTRING::from("Audio"))?.cast()?;
        let share: SplitButton = root.FindName(HSTRING::from("Share"))?.cast()?;
        let with_audio: MenuFlyoutItem = share
            .Flyout()?
            .cast::<MenuFlyout>()?
            .Items()?
            .GetAt(0)?
            .cast()?;
        let button: ButtonBase = root.FindName(HSTRING::from("Action"))?.cast()?;
        let status: TextBlock = root.FindName(HSTRING::from("Status"))?.cast()?;
        thread_local! {
            static STATE: RefCell<Option<Active>> = const { RefCell::new(None) };
        }
        let send: ToggleButton = root.FindName(HSTRING::from("Send"))?.cast()?;
        let receive: ToggleButton = root.FindName(HSTRING::from("Receive"))?.cast()?;
        let hint: TextBlock = root.FindName(HSTRING::from("Hint"))?.cast()?;
        let update = {
            let receive = receive.clone();
            let selector = selector.clone();
            let monitor = monitor.clone();
            let share = share.clone();
            let button = button.clone();
            let status = status.clone();
            let send = send.clone();
            let audio = audio.clone();
            move |active: bool, msg: &str| -> windows::core::Result<()> {
                let rx = receive.IsChecked()?.Value()?;
                visible(&picker_box, !rx)?;
                visible(&monitor, !rx)?;
                monitor.cast::<Control>()?.SetIsEnabled(!active)?;
                visible(&audio, rx)?;
                visible(&share, !rx && !active)?;
                visible(&button, rx || active)?;
                selector.cast::<Control>()?.SetIsEnabled(
                    !active && !rx && RECEIVERS.with_borrow(|list| !list.is_empty()),
                )?;
                share
                    .cast::<Control>()?
                    .SetIsEnabled(!rx && !active && selected_ip(&selector)?.is_some())?;
                send.cast::<Control>()?.SetIsEnabled(!active)?;
                receive.cast::<Control>()?.SetIsEnabled(!active)?;
                hint.SetText(HSTRING::from(discovery::hint(rx)))?;
                audio.cast::<Control>()?.SetIsEnabled(!active)?;
                let label = TextBlock::new()?;
                label.SetText(HSTRING::from(if active {
                    "Stop"
                } else {
                    "Start Receiving"
                }))?;
                button.cast::<ContentControl>()?.SetContent(&label)?;
                visible(&status, !msg.is_empty())?;
                status.SetText(HSTRING::from(msg))
            }
        };
        update(false, "")?;
        let changed = update.clone();
        let checked = receive.Checked(RoutedEventHandler::new(move |_, _| changed(false, "")))?;
        let changed = update.clone();
        let unchecked =
            receive.Unchecked(RoutedEventHandler::new(move |_, _| changed(false, "")))?;
        let mode = receive.clone();
        let refresh = update.clone();
        let picker = selector.clone();
        let theme_root = root.clone();
        let perform = move |include_audio: bool| -> windows::core::Result<()> {
            if STATE.with_borrow_mut(Option::take).is_some() {
                return refresh(false, "Stopped");
            }
            let rx = mode.IsChecked()?.Value()?;
            let target = if rx {
                None
            } else {
                let Some(ip) = selected_ip(&picker)? else {
                    return refresh(false, "Select a receiver");
                };
                let Some((id, _)) = displays.get(monitor.SelectedIndex()? as usize) else {
                    return refresh(false, "Select a monitor");
                };
                Some((ip, *id))
            };
            let sound = if rx {
                audio.IsChecked()?.Value()?
            } else {
                include_audio
            };
            match start(target, sound, theme_root.ActualTheme()?) {
                Ok(stream) => {
                    STATE.set(Some(stream));
                    refresh(
                        true,
                        if rx {
                            "Listening on UDP 5004"
                        } else if include_audio {
                            "Sharing the selected monitor with audio"
                        } else {
                            "Sharing the selected monitor"
                        },
                    )
                }
                Err(e) => refresh(false, &e.to_string()),
            }
        };
        let plain = perform.clone();
        let share_click = share.Click(
            TypedEventHandler::<SplitButton, SplitButtonClickEventArgs>::new(move |_, _| {
                plain(false)
            }),
        )?;
        let audible = perform.clone();
        let sound_click = with_audio.Click(RoutedEventHandler::new(move |_, _| audible(true)))?;
        let token = button.Click(RoutedEventHandler::new(move |_, _| perform(false)))?;
        host.SetContent(&root)?;
        theme_caption(hwnd, root.ActualTheme()?);
        let theme_token = root.ActualThemeChanged(TypedEventHandler::<
            FrameworkElement,
            windows::core::IInspectable,
        >::new(move |element, _| {
            if let Some(element) = element {
                let theme = element.ActualTheme()?;
                theme_caption(hwnd, theme);
                STATE.with(|state| {
                    if let Ok(active) = state.try_borrow() {
                        if let Some(view) = active.as_ref().and_then(|a| a.view.as_ref()) {
                            theme_caption(view.hwnd, theme);
                        }
                    }
                });
            }
            Ok(())
        }))?;

        if std::env::var_os("LOCAL_VIEW_CHECK_UI").is_some() {
            use windows::Win32::UI::HiDpi::*;
            assert!(AreDpiAwarenessContextsEqual(
                GetWindowDpiAwarenessContext(hwnd),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
            )
            .as_bool());
            root.RemoveActualThemeChanged(theme_token)?;
            assert!(!selector.cast::<Control>()?.IsEnabled()?);
            assert!(!share.cast::<Control>()?.IsEnabled()?);
            show_devices(
                &selector,
                &empty,
                vec![(Ipv4Addr::LOCALHOST, "Test".into())],
            )?;
            selector.SetSelectedIndex(0)?;
            update(false, "")?;
            assert!(share.cast::<Control>()?.IsEnabled()?);
            assert_eq!(selected_ip(&selector)?, Some(Ipv4Addr::LOCALHOST));
            show_devices(&selector, &empty, vec![])?;
            assert_eq!(selected_ip(&selector)?, None);
            receive.SetIsChecked(box_bool(true)?)?;
            let view = create_view(receive::Picture::default(), root.ActualTheme()?)?;
            viewer::check_fullscreen(view.hwnd);
            drop(view);
            update(true, "Test")?;
            update(false, "")?;
            receive.RemoveChecked(checked)?;
            receive.RemoveUnchecked(unchecked)?;
            share.RemoveClick(share_click)?;
            with_audio.RemoveClick(sound_click)?;
            button.RemoveClick(token)?;
            host.Close()?;
            eprintln!("XAML OK");
            return Ok(());
        }
        let mut browser = discovery::Browser::new().ok();
        let mut refresh_at = Instant::now();
        ShowWindow(hwnd, SW_SHOW);
        SetTimer(hwnd, 1, 16, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            // Viewer keys must not be consumed by the control panel's XAML island.
            if msg.hwnd != hwnd && !IsChild(hwnd, msg.hwnd).as_bool() {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                continue;
            }
            if msg.message == WM_TIMER && msg.hwnd == hwnd {
                if send.IsChecked()?.Value()? && send.cast::<Control>()?.IsEnabled()? {
                    if Instant::now() >= refresh_at {
                        refresh_at = Instant::now() + Duration::from_millis(300);
                        if let Some(devices) = browser.as_mut().and_then(discovery::Browser::poll) {
                            show_devices(&selector, &empty, devices)?;
                        }
                    }
                    let ready = selected_ip(&selector)?.is_some();
                    let control = share.cast::<Control>()?;
                    if control.IsEnabled()? != ready {
                        control.SetIsEnabled(ready)?;
                    }
                }
                let ended = STATE.with_borrow_mut(|s| s.as_mut().and_then(Active::poll));
                if let Some(reason) = ended {
                    STATE.set(None);
                    update(false, &reason)?;
                }
            }
            let mut handled = BOOL(0);
            native.PreTranslateMessage(&msg, &mut handled)?;
            if !handled.as_bool() {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        STATE.set(None);
        root.RemoveActualThemeChanged(theme_token)?;
        receive.RemoveChecked(checked)?;
        receive.RemoveUnchecked(unchecked)?;
        share.RemoveClick(share_click)?;
        with_audio.RemoveClick(sound_click)?;
        button.RemoveClick(token)?;
        host.Close()?;
        Ok(())
    }
}
