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
    let (arch, digest) = match std::env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "x86_64" => ("x64", "9238068c6288e05445381e7bfb111d71e1a554d44f5f9293d5156d181c83c066"),
        "aarch64" => ("ARM64", "7cab01391c58219fd37d04d01114a1f9b55241c321b3b0b074ffbaa3868c2274"),
        _ => return,
    };
    let url = format!("https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/26.12.3/VirtualDisplayDriver-{arch}.Driver.Only.zip");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let status = std::process::Command::new("powershell.exe")
        .current_dir(out)
        .env("VDD_URL", url)
        .env("VDD_HASH", digest)
        .args(["-NoProfile", "-NonInteractive", "-Command", r#"
            $ErrorActionPreference = 'Stop'
            $ProgressPreference = 'SilentlyContinue'
            if ((Test-Path driver.zip) -and (Get-FileHash driver.zip -Algorithm SHA256).Hash -eq $env:VDD_HASH) { exit 0 }
            [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
            Invoke-WebRequest -UseBasicParsing -Uri $env:VDD_URL -OutFile driver.part
            if ((Get-FileHash driver.part -Algorithm SHA256).Hash -ne $env:VDD_HASH) { throw 'Virtual Display Driver SHA-256 mismatch' }
            Move-Item -Force driver.part driver.zip
        "#])
        .status().expect("Windows PowerShell is required to fetch Virtual Display Driver");
    assert!(status.success(), "Failed to fetch Virtual Display Driver 26.12.3");
}
