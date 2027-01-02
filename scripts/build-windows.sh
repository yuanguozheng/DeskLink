#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
target=${WINDOWS_TARGET:-x86_64-pc-windows-gnu}
video=()
if [[ "$target" == x86_64-pc-windows-gnu ]]; then
    bash third_party/ffmpeg/windows.sh --prepare
    video=(--features windows-video)
fi
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build" cargo build --locked --release --target "$target" "${video[@]}" --bin desklink
dir=dist/windows/DeskLink
mkdir -p "$dir"
install -m 755 "${CARGO_TARGET_DIR:-target}/$target/release/desklink.exe" "$dir/DeskLink.exe"
install -m 644 scripts/windows-service.ps1 scripts/windows-display.ps1 docs/direct.md docs/ai.md LICENSE NOTICE ThirdPartyNotices.txt docs/windows.md docs/windows-performance.md docs/windows-mac-performance.md "$dir/"
install -m 644 third_party/x264/COPYING "$dir/x264-COPYING"
if (( ${#video[@]} )); then
    install -m 644 dist/media-cache/windows-ffmpeg-LGPL "$dir/FFmpeg-LGPL"
fi
python3 scripts/bundle-ffmpeg.py win "$dir"
python3 scripts/bundle-display-driver.py "$dir"
python3 - "$target" <<'PY'
import sys
from zipfile import ZipFile,ZIP_DEFLATED
from pathlib import Path
with ZipFile('dist/DeskLink-Windows.zip','w',ZIP_DEFLATED) as z:
    if sys.argv[1] == 'x86_64-pc-windows-gnu':
        z.write('dist/windows/DeskLink/FFmpeg-LGPL','DeskLink/FFmpeg-LGPL')
    for name in ['DeskLink.exe','ffmpeg.exe','FFmpeg.txt','direct.md','ai.md','LICENSE','NOTICE','x264-COPYING','ThirdPartyNotices.txt','windows.md','windows-performance.md','windows-mac-performance.md','windows-service.ps1','windows-display.ps1','display-driver/driver.zip','display-driver/LICENSE','display-driver/README.md','display-driver/vdd_settings.xml']:
        p=Path('dist/windows/DeskLink')/name
        z.write(p,'DeskLink/'+name)
PY
