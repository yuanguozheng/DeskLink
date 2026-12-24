#!/bin/bash
# Use a private X server, temporary user unit and real pidfd signalling.
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
test ! -e /tmp/.X11-unix/X187
lab=$(mktemp -d /tmp/desklink-claim.XXXXXXXX)
unit=${lab##*/}
function clean_takeover_test() {
    systemctl --user stop "$unit.service" >/dev/null 2>&1 || :
    rm -r -- "$lab"
}
trap clean_takeover_test EXIT
cp dist/linux/desklink-{media,share,grab,video-session,live} "$lab/"
sed -i "s/x870-orientation/$unit/g" "$lab/desklink-live" "$lab/desklink-video-session"
sed -i 's@/usr/bin/systemd-run\x27,@/usr/bin/systemd-run\x27,"--setenv=DISPLAY=:187","--setenv=XAUTHORITY="+os.environ["XAUTHORITY"],"--setenv=DBUS_SESSION_BUS_ADDRESS=unix:path=/dev/null","--setenv=HOME="+str(BASE),@' "$lab/desklink-video-session"
grep -q -- '--setenv=DISPLAY=:187' "$lab/desklink-video-session"
if grep -q x870-orientation "$lab/desklink-video-session" "$lab/desklink-live"; then exit 1; fi
cat >"$lab/ssh" <<'SH'
#!/bin/bash
set -eu
cd "${0%/*}"
export SSH_CONNECTION="192.0.2.14 3333 192.0.2.5 22"
exec ./desklink-video-session open "${@: -2:1}" 49215
SH
chmod 700 "$lab/ssh"
export DESKLINK_SSH="$lab/ssh" DESKLINK_TEST_UNIT="$unit"
unset DESKLINK_UI_PROBE X870_UI_PROBE
timeout 45 xvfb-run -n 187 -s '-screen 0 1280x720x24 -extension GLX -extension DRI2 -extension DRI3 -nolisten tcp -noreset' cargo test --locked --test takeover -- --ignored --nocapture
