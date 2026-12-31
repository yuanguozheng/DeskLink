#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
if [[ "${1:-}" == --direct6 ]]; then
    export DESKLINK_TEST_IPV6=1
    set -- --direct
fi
test ! -e /tmp/.X11-unix/X186
lab=$(mktemp -d /var/tmp/desklink-test.XXXXXXXX)
trap 'rm -r -- "$lab"' EXIT
if [[ "${1:-}" == --direct ]]; then
    cp dist/linux-client/DeskLink/runtime/desklink-{live,video-session,share} "$lab/"
else
    cp dist/linux/desklink-{media,share,grab,video-session,live} "$lab/"
fi
sed -i 's|^RUNTIME = .*|RUNTIME = Path(os.environ["HOME"])|' "$lab/desklink-live"
mkdir "$lab/x870-orientation"
# Simulate only the user's file selection, using the same isolated home on both sides.
mv "$lab/desklink-share" "$lab/share-qt"
cat >"$lab/desklink-share" <<'SH'
#!/bin/bash
if [[ "$1" == choose ]]; then
    printf '["%s/upload.bin"]\n' "$HOME"
    exit 0
fi
exec "$HOME/share-qt" "$@"
SH
chmod 700 "$lab/desklink-share"
cat >"$lab/ssh" <<'SH'
#!/bin/bash
set -eu
cd "$HOME"
if [[ -n "${DESKLINK_TEST_AUTH:-}" ]]; then
    export DISPLAY=:186 XAUTHORITY="$DESKLINK_TEST_AUTH"
fi
if [[ "${@: -2:1}" == files ]]; then exec ./desklink-media files "${@: -1}";fi
t=${@: -2:1}
exec ./desklink-media "$HOME/x870-orientation/$t.sock" "$t" 49215
SH
chmod 700 "$lab/ssh"
if [[ "${1:-}" == --high-refresh ]]; then
    # Xvfb has no physical refresh. Only substitute the mode query in this lab.
    cat >"$lab/xrandr" <<'SH'
#!/bin/bash
if [[ "$*" == "--current" ]]; then echo '  1280x720  120.00*+'; exit 0; fi
exec /usr/bin/xrandr "$@"
SH
    chmod 700 "$lab/xrandr"
    export PATH="$lab:$PATH" DESKLINK_TEST_HIGH_REFRESH=1
fi
export DESKLINK_SHARE_TEST=1 DESKLINK_SSH="$lab/ssh"
if [[ "${1:-}" != --direct ]];then export DBUS_SESSION_BUS_ADDRESS="unix:path=$lab/no-bus";fi
if [[ "${1:-}" == --viewer || "${1:-}" == --mcp || "${1:-}" == --mcp-control ]]; then
    test ! -e /tmp/.X11-unix/X187
    export QT_QPA_PLATFORM=xcb QT_IM_MODULE=compose QT_SCREEN_SCALE_FACTORS=1
    export DESKLINK_VIEWER="$PWD/dist/linux-client/DeskLink/desklink"
    if [[ "$1" != --viewer ]]; then
        HOME="$lab" timeout 40 xvfb-run -n 186 -s "-screen 0 1280x720x24 -nolisten tcp -noreset" /usr/bin/python3 client/testdata/linux_agent.py "$1"
        exit $?
    fi
    HOME="$lab" timeout 40 xvfb-run -n 186 -s '-screen 0 1280x720x24 -nolisten tcp -noreset' /usr/bin/python3 client/testdata/linux_viewer.py
    exit
fi
if [[ "${1:-}" == --direct ]]; then
    # 使用临时设备身份和回环地址，只替换隔离桌面的 systemd 启动步骤。
    unset DESKLINK_SSH
    # 隔离真实用户的密钥环、会话总线及设备授权。
    unset SSH_AUTH_SOCK GNOME_KEYRING_CONTROL
    if [[ -z "${DESKLINK_TEST_KEYRING:-}" ]];then
        export DESKLINK_TEST_KEYRING=1
        /usr/bin/dbus-run-session -- bash "$0" --direct
        exit
    fi
    export XDG_RUNTIME_DIR="$lab/run" XDG_DATA_HOME="$lab/data" XDG_CONFIG_HOME="$lab/config"
    mkdir -m700 "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"
    printf 'temporary' | HOME="$lab" /usr/bin/gnome-keyring-daemon --unlock --components=secrets >/dev/null
    HOME="$lab" /usr/bin/gnome-keyring-daemon --start --components=secrets >/dev/null
    cp dist/linux-client/DeskLink/desklink "$lab/desklink"
    mkdir "$lab/runtime"
    cp -r dist/linux-client/DeskLink/runtime/lib "$lab/runtime/"
    cp dist/linux-client/DeskLink/runtime/desklink-grab "$lab"/desklink-{live,video-session,share} "$lab/runtime/"
    cp "$lab/share-qt" "$lab/runtime/"
    ln -s ../desklink "$lab/runtime/desklink-media"
    sed -i '/^if action=="open":/a\    os.execv(str(BASE/"desklink-media"),[str(BASE/"desklink-media"),str(socket),ticket,value])' "$lab/runtime/desklink-video-session"
    export DESKLINK_BIND=127.0.0.1
    if [[ "${DESKLINK_TEST_IPV6:-}" == 1 ]];then export DESKLINK_BIND=::1;fi
    export DESKLINK_TEST_ADDR=$(/usr/bin/python3 - "$lab" <<'PY'
import json, os, socket, sys
from pathlib import Path
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
k=X25519PrivateKey.generate()
pub=list(k.public_key().public_bytes_raw())
ip=os.environ['DESKLINK_BIND']
s=socket.socket(socket.AF_INET6 if ':' in ip else socket.AF_INET)
s.bind((ip,0))
port=s.getsockname()[1]
d=Path(sys.argv[1])/'.desklink'
d.mkdir()
(d/'devices.json').write_text(json.dumps({'secret':list(k.private_bytes_raw()),'clients':[pub],'hosts':{f'[{ip}]:{port}':pub}}))
print(f'[{ip}]:{port}' if ':' in ip else f'{ip}:{port}')
PY
)
    test -n "$DESKLINK_TEST_ADDR"
    export DESKLINK_TEST_SERVER="$lab/desklink"
fi
testbin=$(cargo test --locked --test isolated --no-run --message-format=json | python3 -c 'import json,sys;print([x["executable"] for x in map(json.loads,sys.stdin) if x.get("executable") and x["target"]["name"]=="isolated"][0])')
HOME="$lab" LIBGL_ALWAYS_SOFTWARE=1 timeout 40 xvfb-run -n 186 -s '-screen 0 1280x720x24 -extension GLX -extension DRI2 -extension DRI3 -nolisten tcp -noreset' "$testbin" --ignored --show-output
