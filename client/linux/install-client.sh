#!/bin/bash
# User-local installation. Keep server binaries and existing connection settings.
set -euo pipefail
cd "$(dirname "$0")"
base="$HOME/.local/opt/desklink-client"
bin="$HOME/.local/bin/desklink"
applications="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
if [[ ( -e "$bin" || -L "$bin" ) && "$(readlink "$bin" || true)" != "$base/desklink" ]]; then
    echo "$bin 已存在，请直接在解压目录运行 ./desklink。" >&2
    exit 1
fi
if ! ldd ./desklink | LC_ALL=C grep -F 'libQt6Widgets' >/dev/null || LC_ALL=C ldd ./desklink | grep -F 'not found'; then
    echo "请先按 linux.md 安装运行库。" >&2
    exit 1
fi
install -d -m 700 "$base"
mkdir -p "$HOME/.local/bin" "$applications"
if [[ "$PWD" != "$base" ]]; then
    install -m 755 desklink "$base/desklink.new"
    install -m 644 qt.conf LICENSE NOTICE ThirdPartyNotices.txt linux.md "$base/"
    install -d -m 700 "$base/runtime"
    install -m 755 runtime/desklink-{grab,share,live,video-session} "$base/runtime/"
    cp -a --remove-destination runtime/{lib,plugins,licenses} "$base/runtime/"
    ln -sfn ../desklink "$base/runtime/desklink-media"
    install -m 644 direct.md ai.md libyuv-LICENSE x265-COPYING "$base/"
    mv -f "$base/desklink.new" "$base/desklink"
fi
ln -sfn "$base/desklink" "$bin"
cat > "$applications/desklink.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=DeskLink
Comment=连接远程桌面
Icon=preferences-desktop-remote-desktop
Exec="$base/desklink"
Terminal=true
Categories=Network;RemoteAccess;
DESKTOP
echo "已安装 $bin"
