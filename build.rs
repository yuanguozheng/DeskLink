// Keep Linux host-only, Windows and Apple builds independent of Qt and FFmpeg.
use std::{env, path::PathBuf, process::Command};

fn flags(arg: &str) -> Vec<String> {
    let out = Command::new("pkg-config")
        .args([
            arg,
            "Qt6OpenGLWidgets",
            "libavcodec",
            "libavutil",
            "gl",
            "egl",
            "libdrm",
        ])
        .output()
        .expect("pkg-config");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}
fn amf() {
    println!("cargo:rustc-check-cfg=cfg(native_amf)");
    if env::var("TARGET").unwrap() != "x86_64-pc-windows-gnu" {
        return;
    }
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let prefix = if env::var("HOST") == env::var("TARGET") {
        ""
    } else {
        "x86_64-w64-mingw32-"
    };
    let tool = |name: &str, suffix: &str| {
        let key = format!("{name}_x86_64_pc_windows_gnu");
        println!("cargo:rerun-if-env-changed={key}");
        env::var(key).unwrap_or_else(|_| format!("{prefix}{suffix}"))
    };
    println!("cargo:rerun-if-changed=host/portable/amf.c");
    println!("cargo:rerun-if-changed=host/portable/amf_output.h");
    println!("cargo:rerun-if-changed=third_party/amf");
    println!("cargo:rerun-if-changed=host/portable/dxgi_cpu.h");
    println!("cargo:rerun-if-changed=third_party/x264");
    let x264 = dir.join("x264");
    assert!(Command::new("bash")
        .arg("third_party/x264/build.sh")
        .arg(&x264)
        .arg(prefix)
        .env("CC", tool("CC", "gcc"))
        .env("AR", tool("AR", "ar"))
        .status()
        .expect("build x264")
        .success());
    let object = dir.join("amf.o");
    assert!(Command::new(tool("CC", "gcc"))
        .arg("-I")
        .arg(&x264)
        .args([
            "-std=gnu11",
            "-O3",
            "-Wall",
            "-Ithird_party/amf",
            "-c",
            "host/portable/amf.c",
            "-o"
        ])
        .arg(&object)
        .status()
        .unwrap()
        .success());
    assert!(Command::new(tool("AR", "ar"))
        .arg("crs")
        .arg(dir.join("libamf_capture.a"))
        .arg(object)
        .status()
        .unwrap()
        .success());
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static=amf_capture");
    println!("cargo:rustc-link-search=native={}", x264.display());
    println!("cargo:rustc-link-lib=static=x264");
    for lib in ["d3d11", "dxguid", "gdi32", "winmm", "ole32"] {
        println!("cargo:rustc-link-lib={lib}");
    }
    println!("cargo:rustc-cfg=native_amf");
}

fn main() {
    amf();
    println!("cargo:rerun-if-changed=client/linux");
    if env::var_os("CARGO_FEATURE_LINUX_GUI").is_none()
        || env::var("CARGO_CFG_TARGET_OS").unwrap() != "linux"
    {
        return;
    }
    for key in ["CXX", "AR", "PKG_CONFIG_PATH"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut cflags = flags("--cflags");
    if let Ok(home) = env::var("HOME") {
        cflags.push(format!("-ffile-prefix-map={home}=/build"));
    }
    let mut ar = Command::new(env::var_os("AR").unwrap_or_else(|| "ar".into()));
    ar.arg("crs").arg(dir.join("libviewer.a"));
    for unit in ["decode", "gpu", "viewer"] {
        let obj = dir.join(format!("{unit}.o"));
        let status = Command::new(env::var_os("CXX").unwrap_or_else(|| "c++".into()))
            .args([
                "-std=c++17",
                "-O3",
                "-fPIC",
                "-Wall",
                "-Wextra",
                "-DQT_NO_KEYWORDS",
            ])
            .args(&cflags)
            .arg("-c")
            .arg(format!("client/linux/{unit}.cc"))
            .arg("-o")
            .arg(&obj)
            .status()
            .unwrap();
        assert!(status.success(), "Linux viewer build failed");
        ar.arg(obj);
    }
    assert!(ar.status().unwrap().success());
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static=viewer");
    for flag in flags("--libs") {
        if let Some(p) = flag.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={p}");
        }
        if let Some(lib) = flag.strip_prefix("-l") {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
    println!("cargo:rustc-link-lib=stdc++");
}
