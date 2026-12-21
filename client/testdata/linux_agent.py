"""Exercise the actual stdio endpoint with two disposable X servers."""
import base64
import json
import os
from pathlib import Path
import subprocess
import sys
import time
from PyQt6.QtGui import QImage
from Xlib import X, display

assert os.environ["DESKLINK_SHARE_TEST"] == "1"
assert os.environ["DISPLAY"] == ":186"
assert Path.home().name.startswith("desklink-test.")
d = display.Display()
root = d.screen().root
win = root.create_window(0, 0, 1280, 720, 0, d.screen().root_depth, X.InputOutput,
                         X.CopyFromParent, background_pixel=0x1030C0,
                         event_mask=X.ButtonPressMask | X.ButtonReleaseMask | X.KeyPressMask)
win.map()
win.set_input_focus(X.RevertToParent, X.CurrentTime)
win.fill_rectangle(win.create_gc(foreground=0xE02030), 0, 0, 640, 360)
d.sync()
os.environ["DESKLINK_TEST_AUTH"] = os.environ["XAUTHORITY"]
mode = sys.argv[1]
with subprocess.Popen(["xvfb-run", "-n", "187", "-s",
                       "-screen 0 1280x800x24 -nolisten tcp -noreset",
                       os.environ["DESKLINK_VIEWER"], mode, "--host", "127.0.0.1"],
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as p:
    def request(method, **params):
        p.stdin.write(json.dumps(dict(jsonrpc="2.0", id=1, method=method, params=params)) + "\n")
        p.stdin.flush()
        return json.loads(p.stdout.readline())["result"]

    def tool(name, **arguments):
        return request("tools/call", name=name, arguments=arguments)

    def observe(**kwargs):
        result = tool("observe", **kwargs)
        assert not result.get("isError"), result.get("content", [{}])[0].get("text")
        meta, png = result["content"]
        info = json.loads(meta["text"])
        img = QImage.fromData(base64.b64decode(png["data"]))
        assert [img.width(), img.height()] == info["image"]
        assert info["remote"] == [1280, 720]
        return info, img

    assert request("initialize", protocolVersion="2025-11-25")["serverInfo"]["name"] == "desklink"
    p.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
    assert len(request("tools/list")["tools"]) == (2 if mode == "--mcp-control" else 1)
    info, img = observe(max_edge=640)
    assert img.pixelColor(80, 50).red() > 180
    assert img.pixelColor(560, 300).blue() > 140
    vw, vh = info["viewport"]
    meta, crop = observe(crop=dict(x=vw//2, y=vh//2, width=180, height=100))
    assert crop.pixelColor(70, 40).blue() > 140
    assert tool("act", snapshot=info["snapshot"], action="click", x=1, y=1)["isError"]
    action = dict(snapshot=meta["snapshot"], action="click", x=90, y=50)
    assert tool("act", **action).get("isError", False) == (mode == "--mcp")
    assert tool("act", **action)["isError"]
    if mode == "--mcp-control":
        meta, _ = observe()
        assert not tool("act", action="key", keys=["t"], snapshot=meta["snapshot"]).get("isError")
    time.sleep(.15)
    d.sync()
    events = [d.next_event() for _ in range(d.pending_events())]
    presses = [(e.event_x, e.event_y) for e in events if e.type == X.ButtonPress]
    if mode == "--mcp-control":
        assert len(presses) == 1, presses
        x, y = presses[0]
        assert abs(x - (vw//2+90)*1279/(vw-1)) <= 1
        assert abs(y - (vh//2+50)*719/(vh-1)) <= 1
        assert [e.detail for e in events if e.type == X.KeyPress] == [28]
    else:
        assert not presses
    p.stdin.close()
    assert p.wait(timeout=6) == 0
    print("MCP OK", mode, info["viewport"], presses)
