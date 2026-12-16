#!/bin/bash
# 在 Mac 临时目录签名解包后的应用，避免修改构建目录。仅做本地签名，不申请公证。
set -eu
test "$(uname -s)" = Darwin
test -f DeskLink/DeskLink.app/Contents/MacOS/DeskLink
test "$(lipo -archs DeskLink/DeskLink.app/Contents/MacOS/DeskLink)" = arm64
codesign --force --sign - --timestamp=none DeskLink/DeskLink.app
codesign --verify --strict --all-architectures --verbose=2 DeskLink/DeskLink.app
ditto -c -k --norsrc --keepParent DeskLink DeskLink-signed.zip
