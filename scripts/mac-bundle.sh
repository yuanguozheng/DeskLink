#!/bin/bash
# 仅传输由构建生成的两份 Mach-O 和 Info.plist，不上传本地配置。
set -euo pipefail
cd "$(dirname "$0")/.."
out=dist/DeskLink
python3 scripts/bundle-ffmpeg.py mac "$out"
inputs=(DeskLink.app/Contents/{Info.plist,MacOS/DeskLink,MacOS/ffmpeg})
if [[ "$(uname -s)" == Darwin ]]; then
    (cd "$out" && bash ../../scripts/sign-macos.sh)
else
    remote=(ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=6 -- "${DESKLINK_BUILD_MAC:?}")
    stage=$("${remote[@]}" 'mktemp -d /tmp/desklink-media.XXXXXXXX')
    [[ "$stage" =~ ^/tmp/desklink-media\.[a-zA-Z0-9]{8}$ ]]
    trap '"${remote[@]}" "rm -rf -- $stage" || true' EXIT
    tar -C "$out" -cf - "${inputs[@]}" | "${remote[@]}" "cd $stage && tar xf -"
    "${remote[@]}" "cd $stage && bash -s" <scripts/sign-macos.sh
    "${remote[@]}" "cd $stage && COPYFILE_DISABLE=1 tar cf - DeskLink.app/Contents/MacOS/DeskLink DeskLink.app/Contents/MacOS/ffmpeg DeskLink.app/Contents/_CodeSignature/CodeResources" | tar -C "$out" -xf -
fi
