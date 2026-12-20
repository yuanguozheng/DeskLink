"""按发行平台校验并提取独立 FFmpeg，禁止打包 PATH 上的任意程序。"""
from pathlib import Path
from zipfile import ZipFile
import hashlib
import subprocess
import sys

packages = {
    "win": (
        "win_amd64",
        "d9/07/73b19acba7237928a8199c5526d9370b842bf51db457c4cbe835d7d2b9cd",
        "c5d528e1daa9c17c71d7a600c31e1a0983ca739a20dd014159b2b7431b0b1ea7",
        "ffmpeg.exe",
    ),
    "mac": (
        "macosx_12_0_arm64",
        "dc/4d/6dd3d55215c69761ffcdd5042ac761cc8b70f2777f363e0e7850336523d0",
        "113f7c0b6ea4bbc67005ddb0d8b63ed27a35b01c13c79ea9c459442f627aa4f3",
        "DeskLink.app/Contents/MacOS/ffmpeg",
    ),
}
platform, folder = sys.argv[1:]
arch, location, expected, name = packages[platform]
url = f"https://files.pythonhosted.org/packages/{location}/imageio_ffmpeg-0.8.2-py3-none-{arch}.whl"
cache = Path("dist/media-cache") / (platform + ".whl")
cache.parent.mkdir(parents=True, exist_ok=True)
if not cache.exists():
    pending = cache.with_suffix(".download")
    subprocess.run(["curl", "--proto", "=https", "--retry", "3", "-fsSL", url,
                    "-o", str(pending)], check=True)
    if hashlib.sha256(pending.read_bytes()).hexdigest() != expected:
        raise SystemExit("FFmpeg 下载校验失败")
    pending.replace(cache)
if hashlib.sha256(cache.read_bytes()).hexdigest() != expected:
    raise SystemExit(f"{cache} 校验失败，拒绝生成安装包")
dest = Path(folder)
with ZipFile(cache) as archive:
    binary, = [s for s in archive.namelist() if s.startswith("imageio_ffmpeg/binaries/ffmpeg-")]
    data = archive.read(binary)
    license_text = archive.read("imageio_ffmpeg-0.8.2.dist-info/licenses/LICENSE")
# 构建时检查常用格式、采集输入和硬编接口，不能用缺少桌面采集能力的通用包替代。
required = ["libx264", "h264_metadata", "hevc_metadata"]
if platform == "win":
    required += ["gdigrab", "hevc_nvenc", "h264_nvenc", "hevc_qsv", "h264_qsv",
                 "hevc_amf", "h264_amf"]
else:
    required += ["avfoundation", "hevc_videotoolbox", "h264_videotoolbox"]
for item in required:
    if item.encode() not in data:
        raise SystemExit("FFmpeg 未发现 " + item)
exe = dest / name
exe.write_bytes(data)
exe.chmod(0o755)
(dest / "FFmpeg.txt").write_text(
    f"FFmpeg executable: {binary}\nSHA256 before any local signing: {hashlib.sha256(data).hexdigest()}\n"
    f"Source wheel: {url}\nWheel SHA256: {expected}\n"
    "FFmpeg: https://ffmpeg.org/  https://ffmpeg.org/legal.html\n"
    "Build recipes: https://github.com/imageio/imageio-ffmpeg\n"
    "Run ffmpeg -L and ffmpeg -buildconf for component licenses and configuration.\n"
    "See LICENSE for the GNU GPL v3 text.\n\n"
    "imageio-ffmpeg package license (separate from the FFmpeg executable):\n" +
    license_text.decode(), encoding="utf-8")
print("FFmpeg", binary, len(data))
