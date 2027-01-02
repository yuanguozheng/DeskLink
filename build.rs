// 仅客户端需要 GPU 显示和解码库，单独构建主机时跳过。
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
    println!("cargo:rustc-check-cfg=cfg(win_d3d11)");
    println!("cargo:rustc-check-cfg=cfg(win_view_bench)");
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
    println!("cargo:rerun-if-changed=host/portable/amf_pressure.h");
    println!("cargo:rerun-if-changed=third_party/amf");
    println!("cargo:rerun-if-changed=host/portable/dxgi_cpu.h");
    println!("cargo:rerun-if-changed=host/portable/frame_clock.h");
    println!("cargo:rerun-if-changed=host/portable/scene_trace.h");
    println!("cargo:rerun-if-changed=host/portable/wgc.h");
    println!("cargo:rerun-if-changed=host/portable/desktop_source.h");
    println!("cargo:rerun-if-changed=host/portable/readback.h");
    println!("cargo:rerun-if-changed=host/portable/nv12.h");
    println!("cargo:rerun-if-changed=host/portable/nv12_gpu.h");
    println!("cargo:rerun-if-changed=host/portable/nv12.hlsl");
    let shader = std::fs::read_to_string("host/portable/nv12.hlsl").expect("read NV12 shader");
    std::fs::write(dir.join("nv12_shader.inc"), format!("{shader:?}")).expect("embed NV12 shader");
    println!("cargo:rerun-if-changed=host/portable/dxgi_damage.h");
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
        .arg(&dir)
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
    if env::var_os("CARGO_FEATURE_WINDOWS_VIDEO").is_some() {
        windows_video(&dir, prefix, &tool("CC", "gcc"), &tool("AR", "ar"));
    }
    for lib in ["d3d11", "dxgi", "dxguid", "gdi32", "winmm", "ole32", "runtimeobject"] {
        println!("cargo:rustc-link-lib={lib}");
    }
    println!("cargo:rustc-cfg=native_amf");
}

fn windows_video(dir: &std::path::Path, prefix: &str, cc: &str, ar: &str) {
    println!("cargo:rerun-if-changed=third_party/ffmpeg/windows.sh");
    println!("cargo:rerun-if-changed=client/windows/view.h");
    println!("cargo:rerun-if-changed=client/windows/view.hlsl");
    let av = dir.join("av");
    assert!(Command::new("bash")
        .arg("third_party/ffmpeg/windows.sh")
        .arg(&av)
        .arg(prefix)
        .env("CC", cc)
        .env("AR", ar)
        .status()
        .expect("build video decoders")
        .success());
    let source = std::fs::read_to_string("client/windows/view.hlsl").expect("read video shader");
    std::fs::write(dir.join("view_shader.inc"), format!("{source:?}")).expect("embed shader");
    let mut library = Command::new(ar);
    library.arg("crs").arg(dir.join("libwin_view.a"));
    let bench = env::var("DESKLINK_VIEW_BENCH").as_deref() == Ok("1");
    if bench {
        println!("cargo:rerun-if-changed=scripts/bench/windows/view-marker.h");
    }
    for name in ["decode", "draw"] {
        let path = format!("client/windows/{name}.c");
        let obj = dir.join(format!("{name}.o"));
        println!("cargo:rerun-if-changed={path}");
        let mut compile = Command::new(cc);
        if bench {
            compile.args(["-DDL_VIEW_BENCH", "-Iscripts/bench/windows"]);
        }
        assert!(compile
            .args(["-O3", "-std=gnu11", "-Wall", "-Wextra", "-I"])
            .arg(dir)
            .arg("-I")
            .arg(&av)
            .arg("-c")
            .arg(path)
            .arg("-o")
            .arg(&obj)
            .status()
            .expect("compile Windows video")
            .success());
        library.arg(obj);
    }
    assert!(library.status().expect("archive Windows video").success());
    println!("cargo:rustc-link-lib=static=win_view");
    for lib in ["avcodec", "avutil"] {
        println!(
            "cargo:rustc-link-search=native={}",
            av.join(format!("lib{lib}")).display()
        );
        println!("cargo:rustc-link-lib=static={lib}");
    }
    println!("cargo:rustc-link-lib=d3dcompiler_47");
    println!("cargo:rustc-link-lib=dwmapi");
    println!("cargo:rustc-cfg=win_d3d11");
    println!("cargo:rerun-if-env-changed=DESKLINK_VIEW_BENCH");
    if bench {
        let path = "scripts/bench/windows/view-sample.c";
        println!("cargo:rerun-if-changed={path}");
        let obj = dir.join("view-sample.o");
        assert!(Command::new(cc)
            .args([
                "-O3",
                "-std=gnu11",
                "-Wall",
                "-Ihost/portable",
                "-c",
                path,
                "-o"
            ])
            .arg(&obj)
            .status()
            .unwrap()
            .success());
        assert!(Command::new(ar)
            .arg("crs")
            .arg(dir.join("libview_sample.a"))
            .arg(obj)
            .status()
            .unwrap()
            .success());
        println!("cargo:rustc-link-lib=static=view_sample");
        println!("cargo:rustc-cfg=win_view_bench");
    }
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
