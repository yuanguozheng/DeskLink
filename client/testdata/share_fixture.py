"""只用于隔离显示器上的端到端验证。"""
import os, sys, time
if os.environ.get("DISPLAY") != ":186" or os.environ.get("DESKLINK_SHARE_TEST") != "1":
    raise SystemExit("isolated test only")
from PyQt6.QtWidgets import QApplication, QTextEdit
from PyQt6.QtCore import QTimer

if sys.argv[1] == "pointer":
    import ctypes as c
    x = c.CDLL("libX11.so.6")
    x.XOpenDisplay.restype = c.c_void_p
    x.XDefaultRootWindow.restype = c.c_ulong
    d = c.c_void_p(x.XOpenDisplay(b":186"))
    assert d
    win = c.c_ulong(x.XDefaultRootWindow(d))
    root, child = c.c_ulong(), c.c_ulong()
    rx, ry, wx, wy, mask = (c.c_int() for _ in range(5))
    for _ in range(50):
        if x.XQueryPointer(d, win, *(c.byref(v) for v in (root, child, rx, ry, wx, wy, mask))):
            if (rx.value, ry.value) == (1279, 0) and not mask.value & 256:
                sys.exit(0)
        time.sleep(.02)
    sys.exit(1)

if sys.argv[1] == "choose":
    from Xlib import X, display, error
    from Xlib.ext import xtest
    d = display.Display(":186")
    for _ in range(80):
        wins = []
        for w in d.screen().root.query_tree().children:
            try:
                if w.get_attributes().map_state == X.IsViewable and any(
                    "desklink" in i.lower() for i in w.get_wm_class() or ()
                ):
                    wins.append(w)
            except error.BadWindow:
                # 文件对话框刚关闭时，枚举到的窗口可能已经销毁。
                continue
        if wins:
            break
        time.sleep(.06)
    if not wins:
        sys.exit(2)
    window = wins[-1]
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    d.sync()
    time.sleep(.3)
    def key(code):
        xtest.fake_input(d, X.KeyPress, code)
        xtest.fake_input(d, X.KeyRelease, code)
    if sys.argv[2]=="cancel":
        key(9)
    else:
        for ch in sys.argv[2]:
            if ch.isupper(): xtest.fake_input(d, X.KeyPress, 50)
            key(d.keysym_to_keycode(ord(ch.lower())))
            if ch.isupper(): xtest.fake_input(d, X.KeyRelease, 50)
        d.sync()
        time.sleep(.2)
        key(36)
    d.sync()
else:
    app = QApplication([])
    edit = QTextEdit()
    if sys.argv[1] == "typing":
        expected = ("1234567890-=qwertyuiop[]asdfghjkl;'zxcvbnm,./`\\ "
                    "!@#$%^&*()_+QWERTYUIOP{}ASDFGHJKL:\"ZXCVBNM<>?~| ")
    else:
        expected = "粘贴验证 456"
        edit.setPlainText("远端选中 123")
        edit.selectAll()
    edit.show()
    app.processEvents()
    import ctypes as c
    x = c.CDLL("libX11.so.6")
    x.XOpenDisplay.restype = c.c_void_p
    display = c.c_void_p(x.XOpenDisplay(b":186"))
    assert display
    x.XSetInputFocus(display, c.c_ulong(int(edit.winId())), 2, 0)
    x.XSync(display, 0)
    print("ready",flush=True)
    edit.textChanged.connect(lambda:app.exit(0) if edit.toPlainText()==expected else None)
    QTimer.singleShot(8000,lambda:app.exit(5))
    sys.exit(app.exec())
