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
