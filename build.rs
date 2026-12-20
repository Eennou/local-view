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
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        driver();
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").unwrap() == "msvc" {
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:app.manifest");
    } else {
        println!("cargo:rustc-link-arg=-lmingw32");
        println!("cargo:rustc-link-arg=-static");
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
        // vk-mem links libstdc++. Prefer the static archive over MinGW's import library.
        let gcc = std::process::Command::new("g++")
            .arg("-print-file-name=libstdc++.a")
            .output()
            .unwrap();
        std::fs::copy(
            String::from_utf8(gcc.stdout).unwrap().trim(),
            out.join("libstdc++.a"),
        )
        .unwrap();
        println!("cargo:rustc-link-search=native={}", out.display());
        let rc = out.join("app.rc");
        let obj = out.join("app.o");
        std::fs::write(&rc, "1 24 \"app.manifest\"\n").unwrap();
        assert!(std::process::Command::new("windres")
            .arg(rc)
            .arg(&obj)
            .status()
            .unwrap()
            .success());
        println!("cargo:rustc-link-arg={}", obj.display());
    }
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
    assert!(status.success(), "Failed to fetch Virtual Display Driver from {url}");
}
