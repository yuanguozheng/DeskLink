#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
target=${WINDOWS_TARGET:-x86_64-pc-windows-gnu}
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build" cargo build --locked --release --target "$target" --bin desklink
dir=dist/windows/DeskLink
mkdir -p "$dir"
install -m 755 "${CARGO_TARGET_DIR:-target}/$target/release/desklink.exe" "$dir/DeskLink.exe"
install -m 644 docs/direct.md docs/ai.md LICENSE NOTICE ThirdPartyNotices.txt docs/windows.md "$dir/"
python3 scripts/bundle-ffmpeg.py win "$dir"
python3 - <<'PY'
from zipfile import ZipFile,ZIP_DEFLATED
from pathlib import Path
with ZipFile('dist/DeskLink-Windows.zip','w',ZIP_DEFLATED) as z:
    for name in ['DeskLink.exe','ffmpeg.exe','FFmpeg.txt','direct.md','ai.md','LICENSE','NOTICE','ThirdPartyNotices.txt','windows.md']:
        p=Path('dist/windows/DeskLink')/name
        z.write(p,'DeskLink/'+name)
PY
