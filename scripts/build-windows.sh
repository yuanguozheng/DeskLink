#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
target=${WINDOWS_TARGET:-x86_64-pc-windows-gnu}
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build" cargo build --locked --release --target "$target" --bin desklink
dir=dist/windows/DeskLink
mkdir -p "$dir"
install -m 755 "${CARGO_TARGET_DIR:-target}/$target/release/desklink.exe" "$dir/DeskLink.exe"
install -m 644 client/windows/Install-FFmpeg.cmd docs/direct.md LICENSE NOTICE ThirdPartyNotices.txt docs/windows.md "$dir/"
# List the payload explicitly so local FFmpeg builds or user settings cannot leak.
python3 - <<'PY'
from zipfile import ZipFile,ZIP_DEFLATED
from pathlib import Path
with ZipFile('dist/DeskLink-Windows.zip','w',ZIP_DEFLATED) as z:
    for name in ['DeskLink.exe','Install-FFmpeg.cmd','direct.md','LICENSE','NOTICE','ThirdPartyNotices.txt','windows.md']:
        p=Path('dist/windows/DeskLink')/name
        data=p.read_bytes()
        if name.endswith('.cmd'): data=data.replace(b'\r\n',b'\n').replace(b'\n',b'\r\n')
        z.writestr('DeskLink/'+name,data)
PY
