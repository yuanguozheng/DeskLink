"""End-to-end viewer test, two disposable X servers. Never use a real clipboard."""
import os
import subprocess
import sys
import time
from pathlib import Path
from Xlib import X, display, protocol
from Xlib.ext import xtest
from PyQt6.QtWidgets import QApplication
from PyQt6.QtGui import QImage

host = len(sys.argv) == 1
assert os.environ["DESKLINK_SHARE_TEST"] == "1"
assert os.environ["DISPLAY"] == (":186" if host else ":187")
assert Path.home().name.startswith("desklink-test.")
app = QApplication(["test"])
clip = app.clipboard()
d = display.Display()
root = d.screen().root


def wait_for(check, reason, seconds=8):
    start = time.monotonic()
    while time.monotonic() - start < seconds:
        app.processEvents()
        if check():
            return
        time.sleep(.02)
    raise AssertionError(reason)


def test_host():
    win = root.create_window(0, 0, 1280, 720, 0, d.screen().root_depth, X.InputOutput,
                             X.CopyFromParent, background_pixel=0x2080C0,
                             event_mask=X.KeyPressMask | X.KeyReleaseMask |
                             X.ButtonPressMask | X.ButtonReleaseMask)
    win.map()
    win.set_input_focus(X.RevertToParent, X.CurrentTime)
    d.sync()
    os.environ["DESKLINK_TEST_AUTH"] = os.environ["XAUTHORITY"]
    with subprocess.Popen(["xvfb-run", "-n", "187", "-s",
                           "-screen 0 1280x800x24 -nolisten tcp -noreset",
                           sys.executable, __file__, "client"]) as child:
        wait_for(lambda: clip.text() == "DeskLink 发送", "text upload", 14)
        clip.setText("DeskLink 收到")
        wait_for(lambda: clip.image().size().width() == 64, "PNG upload")
        assert clip.image().pixel(0, 0) == 0xff112233
        image = QImage(32, 24, QImage.Format.Format_RGB32)
        image.fill(0xff445566)
        clip.setImage(image)
        wait_for(lambda: child.poll() is not None, "viewer shutdown", 12)
        assert child.returncode == 0
    events = [d.next_event() for _ in range(d.pending_events())]
    pairs = [(e.type, e.detail) for e in events if e.type in (2, 3, 4, 5)]
    assert pairs == [(2, 28), (3, 28), (2, 23), (3, 23), (4, 1), (5, 1)], pairs
    print("Linux viewer: T, Tab, mouse, text and PNG in both directions OK")


def test_client():
    with subprocess.Popen([os.environ["DESKLINK_VIEWER"], "--host", "127.0.0.1", "keep"]) as viewer:
        try:
            found = []
            def ready():
                assert viewer.poll() is None
                for w in root.query_tree().children:
                    title = w.get_full_property(d.intern_atom("_NET_WM_NAME"), X.AnyPropertyType)
                    if title and b"fps" in title.value:
                        found.append(w)
                        return True
                return False
            wait_for(ready, "no submitted frames")
            win = found[0]
            win.set_input_focus(X.RevertToParent, X.CurrentTime)
            d.sync()
            for code in (28, 23):
                xtest.fake_input(d, X.KeyPress, code)
                xtest.fake_input(d, X.KeyRelease, code)
            xtest.fake_input(d, X.MotionNotify, x=500, y=350)
            xtest.fake_input(d, X.ButtonPress, 1)
            xtest.fake_input(d, X.ButtonRelease, 1)
            d.sync()
            time.sleep(.4)
            clip.setText("DeskLink 发送")
            wait_for(lambda: clip.text() == "DeskLink 收到", "text download")
            image = QImage(64, 48, QImage.Format.Format_RGB32)
            image.fill(0xff112233)
            clip.setImage(image)
            wait_for(lambda: clip.image().size().width() == 32, "PNG download")
            assert clip.image().pixel(0, 0) == 0xff445566
            win.send_event(protocol.event.ClientMessage(window=win,
                           client_type=d.intern_atom("WM_PROTOCOLS"),
                           data=(32,[d.intern_atom("WM_DELETE_WINDOW"),0,0,0,0])))
            d.flush()
            assert viewer.wait(timeout=4) == 0
        finally:
            if viewer.poll() is None:
                viewer.terminate()


if host:
    test_host()
else:
    test_client()
