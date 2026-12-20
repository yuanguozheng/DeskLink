"""仅携带本程序加载的 Qt、ICU 和媒体库。显卡驱动和 libc 保持与系统一致。"""
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

dest = Path(sys.argv[1]).resolve()
runtime = dest / "runtime"
system = Path("/usr/lib/x86_64-linux-gnu")
qt = system / "qt6/plugins"
ff = Path("dist/media-cache/linux")
plugins = [
    "platforms/libqxcb.so", "platforms/libqwayland.so",
    "xcbglintegrations/libqxcb-egl-integration.so",
    "xcbglintegrations/libqxcb-glx-integration.so",
    "wayland-shell-integration/libxdg-shell.so",
    "wayland-graphics-integration-client/libqt-plugin-wayland-egl.so",
    "wayland-decoration-client/libbradient.so",
    "platforminputcontexts/libcomposeplatforminputcontextplugin.so",
    "platforminputcontexts/libibusplatforminputcontextplugin.so",
]
clean = dict(os.environ, LC_ALL="C")
clean.pop("LD_LIBRARY_PATH", None)


def inspect(path):
    text = subprocess.check_output(["ldd", path], text=True, env=clean)
    if "not found" in text:
        raise SystemExit(f"{path}: {text}")
    return dict(re.findall(r"^\s*(\S+) => (/\S+) ", text, re.M))


def bundled(name):
    return name.startswith(("libQt6", "libicu", "libx264.so."))


# 使用空目录组装，旧版或用户放入的插件不能混进新包。
with TemporaryDirectory(dir=dest) as temp:
    root = Path(temp)
    lib = root / "lib"
    notices = root / "licenses"
    lib.mkdir()
    notices.mkdir()
    files = {}
    for name in plugins:
        path = root / "plugins" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        files[qt / name] = path
    for soname in ["libavcodec.so.62", "libavutil.so.60"]:
        shutil.copy2(ff / "lib" / soname, lib / soname)
    for path in [dest / "desklink", lib / "libavcodec.so.62", *list(files)]:
        for name, src in inspect(path).items():
            if bundled(name):
                files[system / name] = lib / name
    for src, dst in files.items():
        shutil.copy2(src, dst)
    owners = subprocess.check_output(["dpkg-query", "-S", *files], text=True, env=clean)
    packages = sorted({line.split(": ", 1)[0] for line in owners.splitlines()})
    for pkg in packages:
        base = pkg.split(":")[0]
        shutil.copyfile(Path("/usr/share/doc") / base / "copyright", notices / (base + ".txt"))
    versions = subprocess.check_output(
        ["dpkg-query", "-W", "-f=${Package} ${Version} ${source:Package} ${source:Version}\\n", *packages],
        text=True, env=clean)
    (notices / "components.txt").write_text(
        "FFmpeg 8.0.1 https://ffmpeg.org/releases/ffmpeg-8.0.1.tar.xz\n"
        "Build: scripts/linux-codecs.sh\n"
        "Ubuntu packages (binary, version, source, source version):\n" + versions)
    shutil.copyfile(ff / "src/COPYING.GPLv2", notices / "FFmpeg-GPL-2.txt")
    for license_name in ["LGPL-2.1", "LGPL-3"]:
        shutil.copyfile(Path("/usr/share/common-licenses") / license_name, notices / license_name)
    for name in ("lib", "plugins", "licenses"):
        if (runtime / name).exists():
            shutil.rmtree(runtime / name)
        (root / name).rename(runtime / name)

(dest / "qt.conf").write_text("[Paths]\nPrefix=runtime\nPlugins=plugins\n")
for path in (dest / "desklink", runtime / "desklink-grab"):
    libs = inspect(path)
    for name, src in libs.items():
        if bundled(name) or name.startswith(("libavcodec.", "libavutil.")):
            if Path(src).resolve().parent != runtime / "lib":
                raise SystemExit(f"{path} 未加载包内库 {name}: {src}")
    print(path.name, "private runtime OK")
