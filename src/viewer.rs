//! The single Windows playback window owns a child button above the video.
use super::*;
use std::cell::Cell;
use windows::{
    core::PCWSTR,
    Win32::UI::{
        Controls::DRAWITEMSTRUCT,
        Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE, VK_F11},
    },
};

const BUTTON: i32 = 101;
const HIDE: usize = 1;
thread_local! {
    static WINDOWED: Cell<Option<WINDOWPLACEMENT>> = const { Cell::new(None) };
    static LAST: RefCell<Option<Frame>> = const { RefCell::new(None) };
}

pub unsafe fn display(hwnd: HWND, frame: Option<Frame>) {
    LAST.set(frame);
    InvalidateRect(hwnd, std::ptr::null(), false);
}

pub unsafe fn add_button(hwnd: HWND, instance: HINSTANCE) -> Result<()> {
    let class: Vec<_> = "BUTTON\0".encode_utf16().collect();
    let label: Vec<_> = "Fullscreen (F11)\0".encode_utf16().collect();
    let button = CreateWindowExW(
        Default::default(),
        PCWSTR(class.as_ptr()),
        PCWSTR(label.as_ptr()),
        WS_CHILD | WINDOW_STYLE(BS_OWNERDRAW as u32),
        0,
        0,
        0,
        0,
        hwnd,
        HMENU(BUTTON as isize),
        instance,
        std::ptr::null(),
    );
    if button.0 == 0 {
        return Err(windows::core::Error::from_win32().into());
    }
    position(hwnd);
    reveal(hwnd);
    Ok(())
}

unsafe fn position(hwnd: HWND) {
    let button = GetDlgItem(hwnd, BUTTON);
    if button.0 == 0 {
        return;
    }
    let mut r = RECT::default();
    GetClientRect(hwnd, &mut r);
    let dpi = GetDpiForWindow(hwnd) as i32;
    let size = 40 * dpi / 96;
    let inset = 14 * dpi / 96;
    SetWindowPos(
        button,
        HWND_TOP,
        (r.right - size - inset).max(0),
        (r.bottom - size - inset).max(0),
        size,
        size,
        SWP_NOACTIVATE,
    );
}

unsafe fn reveal(hwnd: HWND) {
    let button = GetDlgItem(hwnd, BUTTON);
    if button.0 != 0 {
        if !IsWindowVisible(button).as_bool() {
            ShowWindow(button, SW_SHOWNA);
        }
        SetTimer(hwnd, HIDE, 2200, None);
    }
}

unsafe fn toggle(hwnd: HWND) {
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    let button = GetDlgItem(hwnd, BUTTON);
    let label = if let Some(saved) = WINDOWED.take() {
        SetWindowLongW(hwnd, GWL_STYLE, (style | WS_OVERLAPPEDWINDOW.0) as i32);
        SetWindowPlacement(hwnd, &saved);
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED,
        );
        "Fullscreen (F11)\0"
    } else {
        let mut saved = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetWindowPlacement(hwnd, &mut saved).as_bool()
            || !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info)
                .as_bool()
        {
            return;
        }
        if !IsWindowVisible(hwnd).as_bool() {
            saved.showCmd = SW_HIDE;
        }
        WINDOWED.set(Some(saved));
        if IsZoomed(hwnd).as_bool() {
            ShowWindow(hwnd, SW_RESTORE);
        }
        let r = info.rcMonitor;
        SetWindowLongW(
            hwnd,
            GWL_STYLE,
            (style & !(WS_OVERLAPPEDWINDOW.0 | WS_MAXIMIZE.0)) as i32,
        );
        SetWindowPos(
            hwnd,
            HWND_TOP,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_FRAMECHANGED | SWP_NOACTIVATE,
        );
        "Exit fullscreen (Esc)\0"
    };
    let label: Vec<_> = label.encode_utf16().collect();
    SetWindowTextW(button, PCWSTR(label.as_ptr()));
    if IsWindowVisible(hwnd).as_bool() {
        SetFocus(hwnd);
    }
    InvalidateRect(button, std::ptr::null(), false);
    reveal(hwnd);
}

// Four corner marks point outwards in windowed mode and inwards in fullscreen.
unsafe fn draw_button(item: &DRAWITEMSTRUCT) {
    let dc = item.hDC;
    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
    let old = SetDCBrushColor(
        dc,
        if item.itemState & ODS_SELECTED != 0 {
            0x505050
        } else {
            0x232323
        },
    );
    FillRect(dc, &item.rcItem, brush);
    SetDCBrushColor(dc, 0xffffff);
    let size = item.rcItem.right;
    let pad = size / 4;
    let line = (size / 18).max(2);
    let arm = size / 5;
    let inset = if WINDOWED.get().is_some() {
        arm - line
    } else {
        0
    };
    for x in [pad, size - pad - arm] {
        for y in [pad, size - pad - arm] {
            let vx = if x == pad {
                x + inset
            } else {
                x + arm - line - inset
            };
            let hy = if y == pad {
                y + inset
            } else {
                y + arm - line - inset
            };
            FillRect(
                dc,
                &RECT {
                    left: vx,
                    top: y,
                    right: vx + line,
                    bottom: y + arm,
                },
                brush,
            );
            FillRect(
                dc,
                &RECT {
                    left: x,
                    top: hy,
                    right: x + arm,
                    bottom: hy + line,
                },
                brush,
            );
        }
    }
    SetDCBrushColor(dc, old);
}

unsafe fn waiting(dc: HDC, r: RECT, dpi: i32) {
    let mid = r.bottom / 2;
    let line = 26 * dpi / 96;
    SetBkMode(dc, TRANSPARENT);
    for (text, top, size, weight, color) in [
        (receive::WAITING, mid - line, 16, 400, 0xaaaaaa),
        (discovery::receiver_name(), mid, 18, 700, 0xdddddd),
    ] {
        let mut info = LOGFONTW {
            lfHeight: -size * dpi / 96,
            lfWeight: weight,
            ..Default::default()
        };
        for (c, v) in info.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
            *c = v;
        }
        let font = CreateFontIndirectW(&info);
        let old = SelectObject(dc, font);
        SetTextColor(dc, color);
        let mut rect = RECT {
            left: 0,
            top,
            right: r.right,
            bottom: top + line,
        };
        DrawTextW(
            dc,
            &text.encode_utf16().collect::<Vec<_>>(),
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        SelectObject(dc, old);
        DeleteObject(font);
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    let mut r = RECT::default();
    GetClientRect(hwnd, &mut r);
    LAST.with_borrow(|last| {
        let Some(frame) = last else { return };
        let (w, h) = (frame.width as i32, frame.height as i32);
        let scale = (r.right as f64 / w as f64).min(r.bottom as f64 / h as f64);
        let (dw, dh) = (
            (w as f64 * scale).round() as i32,
            (h as f64 * scale).round() as i32,
        );
        let (x, y) = ((r.right - dw) / 2, (r.bottom - dh) / 2);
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
        if dw != w || dh != h {
            SetStretchBltMode(dc, HALFTONE);
            SetBrushOrgEx(dc, 0, 0, std::ptr::null_mut());
        }
        StretchDIBits(
            dc,
            x,
            y,
            dw,
            dh,
            0,
            0,
            w,
            h,
            frame.bgra.as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
        ExcludeClipRect(dc, x, y, x + dw, y + dh);
    });
    FillRect(dc, &r, HBRUSH(GetStockObject(BLACK_BRUSH).0));
    if LAST.with_borrow(Option::is_none) {
        waiting(dc, r, GetDpiForWindow(hwnd) as i32);
    }
    EndPaint(hwnd, &ps);
}

pub unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => paint(hwnd),
        WM_ERASEBKGND => return LRESULT(1),
        WM_DRAWITEM if w.0 == BUTTON as usize && l.0 != 0 => {
            draw_button(&*(l.0 as *const DRAWITEMSTRUCT));
            return LRESULT(1);
        }
        WM_SIZE => position(hwnd),
        WM_MOUSEMOVE => reveal(hwnd),
        WM_TIMER if w.0 == HIDE => {
            let mut cursor = POINT::default();
            let mut rect = RECT::default();
            let button = GetDlgItem(hwnd, BUTTON);
            GetCursorPos(&mut cursor);
            GetWindowRect(button, &mut rect);
            if !PtInRect(&rect, cursor).as_bool() {
                KillTimer(hwnd, HIDE);
                ShowWindow(button, SW_HIDE);
                InvalidateRect(hwnd, std::ptr::null(), false);
            }
        }
        WM_COMMAND if w.0 == BUTTON as usize => toggle(hwnd),
        WM_LBUTTONDBLCLK => toggle(hwnd),
        WM_KEYDOWN
            if l.0 & (1 << 30) == 0
                && (w.0 == VK_F11.0 as usize
                    || (w.0 == VK_ESCAPE.0 as usize && WINDOWED.get().is_some())) =>
        {
            toggle(hwnd)
        }
        WM_DESTROY => {
            KillTimer(hwnd, HIDE);
            LAST.set(None);
            WINDOWED.set(None);
        }
        _ => return window_proc(hwnd, msg, w, l),
    }
    LRESULT(0)
}

pub unsafe fn check_fullscreen(hwnd: HWND) {
    let button = GetDlgItem(hwnd, BUTTON);
    assert_ne!(button.0, 0);
    let mut bounds = RECT::default();
    let mut control = RECT::default();
    GetWindowRect(hwnd, &mut bounds);
    GetWindowRect(button, &mut control);
    assert!(
        control.left > (bounds.left + bounds.right) / 2
            && control.top > (bounds.top + bounds.bottom) / 2
    );
    SendMessageW(hwnd, WM_COMMAND, WPARAM(BUTTON as usize), LPARAM(button.0));
    assert!(WINDOWED.get().is_some());
    SendMessageW(hwnd, WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
    assert!(WINDOWED.get().is_none());
}
