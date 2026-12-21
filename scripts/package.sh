#!/bin/bash
# 以 Git 跟踪的文件为准，保留本地源码修改，排除构建缓存、旧签名和本机配置。
set -euo pipefail
cd "$(dirname "$0")/.."
if grep -Eq '^[[:space:]]*[^#[:space:]]' client/macos/desklink-hosts.txt; then
    echo '地址模板里有主机配置。请把个人地址放在解压后的客户端目录里。' >&2
    exit 1
fi
mkdir -p dist
stage=$(mktemp -d dist/package.XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT
mkdir "$stage/src"
git ls-files -z | tar -cf - --null -T - | tar -xf - -C "$stage/src"
(
    cd "$stage/src"
    zip -qr ../desklink-source.zip .
    mkdir -p DeskLink/DeskLink.app/Contents
    cp client/macos/DeskLink.app/Contents/Info.plist DeskLink/DeskLink.app/Contents/
    cp docs/direct.md docs/ai.md DeskLink/
    install -m 644 LICENSE NOTICE ThirdPartyNotices.txt DeskLink/
)
install -Dm755 dist/DeskLink/DeskLink.app/Contents/MacOS/DeskLink "$stage/src/DeskLink/DeskLink.app/Contents/MacOS/DeskLink"
install -Dm755 dist/DeskLink/DeskLink.app/Contents/MacOS/ffmpeg "$stage/src/DeskLink/DeskLink.app/Contents/MacOS/ffmpeg"
install -Dm644 dist/DeskLink/DeskLink.app/Contents/_CodeSignature/CodeResources "$stage/src/DeskLink/DeskLink.app/Contents/_CodeSignature/CodeResources"
install -m644 dist/DeskLink/FFmpeg.txt "$stage/src/DeskLink/"
(
    cd "$stage/src"
    zip -qr ../DeskLink.zip DeskLink
    unzip -tq ../DeskLink.zip
    unzip -tq ../desklink-source.zip
)
mv "$stage/DeskLink.zip" "$stage/desklink-source.zip" dist/
