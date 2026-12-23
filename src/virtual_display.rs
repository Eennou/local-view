//! Only the short-lived device host runs elevated. Its SWD handle owns the display.
use super::*;
use std::{
    fs, io, mem::size_of,
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
    sync::atomic::AtomicI32,
};
use windows::{
    core::{HRESULT, PCWSTR},
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                CM_Get_Child, CM_Get_DevNode_Status, CM_Locate_DevNodeW, SetupCopyOEMInfW,
                SetupGetInfPublishedNameW, CR_SUCCESS, SPOST_PATH,
            },
            Enumeration::Pnp::*,
        },
        System::{SystemInformation::GetSystemDirectoryW, Threading::*},
        UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
    },
};

const WAIT_TIMEOUT_CODE: u32 = 258; // WAIT_TIMEOUT
const CLEANUP_FAILED: i32 = 3;
static PACKAGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/driver.zip"));
pub(super) fn confirm() -> bool {
    if installed() {
        return true;
    }
    let title = wide("Local View — Virtual Display");
    let message = wide("Start a virtual display?\n\nWindows will ask for administrator permission for this session. The virtual screen disappears when sharing stops. The driver stays installed.");
    unsafe {
        MessageBoxW(None, PCWSTR(message.as_ptr()), PCWSTR(title.as_ptr()),
            MB_OKCANCEL | MB_ICONINFORMATION) == IDOK
    }
}

pub(super) fn license() {
    let text = wide(include_str!("../VirtualDisplayDriver.LICENSE"));
    let title = wide("Virtual Display Driver — License");
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_OK); }
}

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0); }
    }
}

fn find_inf(dir: &Path) -> io::Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if let Some(inf) = find_inf(&path)? {
                return Ok(Some(inf));
            }
        } else if entry.file_name().eq_ignore_ascii_case("MttVDD.inf") {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

struct StagingDir(PathBuf);

impl StagingDir {
    fn clean(&mut self) -> io::Result<()> {
        for attempt in 0..=5 {
            match fs::remove_dir_all(&self.0) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) if attempt < 5 => {
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
                Err(e) => return Err(e),
            }
            self.0.clear();
            break;
        }
        Ok(())
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            if let Err(e) = self.clean() {
                eprintln!("Could not remove {}: {e}", self.0.display());
            }
        }
    }
}

fn system_dir() -> Result<PathBuf> {
    let mut system = [0; 512];
    let len = unsafe { GetSystemDirectoryW(&mut system) } as usize;
    if len == 0 || len >= system.len() {
        return Err("Cannot locate System32".into());
    }
    Ok(PathBuf::from(String::from_utf16(&system[..len])?))
}

// The temporary SWD disappears between sessions. Check the published
// package independently of whether a monitor is currently present.
fn installed() -> bool {
    let Ok(system) = system_dir() else { return false };
    let Ok(entries) = fs::read_dir(system.join(r"DriverStore\FileRepository")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        if !entry.file_name().to_string_lossy().to_ascii_lowercase().starts_with("mttvdd.inf_") {
            return false;
        }
        let inf = entry.path().join("MttVDD.inf");
        let Ok(bytes) = fs::read(&inf) else { return false };
        if bytes.as_slice() != include_bytes!(concat!(env!("OUT_DIR"), "/driver.inf")) {
            return false;
        }
        let mut published = [0; 512];
        unsafe {
            SetupGetInfPublishedNameW(PCWSTR(wide(inf).as_ptr()), &mut published, null_mut()).as_bool()
        }
    })
}

fn stage(cancelled: &impl Fn() -> bool) -> Result<()> {
    if cancelled() || installed() {
        return Ok(());
    }
    let system = system_dir()?;
    // Create a fresh directory under the protected Windows directory. Never
    // use a caller-supplied path or execute files from the archive.
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    let dir = system.parent().ok_or("Missing Windows directory")?
        .join(format!("LocalView-VDD-{}-{stamp}", std::process::id()));
    fs::create_dir(&dir)?;
    let mut staging = StagingDir(dir);
    let result = (|| -> Result<()> {
        let dir = &staging.0;
        fs::write(dir.join("driver.zip"), PACKAGE)?;
        if cancelled() {
            return Ok(());
        }
        let mut tar = Command::new(system.join("tar.exe"))
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .current_dir(dir)
            .args(["-xf", "driver.zip"])
            .spawn()?;
        let started = Instant::now();
        loop {
            match tar.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => return Err("Cannot unpack Virtual Display Driver".into()),
                Ok(None) if !cancelled() && started.elapsed() < config::DRIVER_UNPACK_TIMEOUT => {
                    thread::sleep(Duration::from_millis(50));
                }
                other => {
                    tar.kill()?;
                    tar.wait()?;
                    other?;
                    if cancelled() {
                        return Ok(());
                    }
                    return Err("Driver extraction timed out".into());
                }
            }
        }
        let inf = wide(find_inf(dir)?.ok_or("Missing MttVDD.inf")?);
        if cancelled() {
            return Ok(());
        }
        let mut dest = [0u16; 512];
        unsafe {
            SetupCopyOEMInfW(PCWSTR(inf.as_ptr()), None, SPOST_PATH, 0,
                &mut dest, null_mut(), null_mut()).ok()?;
        }
        Ok(())
    })();
    if let Err(e) = staging.clean() {
        eprintln!("Could not remove {}: {e}", staging.0.display());
        std::process::exit(CLEANUP_FAILED);
    }
    result
}

fn event_name(pid: u32, session: u64) -> Vec<u16> {
    wide(format!(r"Local\LocalView-Display-{pid}-{session}"))
}

static CREATED: AtomicI32 = AtomicI32::new(0);
unsafe extern "system" fn created(_: HSWDEVICE, hr: HRESULT, _: *const std::ffi::c_void, _: PCWSTR) {
    CREATED.store(hr.0, Ordering::Release);
}

// This entry point accepts only numeric parent and session IDs. The driver, hardware ID,
// and device instance are fixed, regardless of command-line input.
pub(super) fn host() -> Result<()> {
    let mut args = std::env::args().skip(2);
    let pid: u32 = args.next().ok_or("Missing parent")?.parse()?;
    let session: u64 = args.next().ok_or("Missing session")?.parse()?;
    unsafe {
        let parent = Owned(OpenProcess(PROCESS_SYNCHRONIZE, false, pid)?);
        let stop = Owned(OpenEventW(PROCESS_SYNCHRONIZE.0, false, PCWSTR(event_name(pid, session).as_ptr()))?);
        let handles = Arc::new([parent, stop]);
        let wait = |ms| WaitForMultipleObjects(&[handles[0].0, handles[1].0], false, ms);
        let cancelled = || wait(0) != WAIT_TIMEOUT_CODE;
        // Keep cancellation independent of blocking SetupAPI and SWD calls.
        // Normally the main thread unwinds and closes the device first.
        let watch = handles.clone();
        thread::Builder::new().spawn(move || {
            WaitForMultipleObjects(&[watch[0].0, watch[1].0], false, u32::MAX);
            thread::sleep(config::DISPLAY_HOST_GRACE);
            std::process::exit(2);
        })?;
        stage(&cancelled)?;
        if cancelled() {
            return Ok(());
        }
        let instance = wide("LocalViewDisplay");
        let hardware = wide("MttVDD\0");
        let description = wide("Local View Virtual Display");
        let info = SW_DEVICE_CREATE_INFO {
            cbSize: size_of::<SW_DEVICE_CREATE_INFO>() as u32,
            pszInstanceId: PCWSTR(instance.as_ptr()),
            pszzHardwareIds: PCWSTR(hardware.as_ptr()),
            CapabilityFlags: (SWDeviceCapabilitiesRemovable.0 | SWDeviceCapabilitiesSilentInstall.0
                | SWDeviceCapabilitiesDriverRequired.0) as u32,
            pszDeviceDescription: PCWSTR(description.as_ptr()),
            ..Default::default()
        };
        let enumerator = wide("LocalView");
        let root = wide(r"HTREE\ROOT\0");
        let device = SwDeviceCreate(PCWSTR(enumerator.as_ptr()), PCWSTR(root.as_ptr()), &info, &[], Some(created), null())?;
        while CREATED.load(Ordering::Acquire) >= 0
            && wait(250) == WAIT_TIMEOUT_CODE {}
        SwDeviceClose(HSWDEVICE(device));
        HRESULT(CREATED.load(Ordering::Acquire)).ok()?;
    }
    Ok(())
}

struct Session {
    stop: Owned,
    process: Owned,
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            if !SetEvent(self.stop.0).as_bool() {
                eprintln!("Could not signal display host: {}", io::Error::last_os_error());
            }
            if WaitForSingleObject(self.process.0, 2000) != 0 {
                eprintln!("Display host shutdown pending");
            }
        }
    }
}

impl Session {
    fn start() -> Result<Self> {
        if adapter()?.is_some() {
            return Err("Virtual Display Driver is already in use".into());
        }
        unsafe {
            let pid = std::process::id();
            // A previous host may still be unwinding when the next session starts.
            static NEXT_SESSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let session = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
            let stop = Owned(CreateEventW(null(), true, false, PCWSTR(event_name(pid, session).as_ptr()))?);
            let exe = wide(std::env::current_exe()?);
            let args = wide(format!("--virtual-display {pid} {session}"));
            let verb = wide("runas");
            let mut launch = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOCLOSEPROCESS,
                lpVerb: PCWSTR(verb.as_ptr()),
                lpFile: PCWSTR(exe.as_ptr()),
                lpParameters: PCWSTR(args.as_ptr()),
                ..Default::default()
            };
            ShellExecuteExW(&mut launch).ok()?;
            Ok(Self { stop, process: Owned(launch.hProcess) })
        }
    }
}

// Refuse to take over an existing installation with active displays. The
// driver has global settings, so never change its XML or monitor count.
fn adapter() -> Result<Option<DISPLAY_DEVICEW>> {
    let mut found = None;
    for i in 0.. {
        let mut d = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !unsafe { EnumDisplayDevicesW(None, i, &mut d, 0) }.as_bool() {
            break;
        }
        let id = String::from_utf16_lossy(&d.DeviceID).to_ascii_lowercase();
        let label = String::from_utf16_lossy(&d.DeviceString);
        if id.starts_with(r"swd\localview\") || id.starts_with("mttvdd")
            || id.starts_with(r"root\mttvdd") || label.trim_end_matches('\0') == "Virtual Display Driver"
            || label.trim_end_matches('\0') == "Local View Virtual Display"
        {
            if found.is_some() || d.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0 {
                return Err("Virtual Display Driver is already in use".into());
            }
            found = Some(d);
        }
    }
    Ok(found)
}

fn display_error(selected: (u32, u32)) -> String {
    let id = wide(r"SWD\LocalView\LocalViewDisplay");
    let (mut device, mut status, mut problem, mut child) = (0, 0, 0, 0);
    unsafe {
        if CM_Locate_DevNodeW(&mut device, id.as_ptr(), 0) != CR_SUCCESS {
            return "Windows did not enumerate the virtual display adapter".into();
        }
        if CM_Get_DevNode_Status(&mut status, &mut problem, device, 0) == CR_SUCCESS && problem != 0 {
            return format!("Virtual display adapter failed (Windows code {problem})");
        }
        if CM_Get_Child(&mut child, device, 0) != CR_SUCCESS {
            return "Virtual display driver started but reported no monitor".into();
        }
    }
    if selected == (0, 0) {
        return "Windows did not assign a display to the virtual monitor".into();
    }
    format!("Virtual monitor did not switch to {} × {}", selected.0, selected.1)
}

fn monitor_info(id: isize) -> Option<MONITORINFOEXW> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    unsafe { GetMonitorInfoW(HMONITOR(id), &mut info.monitorInfo) }.as_bool().then_some(info)
}

fn monitor(name: &[u16; 32]) -> Option<(isize, RECT)> {
    monitors().into_iter().find_map(|(id, _)| {
        let info = monitor_info(id)?;
        (info.szDevice == *name).then_some((id, info.monitorInfo.rcMonitor))
    })
}

fn allowed(w: u32, h: u32) -> bool {
    let (long, short) = config::MAX_VIRTUAL_DISPLAY;
    w >= 320 && h >= 240 && (w | h) & 1 == 0 && w.max(h) <= long && w.min(h) <= short
}

fn dimensions(r: RECT) -> Option<(u32, u32)> {
    let w = u32::try_from(r.right.checked_sub(r.left)?).ok()?;
    let h = u32::try_from(r.bottom.checked_sub(r.top)?).ok()?;
    allowed(w, h).then_some((w, h))
}

fn set_mode(d: &DISPLAY_DEVICEW, target: (u32, u32)) -> Result<(u32, u32)> {
    let name = PCWSTR(d.DeviceName.as_ptr());
    let mut best = None;
    let mut cost = f64::INFINITY;
    let (tw, th) = (target.0 as f64, target.1 as f64);
    for i in 0.. {
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if !unsafe { EnumDisplaySettingsW(name, ENUM_DISPLAY_SETTINGS_MODE(i), &mut mode) }.as_bool() {
            break;
        }
        let (w, h) = (mode.dmPelsWidth, mode.dmPelsHeight);
        if !allowed(w, h) {
            continue;
        }
        let x = (w as f64 / tw).ln();
        let y = (h as f64 / th).ln();
        let score = x*x + y*y + (x-y).powi(2);
        if score < cost {
            best = Some(mode);
            cost = score;
        }
    }
    let mut mode = best.ok_or("No usable virtual display mode")?;
    let selected = (mode.dmPelsWidth, mode.dmPelsHeight);
    mode.dmFields = (DM_PELSWIDTH | DM_PELSHEIGHT) as u32;
    if let Some((_, r)) = monitor(&d.DeviceName) {
        if dimensions(r) == Some(selected) {
            return Ok(selected);
        }
    } else {
        let right = monitors().into_iter().filter_map(|(id, _)| monitor_info(id))
            .map(|info| info.monitorInfo.rcMonitor.right).max().unwrap_or(0);
        mode.dmFields |= DM_POSITION as u32;
        mode.Anonymous1.Anonymous2.dmPosition = POINTL { x: right, y: 0 };
    }
    let result = unsafe { ChangeDisplaySettingsExW(name, &mode, None, CDS_TYPE(0), null()) };
    if result != DISP_CHANGE_SUCCESSFUL {
        return Err(format!("Virtual display mode failed ({})", result.0).into());
    }
    Ok(selected)
}

pub(super) fn capture(mut samples: Option<audio::Source>) -> Result<Capture> {
    let mut session = None;
    let mut sound = None;
    let mut source: Option<((isize, RECT), Capture)> = None;
    let mut target = None;
    let mut selected = (0, 0);
    let mut name: Option<[u16; 32]> = None;

    Ok(Box::new(move |frame, viewport, stop| {
        if session.is_none() {
            session = Some(Session::start()?);
        }
        let host = session.as_ref().unwrap();
        let wanted = viewport.unwrap_or(config::DEFAULT_DISPLAY);
        let retry = Instant::now();
        loop {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            if unsafe { WaitForSingleObject(host.process.0, 0) } != WAIT_TIMEOUT_CODE {
                let mut code = 0;
                unsafe { GetExitCodeProcess(host.process.0, &mut code); }
                if code == CLEANUP_FAILED as u32 {
                    return Err("Could not remove temporary driver files in the Windows folder".into());
                }
                return Err("Virtual display host stopped. Check driver installation.".into());
            }
            if target != Some(wanted) {
                if let Some(d) = adapter()? {
                    source = None;
                    match set_mode(&d, wanted) {
                        Ok(size) => {
                            selected = size;
                            name = Some(d.DeviceName);
                            target = Some(wanted);
                        }
                        Err(e) if retry.elapsed() >= config::DISPLAY_TIMEOUT => return Err(e),
                        Err(_) => {}
                    }
                }
            }
            if target == Some(wanted) {
                let display = name.as_ref().unwrap();
                let cached = source.as_ref().and_then(|((id, _), _)| {
                    let info = monitor_info(*id)?;
                    (info.szDevice == *display).then_some((*id, info.monitorInfo.rcMonitor))
                });
                if let Some(current) = cached.or_else(|| monitor(display))
                    .filter(|(_, rect)| dimensions(*rect) == Some(selected))
                {
                    if source.as_ref().map(|s| s.0) != Some(current) {
                        source = Some((current, super::desktop(None, current.0, Some(current.1))?));
                    }
                    if sound.is_none() {
                        sound = samples.take().map(loopback).transpose()?;
                    }
                    let grab = &mut source.as_mut().unwrap().1;
                    if grab(frame, viewport, stop).is_ok() {
                        return Ok(());
                    }
                    source = None;
                    target = None;
                }
            }
            if retry.elapsed() >= config::DISPLAY_TIMEOUT {
                return Err(display_error(selected).into());
            }
            thread::sleep(Duration::from_millis(100));
        }
    }))
}
