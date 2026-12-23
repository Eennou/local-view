use super::*;
#[path = "windows/audio.rs"]
mod audio;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[path = "virtual_display.rs"]
mod virtual_display;
use audio::loopback;
pub use audio::play;
#[path = "windows/monitors.rs"]
mod monitor_list;
use monitor_list::monitors;
use std::cell::RefCell;
use windows::Win32::Graphics::Gdi::*;
use windows::{
    core::{Interface, HSTRING},
    Foundation::{EventHandler, TypedEventHandler},
    Win32::{
        Foundation::*,
        Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE},
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::GetCurrentThreadId,
            WinRT::{Xaml::*, *},
        },
        UI::{
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            WindowsAndMessaging::*,
        },
    },
    UI::Xaml::{
        Controls::{
            Button, Control, ItemsControl,
            Primitives::{ButtonBase, FlyoutBase, Selector, ToggleButton},
            SplitButton, SplitButtonClickEventArgs, TextBlock, TextBox,
        },
        ElementTheme, FocusState, FrameworkElement,
        Input::KeyEventHandler,
        Hosting::*,
        Markup::XamlReader,
        RoutedEventHandler, UIElement, Visibility,
    },
};

// XAML briefly shows its unowned CoreWindow while starting. Mark only that
// internal window as a tool window before it can appear on the taskbar.
unsafe extern "system" fn xaml_window_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HCBT_CREATEWND as i32 {
        let hwnd = HWND(w.0 as isize);
        let mut class = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut class) as usize;
        let create = &*(l.0 as *const CBT_CREATEWNDW);
        let name = (*create.lpcs).lpszName;
        if class[..len].iter().copied().eq("Windows.UI.Core.CoreWindow".encode_utf16())
            && !name.is_null()
            && (name.0 as usize) > 0xffff
            && "DesktopWindowXamlSource\0"
                .encode_utf16()
                .enumerate()
                .all(|(i, ch)| *name.0.add(i) == ch)
        {
            let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            SetWindowLongW(
                hwnd,
                GWL_EXSTYLE,
                ((style | WS_EX_TOOLWINDOW.0) & !WS_EX_APPWINDOW.0) as i32,
            );
        }
    }
    CallNextHookEx(HHOOK::default(), code, w, l)
}

struct XamlWindowHook(HHOOK);

impl Drop for XamlWindowHook {
    fn drop(&mut self) {
        unsafe {
            UnhookWindowsHookEx(self.0);
        }
    }
}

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
fn capture(q: Option<audio::Source>, monitor: isize) -> Result<Capture> {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    if monitor == 0 {
        return virtual_display::capture(q);
    }
    desktop(q, monitor, None)
}

#[test]
#[ignore = "Requires an interactive Windows desktop with two monitors"]
fn capture_left_monitor() {
    let displays = monitors();
    assert!(displays.len() >= 2);
    let bounds = |id| unsafe {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        assert!(GetMonitorInfoW(HMONITOR(id), &mut info).as_bool());
        info.rcMonitor
    };
    let (id, _) = displays.iter().min_by_key(|(id, _)| bounds(*id).left).unwrap();
    let rect = bounds(*id);
    let mut grab = desktop(None, *id, None).unwrap();
    let mut frame = Frame::default();
    for _ in 0..10 {
        grab(&mut frame, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(frame.width, (rect.right - rect.left) as u32);
        assert_eq!(frame.height, (rect.bottom - rect.top) as u32);
        assert_eq!(frame.bgra.len(), frame.width as usize * frame.height as usize * 4);
    }
}

fn desktop(q: Option<audio::Source>, monitor: isize, expected: Option<RECT>) -> Result<Capture> {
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
        if expected.is_some_and(|rect| rect != r) {
            return Err("Virtual display changed during setup".into());
        }
        let w = r
            .right
            .checked_sub(r.left)
            .filter(|&n| n > 0)
            .ok_or("Invalid width")?;
        let h = r
            .bottom
            .checked_sub(r.top)
            .filter(|&n| n > 0)
            .ok_or("Invalid height")?;
        let bytes = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .filter(|&n| n <= isize::MAX as usize)
            .ok_or("Display buffer too large")?;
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
        Ok(Box::new(move |frame, _, _| {
            let _keep = (&desktop, &sound);
            let mut current = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(HMONITOR(monitor), &mut current).as_bool() || current.rcMonitor != r
            {
                return Err("Display layout changed. Restart sharing.".into());
            }
            // CAPTUREBLT can flicker the system pointer across the entire desktop.
            // The stream's cursor is composited separately below.
            if !BitBlt(
                desktop.dc,
                0,
                0,
                w,
                h,
                screen,
                r.left,
                r.top,
                SRCCOPY,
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
            frame
                .bgra
                .extend_from_slice(std::slice::from_raw_parts(bits.cast::<u8>(), bytes));
            Ok(())
        }))
    }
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
const SHOW_RECEIVER: u32 = WM_APP + 1;
fn start(
    target: Option<(Target, isize)>,
    audio: bool,
    device: Option<cpal::Device>,
    theme: ElementTheme,
) -> Result<Active> {
    if let Some((receiver, monitor)) = target {
        return Ok(Active {
            worker: Worker::start(destination(receiver)?, audio, move |q| {
                capture(q.map(|samples| audio::Source { samples, device }), monitor)
            }),
            view: None,
        });
    }
    let picture = receive::Picture::default();
    let (worker, code) = receive::listen(picture.clone())?;
    viewer::CODE.set(code);
    let view = create_view(picture, theme)?;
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
            hIcon: LoadIconW(instance, windows::core::PCWSTR(1usize as _))?,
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

// Only real receivers appear in the XAML collection. Keep the addresses
// alongside it on the UI thread, independent of how captions are formatted.
thread_local! {
    static RECEIVERS: RefCell<discovery::Devices> = const { RefCell::new(Vec::new()) };
}
fn selected_target(selector: &Selector) -> windows::core::Result<Option<Target>> {
    let index = selector.SelectedIndex()?;
    Ok(RECEIVERS.with_borrow(|devices| devices.get(index as usize).and_then(|d| d.target)))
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
    let old = selected_target(selector)?;
    let items = selector.cast::<ItemsControl>()?.Items()?;
    selector.SetSelectedIndex(-1)?;
    items.Clear()?;
    visible(empty, devices.is_empty())?;
    let mut index = -1;
    for (i, device) in devices.iter().enumerate() {
        let label = HSTRING::from(device.caption.as_str());
        items.Append(windows::Foundation::PropertyValue::CreateString(label)?)?;
        if old.is_some() && device.target == old {
            index = i as i32;
        }
    }
    selector
        .cast::<Control>()?
        .SetIsEnabled(!devices.is_empty())?;
    RECEIVERS.set(devices);
    selector.SetSelectedIndex(index)
}
thread_local! {
    static MANUAL_IP: std::cell::Cell<Option<Ipv4Addr>> = const { std::cell::Cell::new(None) };
}

fn apply_ip(input: &TextBox, error: &TextBlock, popup: &FlyoutBase) -> windows::core::Result<()> {
    match discovery::manual_ip(&input.Text()?.to_string()) {
        Ok(ip) => {
            MANUAL_IP.set(ip);
            popup.Hide()
        }
        Err(msg) => {
            error.SetText(HSTRING::from(msg))?;
            visible(error, true)
        }
    }
}

pub fn run() -> Result<()> {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--driver-license")) {
        virtual_display::license();
        return Ok(());
    }
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--virtual-display")) {
        return virtual_display::host();
    }
    video::warm_up();
    unsafe {
        RoInitialize(RO_INIT_SINGLETHREADED)?;
        let hook = XamlWindowHook(SetWindowsHookExW(
            WH_CBT,
            Some(xaml_window_hook),
            None,
            GetCurrentThreadId(),
        )?);
        let _manager = WindowsXamlManager::InitializeForCurrentThread()?;
        drop(hook);
        let instance = GetModuleHandleW(None)?;
        let title = "Local View\0".encode_utf16().collect::<Vec<_>>();
        let name = windows::core::PCWSTR(title.as_ptr());
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd),
            hInstance: instance,
            lpszClassName: name,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(instance, windows::core::PCWSTR(1usize as _))?,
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
        let mut displays = monitors();
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        displays.push((0, "Virtual Display".into()));
        let items = monitor.cast::<ItemsControl>()?.Items()?;
        for (_, label) in &displays {
            items.Append(windows::Foundation::PropertyValue::CreateString(
                HSTRING::from(label.as_str()),
            )?)?;
        }
        if !displays.is_empty() {
            monitor.SetSelectedIndex(0)?;
        }
        let share: SplitButton = root.FindName(HSTRING::from("Share"))?.cast()?;
        let flyout = share.Flyout()?;
        let source: Selector = root.FindName(HSTRING::from("AudioSource"))?.cast()?;
        let with_audio: ButtonBase = root.FindName(HSTRING::from("WithAudio"))?.cast()?;
        let outputs = audio::devices();
        let items = source.cast::<ItemsControl>()?.Items()?;
        for label in std::iter::once("System default").chain(outputs.iter().map(|(_, s)| s.as_str())) {
            items.Append(windows::Foundation::PropertyValue::CreateString(
                HSTRING::from(label),
            )?)?;
        }
        source.SetSelectedIndex(0)?;
        let empty: TextBlock = root.FindName(HSTRING::from("Empty"))?.cast()?;
        show_devices(&selector, &empty, vec![])?;
        let button: ButtonBase = root.FindName(HSTRING::from("Action"))?.cast()?;
        let stop_button: ButtonBase = root.FindName(HSTRING::from("Stop"))?.cast()?;
        let status: TextBlock = root.FindName(HSTRING::from("Status"))?.cast()?;
        thread_local! {
            static STATE: RefCell<Option<Active>> = const { RefCell::new(None) };
        }
        let send: ToggleButton = root.FindName(HSTRING::from("Send"))?.cast()?;
        let receive: ToggleButton = root.FindName(HSTRING::from("Receive"))?.cast()?;
        let hint: TextBlock = root.FindName(HSTRING::from("Hint"))?.cast()?;
        let add_ip: Button = root.FindName(HSTRING::from("AddByIP"))?.cast()?;
        let popup = add_ip.Flyout()?;
        let manual: TextBox = root.FindName(HSTRING::from("ManualIP"))?.cast()?;
        let error: TextBlock = root.FindName(HSTRING::from("IPError"))?.cast()?;
        let apply: ButtonBase = root.FindName(HSTRING::from("ApplyIP"))?.cast()?;
        let cancel: ButtonBase = root.FindName(HSTRING::from("CancelIP"))?.cast()?;
        let opened = {
            let input = manual.clone();
            let error = error.clone();
            popup.Opened(EventHandler::new(move |_, _| {
                visible(&error, false)?;
                let text = MANUAL_IP.get().map(|ip| ip.to_string()).unwrap_or_default();
                input.SetText(HSTRING::from(text))?;
                input.cast::<Control>()?.Focus(FocusState::Programmatic)?;
                input.SelectAll()
            }))?
        };
        let submit = {
            let popup = popup.clone();
            let input = manual.clone();
            let error = error.clone();
            apply.Click(RoutedEventHandler::new(move |_, _| apply_ip(&input, &error, &popup)))?
        };
        let dismiss = {
            let popup = popup.clone();
            cancel.Click(RoutedEventHandler::new(move |_, _| popup.Hide()))?
        };
        let input_element = manual.cast::<UIElement>()?;
        let key = {
            let popup = popup.clone();
            input_element.KeyDown(KeyEventHandler::new(move |_, args| {
                use windows::System::VirtualKey;
                if let Some(args) = args {
                    match args.Key()? {
                        VirtualKey::Enter => apply_ip(&manual, &error, &popup)?,
                        VirtualKey::Escape => popup.Hide()?,
                        _ => return Ok(()),
                    }
                    args.SetHandled(true)?;
                }
                Ok(())
            }))?
        };
        let update = {
            let receive = receive.clone();
            let selector = selector.clone();
            let monitor = monitor.clone();
            let share = share.clone();
            let button = button.clone();
            let stop_button = stop_button.clone();
            let status = status.clone();
            let send = send.clone();
            move |active: bool, msg: &str| -> windows::core::Result<()> {
                let rx = receive.IsChecked()?.Value()?;
                visible(&picker_box, !rx)?;
                add_ip.cast::<Control>()?.SetIsEnabled(!active)?;
                visible(&monitor, !rx)?;
                monitor.cast::<Control>()?.SetIsEnabled(!active)?;
                visible(&share, !rx && !active)?;
                visible(&button, rx && !active)?;
                visible(&stop_button, active)?;
                selector.cast::<Control>()?.SetIsEnabled(
                    !active && !rx && RECEIVERS.with_borrow(|list| !list.is_empty()),
                )?;
                share
                    .cast::<Control>()?
                    .SetIsEnabled(!rx && !active && selected_target(&selector)?.is_some())?;
                send.cast::<Control>()?.SetIsEnabled(!active)?;
                receive.cast::<Control>()?.SetIsEnabled(!active)?;
                hint.SetText(HSTRING::from(discovery::hint(rx)))?;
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
                video::warm_up();
                return refresh(false, "Stopped");
            }
            let rx = mode.IsChecked()?.Value()?;
            let target = if rx {
                None
            } else {
                let Some(receiver) = selected_target(&picker)? else {
                    return refresh(false, "Select a receiver");
                };
                let Some((id, _)) = displays.get(monitor.SelectedIndex()? as usize) else {
                    return refresh(false, "Select a monitor");
                };
                #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
                if *id == 0 && !virtual_display::confirm() {
                    return Ok(());
                }
                Some((receiver, *id))
            };
            let device = if include_audio && !rx {
                match source.SelectedIndex()? {
                    0 => None,
                    index => {
                        let Some((device, _)) = outputs.get((index - 1) as usize) else {
                            return refresh(false, "Select an audio output to capture");
                        };
                        Some(device.clone())
                    }
                }
            } else {
                None
            };
            match start(target, include_audio, device, theme_root.ActualTheme()?) {
                Ok(stream) => {
                    STATE.set(Some(stream));
                    refresh(
                        true,
                        if rx {
                            LISTENING.as_str()
                        } else {
                            "Connecting…"
                        },
                    )?;
                    if rx {
                        PostMessageW(hwnd, SHOW_RECEIVER, WPARAM(0), LPARAM(0)).ok()?;
                    }
                    Ok(())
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
        let sound_click = with_audio.Click(RoutedEventHandler::new(move |_, _| {
            flyout.Hide()?;
            audible(true)
        }))?;
        let start = perform.clone();
        let token = button.Click(RoutedEventHandler::new(move |_, _| start(false)))?;
        let stop_token = stop_button.Click(RoutedEventHandler::new(move |_, _| perform(false)))?;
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

        let mut browser = discovery::Browser::new().ok();
        let mut refresh_at = Instant::now();
        ShowWindow(hwnd, SW_SHOW);
        SetTimer(hwnd, 1, 16, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.hwnd == hwnd && msg.message == SHOW_RECEIVER {
                STATE.with_borrow(|state| {
                    if let Some(view) = state.as_ref().and_then(|active| active.view.as_ref()) {
                        ShowWindow(view.hwnd, SW_SHOW);
                    }
                });
                continue;
            }
            // Viewer keys must not be consumed by the control panel's XAML island.
            if msg.hwnd != hwnd && !IsChild(hwnd, msg.hwnd).as_bool() {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                continue;
            }
            if msg.message == WM_TIMER && msg.hwnd == hwnd {
                if send.IsChecked()?.Value()? && send.cast::<Control>()?.IsEnabled()? {
                    if Instant::now() >= refresh_at {
                        refresh_at = Instant::now() + config::UI_REFRESH;
                        if let Some(browser) = &mut browser {
                            if let Some(devices) = browser.poll(MANUAL_IP.get()) {
                                show_devices(&selector, &empty, devices)?;
                            }
                        }
                    }
                    let ready = selected_target(&selector)?.is_some();
                    let control = share.cast::<Control>()?;
                    if control.IsEnabled()? != ready {
                        control.SetIsEnabled(ready)?;
                    }
                }
                if let Some(msg) =
                    STATE.with_borrow(|state| state.as_ref().and_then(|s| s.worker.status()))
                {
                    update(true, msg)?;
                }
                let ended = STATE.with_borrow_mut(|s| s.as_mut().and_then(Active::poll));
                if let Some(reason) = ended {
                    STATE.set(None);
                    video::warm_up();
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
        popup.RemoveOpened(opened)?;
        input_element.RemoveKeyDown(key)?;
        apply.RemoveClick(submit)?;
        cancel.RemoveClick(dismiss)?;
        with_audio.RemoveClick(sound_click)?;
        button.RemoveClick(token)?;
        stop_button.RemoveClick(stop_token)?;
        host.Close()?;
        Ok(())
    }
}
