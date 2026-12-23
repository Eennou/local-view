#[allow(dead_code)]
#[path = "src/config.rs"]
mod config;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "linux" {
        println!("cargo:rerun-if-changed=src/pipewire.c");
        let pw = pkg_config::Config::new()
            .probe("libpipewire-0.3")
            .expect("Install PipeWire development headers");
        cc::Build::new()
            .includes(pw.include_paths)
            .file("src/pipewire.c")
            .compile("capture");
        return;
    }
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/icons/windows.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        driver();
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let icon = std::fs::canonicalize("assets/icons/windows.ico").unwrap();
    let icon = icon.to_string_lossy().replace('\\', "/");
    let icon = icon.strip_prefix("//?/").unwrap_or(&icon);
    let rc = out.join("app.rc");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").unwrap() == "msvc";
    let obj = out.join(if msvc { "app.res" } else { "app.o" });
    let manifest = if msvc { "" } else { "1 24 \"app.manifest\"\n" };
    let version = env!("CARGO_PKG_VERSION");
    let major = env!("CARGO_PKG_VERSION_MAJOR");
    let minor = env!("CARGO_PKG_VERSION_MINOR");
    let patch = env!("CARGO_PKG_VERSION_PATCH");
    let description = env!("CARGO_PKG_DESCRIPTION");
    std::fs::write(&rc, format!(r#"#pragma code_page(65001)
1 ICON "{icon}"
{manifest}
1 VERSIONINFO
 FILEVERSION {major},{minor},{patch},0
 PRODUCTVERSION {major},{minor},{patch},0
 FILEOS 0x40004
 FILETYPE 0x1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "Local View\0"
            VALUE "Comments", "{description}\0"
            VALUE "LegalCopyright", "© 2026 Eennou\0"
            VALUE "FileVersion", "{version}\0"
            VALUE "ProductName", "Local View\0"
            VALUE "ProductVersion", "{version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#)).unwrap();
    if msvc {
        // Resolve these before windows 0.37's windows.lib can bind them to vertdll.dll.
        println!("cargo:rustc-link-lib=synchronization");
        for symbol in ["WaitOnAddress", "WakeByAddressAll", "WakeByAddressSingle"] {
            println!("cargo:rustc-link-arg=/INCLUDE:__imp_{symbol}");
        }
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:app.manifest");
        let target = std::env::var("TARGET").unwrap();
        let mut compiler = cc::windows_registry::find_tool(&target, "rc.exe")
            .map(|tool| tool.to_command())
            .unwrap_or_else(|| std::process::Command::new("rc.exe"));
        assert!(compiler
            .arg("/nologo")
            .arg(format!("/fo{}", obj.display()))
            .arg(&rc)
            .status()
            .unwrap()
            .success());
    } else {
        println!("cargo:rustc-link-arg=-lmingw32");
        println!("cargo:rustc-link-arg=-static");
        assert!(std::process::Command::new("windres")
            .arg(rc)
            .arg(&obj)
            .status()
            .unwrap()
            .success());
    }
    println!("cargo:rustc-link-arg={}", obj.display());
}

fn driver() {
    println!("cargo:rerun-if-changed=src/config.rs");
    let (url, digest) = match std::env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "x86_64" => config::VDD_X64,
        "aarch64" => config::VDD_ARM64,
        _ => return,
    };
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let status = std::process::Command::new("powershell.exe")
        .current_dir(out)
        .env_remove("PSModulePath")
        .env("VDD_URL", url)
        .env("VDD_HASH", digest)
        .args(["-NoProfile", "-NonInteractive", "-Command", r#"
            $ErrorActionPreference = 'Stop'
            $ProgressPreference = 'SilentlyContinue'
            if (!(Test-Path driver.zip) -or (Get-FileHash driver.zip -Algorithm SHA256).Hash -ne $env:VDD_HASH) {
                [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
                Invoke-WebRequest -UseBasicParsing -Uri $env:VDD_URL -OutFile driver.part
                if ((Get-FileHash driver.part -Algorithm SHA256).Hash -ne $env:VDD_HASH) { throw 'Virtual Display Driver SHA-256 mismatch' }
                Move-Item -Force driver.part driver.zip
            }
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $zip = [IO.Compression.ZipFile]::OpenRead((Resolve-Path driver.zip).Path)
            try {
                $inf = $zip.Entries | Where-Object Name -eq 'MttVDD.inf'
                [IO.Compression.ZipFileExtensions]::ExtractToFile($inf, (Join-Path $PWD 'driver.inf'), $true)
            } finally { $zip.Dispose() }
        "#])
        .status().expect("Windows PowerShell is required to fetch Virtual Display Driver");
    assert!(
        status.success(),
        "Failed to fetch Virtual Display Driver from {url}"
    );
}
