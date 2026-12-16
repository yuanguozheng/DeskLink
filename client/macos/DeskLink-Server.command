#!/bin/zsh
set -eu
cd "${0:A:h}"
export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
if [[ "$PWD" != "$HOME/DeskLink" ]]; then
    print "作为主机时请将解压后的 DeskLink 目录放在 ~/DeskLink，再启动此脚本。"
    exit 1
fi
exec ./DeskLink.app/Contents/MacOS/DeskLink --server
