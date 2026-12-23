use crate::Result;
use gtk::{gio, glib, prelude::*};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub const ID: &str = "com.eennou.LocalView";
const PNG: &[u8] = include_bytes!("../../assets/icons/linux.png");
const DESKTOP: &str = include_str!("../../assets/com.eennou.LocalView.desktop");

const GROUP: &str = "Desktop Entry";
const MANAGED: &str = "X-LocalView-Generated";

pub fn register() -> Result<Option<Registration>> {
    let source = std::env::current_exe()?;
    register_at(&glib::user_data_dir(), &source, false)
}

pub fn install() -> Result<()> {
    let root = glib::user_data_dir();
    let source = std::env::current_exe()?;
    let executable = root.join(ID).join("local-view");
    if source != executable {
        fs::create_dir_all(executable.parent().unwrap())?;
        glib::file_set_contents(&executable, &fs::read(&source)?)?;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
    }
    register_at(&root, &executable, true)?;
    if executable != source {
        set_file_icon(&source, &gio::File::for_path(icon_path(&root)).uri());
    }
    println!("Installed Local View at {}", executable.display());
    Ok(())
}

fn icon_path(root: &Path) -> PathBuf {
    root.join("icons/hicolor/512x512/apps")
        .join(format!("{ID}.png"))
}

pub struct Registration {
    installed: PathBuf,
    launcher: PathBuf,
    desktop: glib::GString,
    icon: PathBuf,
    source: PathBuf,
    owns_icon: bool,
}

impl Drop for Registration {
    fn drop(&mut self) {
        // An installation or manual edit made while running takes precedence.
        if self.installed.exists() {
            return;
        }
        match fs::read(&self.launcher) {
            Ok(data) if data == self.desktop.as_bytes() => {
                if fs::remove_file(&self.launcher).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return,
        }
        if self.owns_icon && fs::read(&self.icon).is_ok_and(|data| data == PNG) {
            clear_file_icon(&self.source, &gio::File::for_path(&self.icon).uri());
            let _ = fs::remove_file(&self.icon);
        }
    }
}

fn register_at(root: &Path, source: &Path, install: bool) -> Result<Option<Registration>> {
    let installed = root.join(ID).join("local-view");
    let persistent = install || installed.is_file();
    let executable = if persistent {
        installed.as_path()
    } else {
        source
    };
    let icon = icon_path(root);
    let launcher = root.join("applications").join(format!("{ID}.desktop"));
    let desktop = desktop_entry(executable, Some(&icon))?;
    let previous = match fs::read_to_string(&launcher) {
        Ok(data) => Some(data),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    // Recognize files left by earlier portable releases or a crash.
    let generated = previous.as_deref().is_some_and(is_generated);
    let legacy = desktop_entry(&installed, None)?;
    if previous.as_deref().is_some_and(|old| {
        !generated && !(persistent && (old == legacy.as_str() || old == DESKTOP))
    }) {
        return Ok(None);
    }
    let missing = !icon.try_exists()?;
    if missing || (persistent && fs::read(&icon)? != PNG) {
        fs::create_dir_all(icon.parent().unwrap())?;
        glib::file_set_contents(&icon, PNG)?;
    }
    if previous.as_deref() != Some(desktop.as_str()) {
        fs::create_dir_all(launcher.parent().unwrap())?;
        if let Err(e) = glib::file_set_contents(&launcher, desktop.as_bytes()) {
            if missing && !persistent {
                let _ = fs::remove_file(&icon);
            }
            return Err(e.into());
        }
    }
    set_file_icon(executable, &gio::File::for_path(&icon).uri());
    if persistent {
        return Ok(None);
    }
    Ok(Some(Registration {
        installed,
        launcher,
        desktop,
        icon,
        source: source.into(),
        owns_icon: missing || generated,
    }))
}

fn is_generated(data: &str) -> bool {
    let entry = glib::KeyFile::new();
    if entry
        .load_from_data(data, glib::KeyFileFlags::NONE)
        .is_err()
        || !entry.boolean(GROUP, MANAGED).unwrap_or(false)
    {
        return false;
    }
    let (Ok(exe), Ok(icon)) = (entry.string(GROUP, "TryExec"), entry.string(GROUP, "Icon")) else {
        return false;
    };
    desktop_entry(Path::new(exe.as_str()), Some(Path::new(icon.as_str()))).is_ok_and(|generated| {
        if generated.as_str() == data {
            return true;
        }
        // Launchers created before metadata was added are still ours to update.
        let legacy = glib::KeyFile::new();
        if legacy.load_from_data(&generated, glib::KeyFileFlags::NONE).is_err() {
            return false;
        }
        if let Ok(version) = entry.string(GROUP, "X-LocalView-Version") {
            legacy.set_string(GROUP, "X-LocalView-Version", &version);
            if legacy.to_data().as_str() == data {
                return true;
            }
        }
        let _ = legacy.remove_key(GROUP, "Comment");
        let _ = legacy.remove_key(GROUP, "X-LocalView-Version");
        legacy.to_data().as_str() == data
    })
}

fn set_file_icon(path: &Path, uri: &str) {
    let file = gio::File::for_path(path);
    let key = "metadata::custom-icon";
    let flags = gio::FileQueryInfoFlags::NONE;
    if let Ok(info) = file.query_info(key, flags, gio::Cancellable::NONE) {
        if !info.has_attribute(key) {
            let _ = file.set_attribute_string(key, uri, flags, gio::Cancellable::NONE);
        }
    }
}

// GIO removes a metadata key by setting its type to INVALID. The safe
// bindings only expose setters for concrete types.
fn clear_file_icon(path: &Path, uri: &str) {
    use glib::translate::ToGlibPtr;
    let file = gio::File::for_path(path);
    let key = "metadata::custom-icon";
    let Ok(info) = file.query_info(key, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
    else {
        return;
    };
    if info.attribute_string(key).as_deref() == Some(uri) {
        unsafe {
            gio::ffi::g_file_set_attribute(
                file.to_glib_none().0,
                c"metadata::custom-icon".as_ptr(),
                gio::ffi::G_FILE_ATTRIBUTE_TYPE_INVALID,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
    }
}

fn desktop_entry(executable: &Path, icon: Option<&Path>) -> Result<glib::GString> {
    let path = executable
        .to_str()
        .ok_or("The install path must be UTF-8")?;
    if !executable.is_absolute() || path.contains(['\n', '\r']) {
        return Err("Invalid application data directory".into());
    }
    // Exec quoting and key-file escaping are separate. GLib handles the latter.
    let mut command = String::from("\"");
    for ch in path.chars() {
        match ch {
            '"' | '$' | '\\' | '`' => command.push('\\'),
            '%' => command.push('%'),
            _ => {}
        }
        command.push(ch);
    }
    command.push('"');
    let entry = glib::KeyFile::new();
    entry.load_from_data(DESKTOP, glib::KeyFileFlags::NONE)?;
    entry.set_string(GROUP, "X-LocalView-Version", env!("CARGO_PKG_VERSION"));
    // Keep simple paths unquoted for launchers that split Exec on spaces.
    let simple = path
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c));
    entry.set_string(
        GROUP,
        "Exec",
        if icon.is_some() && simple {
            path
        } else {
            &command
        },
    );
    if let Some(icon) = icon {
        // A file icon works even if the shell has already cached the icon theme.
        entry.set_string(GROUP, "Icon", icon.to_str().ok_or("Invalid icon path")?);
        entry.set_string(GROUP, "TryExec", path);
        entry.set_boolean(GROUP, MANAGED, true);
    }
    Ok(entry.to_data())
}

#[test]
fn portable_cleanup_respects_install_and_user_files() {
    let root = glib::mkdtemp(std::env::temp_dir().join("lv-icons-XXXXXX")).unwrap();
    let source = root.join("test user/100%/local-view");
    let file = root.join("applications/com.eennou.LocalView.desktop");
    let icon = icon_path(&root);
    let installed = root.join(ID).join("local-view");
    let run = || register_at(&root, &source, false).unwrap();
    let guard = run().unwrap();
    assert!(fs::read_to_string(&file)
        .unwrap()
        .contains("100%%/local-view"));
    assert_eq!(fs::read(&icon).unwrap(), PNG);
    drop(guard);
    assert!(!file.exists() && !icon.exists());
    fs::write(&icon, b"custom").unwrap();
    drop(run());
    assert!(!file.exists());
    assert_eq!(fs::read(&icon).unwrap(), b"custom");
    fs::remove_file(&icon).unwrap();
    let guard = run();
    fs::create_dir_all(installed.parent().unwrap()).unwrap();
    fs::write(&installed, b"installed").unwrap();
    register_at(&root, &installed, true).unwrap();
    drop(guard);
    assert!(run().is_none());
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        desktop_entry(&installed, Some(&icon)).unwrap().as_str()
    );
    assert!(icon.exists());
    fs::remove_file(&installed).unwrap();
    let guard = run();
    fs::write(&file, b"custom").unwrap();
    drop(guard);
    assert!(run().is_none());
    assert_eq!(fs::read(&file).unwrap(), b"custom");
    assert!(icon.exists());
    fs::remove_dir_all(root).unwrap();
}
