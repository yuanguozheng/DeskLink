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
fn main() {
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
