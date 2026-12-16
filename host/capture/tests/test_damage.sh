#!/bin/bash
# 只在临时软件 X 服务器中制造通知和读屏交错。
set -eu
cd "$(dirname "$0")"
umask 077
ulimit -c 0
base=${DESKLINK_DEV_ROOT:-/usr}
dir=$(mktemp -d)
trap 'rm -f "$dir/damage"; rmdir "$dir"' EXIT
g++ -I.. -std=c++17 -Wall -Wextra -Werror -O2 -I"$base/include" \
    desktop_damage_test.cc -lX11 -l:libXdamage.so.1 -o "$dir/damage"
unset DISPLAY XAUTHORITY
LIBGL_ALWAYS_SOFTWARE=1 timeout -k 1 15 xvfb-run -a \
  -s '-screen 0 317x181x24 -extension GLX -extension DRI2 -extension DRI3 -nolisten tcp -noreset' \
  "$dir/damage" --isolated-xvfb
