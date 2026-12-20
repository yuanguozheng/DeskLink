package org.desklink;

import android.app.*;
import android.content.*;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Bundle;
import android.text.InputType;
import android.view.*;
import android.widget.*;

import java.util.ArrayList;
import java.util.function.Consumer;

public final class Main extends Activity {
    private static final int BG = 0xff0b1421,
            PANEL = 0xff152335,
            MINT = 0xff69e3c8,
            INK = 0xfff2f7ff,
            MUTED = 0xffa7b9d0;
    private static final String[] SYSTEM = {"Linux", "Windows", "macOS"},
            PREFIX = {"", "win://", "mac://"};
    private FrameLayout root;
    private ScrollView form;
    private EditText address, port, user, password;
    private RadioGroup os;
    private CheckBox avc, tcp, sync;
    private TextView progress;
    TextView recovery;
    private Session picking;
    private Button key, deviceButton;
    private boolean deviceKey, generating;
    private TextView error;
    private Uri identity;
    private AlertDialog dialog;
    SharedPreferences prefs;
    Session session;
    Screen screen;
    Viewport viewport;
    TextView status;

    int dp(int n) {
        return Math.round(n * getResources().getDisplayMetrics().density);
    }

    private GradientDrawable shape(int fill) {
        GradientDrawable g = new GradientDrawable();
        g.setColor(fill);
        g.setCornerRadius(dp(13));
        return g;
    }

    private LinearLayout column() {
        LinearLayout l = new LinearLayout(this);
        l.setOrientation(LinearLayout.VERTICAL);
        return l;
    }

    private TextView label(String title, int size, int color) {
        TextView t = new TextView(this);
        t.setText(title);
        t.setTextSize(size);
        t.setTextColor(color);
        return t;
    }

    private EditText field(String hint, String value, int type) {
        EditText e = new EditText(this);
        e.setHint(hint);
        e.setHintTextColor(MUTED);
        e.setTextColor(INK);
        e.setTextSize(16);
        e.setSingleLine();
        e.setInputType(type);
        e.setBackground(shape(PANEL));
        e.setPadding(dp(15), 0, dp(15), 0);
        e.setText(value);
        e.setMinHeight(dp(51));
        return e;
    }

    private Button button(String text, boolean primary, Runnable task) {
        Button b = new Button(this);
        b.setAllCaps(false);
        b.setText(text);
        b.setTextSize(primary ? 17 : 14);
        b.setTextColor(primary ? BG : MINT);
        b.setBackground(shape(primary ? MINT : PANEL));
        b.setMinHeight(dp(48));
        b.setMinimumWidth(0);
        b.setMinWidth(0);
        b.setPadding(dp(15), 0, dp(15), 0);
        b.setOnClickListener(v -> task.run());
        return b;
    }

    private void add(LinearLayout box, View view, int margin) {
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(-1, -2);
        p.topMargin = dp(margin);
        box.addView(view, p);
    }

    private void row(LinearLayout box, View v, float weight, int gap) {
        LinearLayout.LayoutParams p =
                new LinearLayout.LayoutParams(weight == 0 ? -2 : 0, -2, weight);
        p.leftMargin = dp(gap);
        box.addView(v, p);
    }

    @Override
    public void onCreate(Bundle state) {
        super.onCreate(state);
        root = new FrameLayout(this);
        root.setBackgroundColor(BG);
        root.setOnApplyWindowInsetsListener(
                (v, i) -> {
                    v.setPadding(
                            i.getSystemWindowInsetLeft(),
                            i.getSystemWindowInsetTop(),
                            i.getSystemWindowInsetRight(),
                            i.getSystemWindowInsetBottom());
                    return i;
                });
        setContentView(root);
        prefs = getSharedPreferences("desklink", MODE_PRIVATE);
        form = new ScrollView(this);
        LinearLayout box = column();
        box.setPadding(dp(24), dp(24), dp(24), dp(32));
        LinearLayout header = new LinearLayout(this);
        ImageView icon = new ImageView(this);
        icon.setImageDrawable(getApplicationInfo().loadIcon(getPackageManager()));
        header.addView(icon, dp(46), dp(46));
        TextView name = label("DeskLink", 29, INK);
        name.setTypeface(Typeface.DEFAULT_BOLD);
        header.setGravity(Gravity.CENTER_VERTICAL);
        row(header, name, 1, 12);
        add(box, header, 6);
        add(box, label("连接远程桌面", 21, INK), 24);
        os = new RadioGroup(this);
        os.setOrientation(RadioGroup.HORIZONTAL);
        for (int i = 0; i < 3; i++) {
            RadioButton b = new RadioButton(this);
            b.setId(View.generateViewId());
            b.setText(SYSTEM[i]);
            b.setTextColor(INK);
            b.setTextSize(14);
            b.setMinHeight(dp(46));
            os.addView(b, new RadioGroup.LayoutParams(-2, -2, 1));
            if (i == prefs.getInt("os", 0)) os.check(b.getId());
        }
        add(box, os, 4);
        int plain = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        add(box, label("主机地址与 SSH 端口", 14, MUTED), 12);
        LinearLayout server = new LinearLayout(this);
        address =
                field(
                        "IP 或主机名",
                        prefs.getString("host", ""),
                        plain | InputType.TYPE_TEXT_VARIATION_URI);
        port = field("端口", prefs.getString("port", "22"), InputType.TYPE_CLASS_NUMBER);
        row(server, address, 1, 0);
        row(server, port, 0, 8);
        port.setWidth(dp(84));
        add(box, server, 8);
        add(box, label("SSH 登录", 14, MUTED), 18);
        user = field("用户名", prefs.getString("user", ""), plain);
        password =
                field("密码", "", InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        password.setSaveEnabled(false);
        password.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        add(box, user, 8);
        add(box, password, 8);
        key =
                button(
                        "选择 SSH 私钥（可选）",
                        false,
                        () -> {
                            if (deviceKey || identity != null) {
                                setKey(null);
                                return;
                            }
                            startActivityForResult(
                                    new Intent(Intent.ACTION_OPEN_DOCUMENT)
                                            .addCategory(Intent.CATEGORY_OPENABLE)
                                            .setType("*/*"),
                                    1);
                        });
        deviceButton = button("", false, this::showDeviceKey);
        add(box, deviceButton, 8);
        add(box, key, 8);
        useDevice(prefs.getBoolean("deviceKey", false));
        LinearLayout options = new LinearLayout(this);
        avc = new CheckBox(this);
        avc.setText("使用 H.264");
        avc.setChecked(prefs.getBoolean("avc", false));
        tcp = new CheckBox(this);
        tcp.setText("仅 TCP");
        tcp.setChecked(prefs.getBoolean("tcp", false));
        row(options, avc, 1, 0);
        row(options, tcp, 1, 0);
        add(box, options, 12);
        add(box, label("默认 H.265 · 自动切换 UDP / TCP · 仅本次使用密码", 13, MUTED), 4);
        sync = new CheckBox(this);
        sync.setText("自动同步剪贴板 · 文本和 PNG");
        sync.setChecked(false);
        add(box, sync, 6);
        error = label("", 14, 0xffffad9e);
        error.setVisibility(View.GONE);
        add(box, error, 10);
        add(box, button("连接桌面", true, this::connect), 18);
        add(box, label("连接后点底栏「触屏」或「鼠标」切换操作方式。双指捏合缩放，在「控制」中调整画面比例。", 13, MUTED), 15);
        form.addView(box);
        root.addView(form, new FrameLayout.LayoutParams(-1, -1, Gravity.CENTER_HORIZONTAL));
        root.addOnLayoutChangeListener(
                (v, l, t, r, b, ol, ot, or, ob) -> {
                    int width = Math.min(dp(520), r - l);
                    if (form.getLayoutParams().width != width) {
                        form.getLayoutParams().width = width;
                        form.requestLayout();
                    }
                });
    }

    @Override
    protected void onActivityResult(int request, int result, Intent intent) {
        super.onActivityResult(request, result, intent);
        if (request == 1 && result == RESULT_OK && intent != null) setKey(intent.getData());
        if (request == 2) {
            Session target = picking;
            picking = null;
            if (result != RESULT_OK || intent == null || session == null || target != session)
                return;
            ArrayList<Uri> list = new ArrayList<>();
            ClipData data = intent.getClipData();
            if (data != null) {
                for (int i = 0; i < data.getItemCount(); i++) {
                    Uri uri = data.getItemAt(i).getUri();
                    if (uri != null) list.add(uri);
                }
            } else if (intent.getData() != null) list.add(intent.getData());
            if (!list.isEmpty()) target.files(list);
        }
    }

    private void useDevice(boolean enabled) {
        deviceKey = enabled;
        identity = null;
        password.setText("");
        password.setVisibility(enabled ? View.GONE : View.VISIBLE);
        password.setHint("密码");
        deviceButton.setText(
                enabled
                        ? "本机密钥已启用 · 查看公钥"
                        : prefs.getBoolean("generated", false)
                                ? "使用本机密钥 · 查看公钥"
                                : "生成并使用本机 SSH 密钥");
        key.setText(enabled ? "改用密码或导入私钥" : "导入已有 SSH 私钥（可选）");
    }

    private void showDeviceKey() {
        if (generating || session != null) return;
        generating = true;
        deviceButton.setText("正在读取或生成本机密钥…");
        deviceButton.setEnabled(false);
        key.setEnabled(false);
        // 生成和读取可能涉及安全硬件，不阻塞界面。
        new Thread(
                        () -> {
                            try {
                                String line = DeviceKey.open(true).publicLine();
                                runOnUiThread(
                                        () -> {
                                            if (isDestroyed() || isFinishing()) return;
                                            generating = false;
                                            deviceButton.setEnabled(true);
                                            key.setEnabled(true);
                                            prefs.edit()
                                                    .putBoolean("generated", true)
                                                    .putBoolean("deviceKey", true)
                                                    .apply();
                                            useDevice(true);
                                            error.setVisibility(View.GONE);
                                            new AlertDialog.Builder(this)
                                                    .setTitle("本机 SSH 公钥")
                                                    .setMessage(
                                                            "首次连接请将下方整行公钥交给主机管理员，追加到目标账号的"
                                                                + " ~/.ssh/authorized_keys。已授权可直接连接。清除应用数据或卸载后需重新授权。\n\n"
                                                                    + line)
                                                    .setPositiveButton(
                                                            "复制公钥",
                                                            (d, w) -> {
                                                                getSystemService(
                                                                                ClipboardManager
                                                                                        .class)
                                                                        .setPrimaryClip(
                                                                                ClipData
                                                                                        .newPlainText(
                                                                                                "DeskLink"
                                                                                                    + " SSH",
                                                                                                line));
                                                                toast("已复制公钥");
                                                            })
                                                    .setNegativeButton("关闭", null)
                                                    .show();
                                        });
                            } catch (Exception e) {
                                runOnUiThread(
                                        () -> {
                                            if (isDestroyed() || isFinishing()) return;
                                            generating = false;
                                            deviceButton.setEnabled(true);
                                            key.setEnabled(true);
                                            deviceButton.setText("重试本机 SSH 密钥");
                                            toast("本机密钥不可用 · " + e.getClass().getSimpleName());
                                        });
                            }
                        },
                        "DeskLink-key")
                .start();
    }

    private void setKey(Uri uri) {
        useDevice(false);
        prefs.edit().putBoolean("deviceKey", false).apply();
        identity = uri;
        if (uri != null) key.setText("已选择私钥 · 点按移除");
        password.setText("");
        password.setHint(uri == null ? "密码" : "私钥口令（若有）");
    }

    private String value(EditText field) {
        return field.getText().toString().trim();
    }

    private void connect() {
        if (session != null) return;
        String host = value(address), login = value(user);
        if (host.startsWith("[") && host.endsWith("]")) host = host.substring(1, host.length() - 1);
        if (!host.matches("[a-zA-Z0-9_:][a-zA-Z0-9._:%-]{0,254}")) {
            address.setError("请单独填写 IP 或主机名");
            return;
        }
        if (!login.matches("[a-zA-Z0-9_][a-zA-Z0-9._-]{0,254}")) {
            user.setError("请填写 SSH 用户名");
            return;
        }
        int p;
        try {
            p = Integer.parseInt(value(port));
        } catch (NumberFormatException e) {
            p = 0;
        }
        if (p < 1 || p > 65535) {
            port.setError("1–65535");
            return;
        }
        if (generating) {
            toast("请等待本机密钥生成");
            return;
        }
        if (!deviceKey && identity == null && password.length() == 0) {
            password.setError("请生成本机密钥、输入密码或导入私钥");
            return;
        }
        int platform = os.indexOfChild(os.findViewById(os.getCheckedRadioButtonId()));
        prefs.edit()
                .putInt("os", platform)
                .putString("host", host)
                .putString("port", value(port))
                .putString("user", login)
                .putBoolean("avc", avc.isChecked())
                .putBoolean("tcp", tcp.isChecked())
                .apply();
        boolean follow = platform == 0;
        boolean portrait = root.getHeight() > root.getWidth();
        session =
                new Session(
                        this,
                        PREFIX[platform],
                        host,
                        login,
                        p,
                        password.getText().toString(),
                        identity,
                        deviceKey,
                        (avc.isChecked() ? 1 : 0)
                                | (tcp.isChecked() ? 2 : 0)
                                | (sync.isChecked() ? 4 : 0)
                                | (follow ? (portrait ? 8 : 16) : 0),
                        35);
        password.setText("");
        form.setVisibility(View.GONE);
        LinearLayout desktop = column();
        desktop.setBackgroundColor(0xff000000);
        screen = new Screen(this, session);
        viewport = new Viewport(this, screen, session, follow, portrait);
        // 进度条浮在视频上，开始和结束传输时不改变 Surface 尺寸或触摸坐标。
        FrameLayout video = new FrameLayout(this);
        video.addView(viewport);
        desktop.addView(video, new LinearLayout.LayoutParams(-1, 0, 1));
        // 竖屏时工具栏状态常在可视区外，重连进度独立显示，不改变视频尺寸。
        recovery = label("", 14, MINT);
        recovery.setGravity(Gravity.CENTER);
        recovery.setPadding(dp(12), dp(8), dp(12), dp(8));
        recovery.setBackgroundColor(0xe60b1421);
        recovery.setVisibility(View.GONE);
        video.addView(recovery, new FrameLayout.LayoutParams(-1, -2, Gravity.TOP));
        progress = label("", 14, MINT);
        progress.setGravity(Gravity.CENTER);
        progress.setPadding(0, dp(6), 0, dp(6));
        progress.setVisibility(View.GONE);
        progress.setOnClickListener(v -> files());
        progress.setBackgroundColor(0xe60b1421);
        video.addView(progress, new FrameLayout.LayoutParams(-1, -2, Gravity.BOTTOM));
        HorizontalScrollView bar = new HorizontalScrollView(this);
        bar.setBackgroundColor(BG);
        bar.setHorizontalScrollBarEnabled(false);
        LinearLayout tools = new LinearLayout(this);
        tools.setGravity(Gravity.CENTER_VERTICAL);
        tools.setPadding(dp(6), dp(4), dp(6), dp(4));
        row(tools, button("断开", false, () -> disconnect("")), 0, 0);
        Button inputMode = button(viewport.pad ? "鼠标" : "触屏", false, () -> {});
        inputMode.setOnClickListener(
                v -> {
                    viewport.setPad(!viewport.pad);
                    prefs.edit().putBoolean("pad", viewport.pad).apply();
                    inputMode.setText(viewport.pad ? "鼠标" : "触屏");
                    toast(viewport.pad ? "鼠标模式 · 滑动移动，长按拖拽，双指点按右键" : "触屏模式 · 点按定位，滑动拖拽，长按右键");
                });
        row(tools, inputMode, 0, 6);
        row(tools, button("输入", false, this::type), 0, 6);
        row(tools, button("按键", false, this::keys), 0, 6);
        row(tools, button("控制", false, this::controls), 0, 6);
        row(tools, button("文件", false, this::files), 0, 6);
        status = label("正在登录 " + host, 13, MUTED);
        row(tools, status, 0, 12);
        bar.addView(tools);
        add(desktop, bar, 0);
        root.addView(desktop);
        session.start();
    }

    void confirm(String title, String message, String accept, Consumer<Boolean> result) {
        dialog =
                new AlertDialog.Builder(this)
                        .setTitle(title)
                        .setMessage(message)
                        .setPositiveButton(accept, (d, i) -> result.accept(true))
                        .setNegativeButton("取消", (d, i) -> result.accept(false))
                        .setOnCancelListener(d -> result.accept(false))
                        .show();
    }

    void showProgress(String msg) {
        progress.setText(msg.isEmpty() ? "" : msg + " · 点按取消");
        progress.setVisibility(msg.isEmpty() ? View.GONE : View.VISIBLE);
    }

    private void files() {
        if (session == null) return;
        if (session.transferring()) {
            confirm(
                    "取消文件传输？",
                    "已完成的文件会保留。",
                    "停止传输",
                    ok -> {
                        if (ok && session != null) session.cancelFiles();
                    });
            return;
        }
        if (!session.ready()) {
            toast("请等待连接完成");
            return;
        }
        dialog =
                new AlertDialog.Builder(this)
                        .setTitle("文件传输")
                        .setItems(
                                new String[] {"发送本机文件到远端…", "从远程桌面接收文件…"},
                                (d, i) -> {
                                    if (i == 0) {
                                        picking = session;
                                        startActivityForResult(
                                                new Intent(Intent.ACTION_OPEN_DOCUMENT)
                                                        .addCategory(Intent.CATEGORY_OPENABLE)
                                                        .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                                                        .setType("*/*"),
                                                2);
                                    } else session.files(null);
                                })
                        .show();
    }

    void toast(String text) {
        Toast.makeText(this, text, Toast.LENGTH_SHORT).show();
    }

    private void type() {
        EditText input = field("可输入中文或粘贴本机文本", "", InputType.TYPE_CLASS_TEXT);
        input.setSingleLine(false);
        input.setMaxLines(5);
        dialog =
                new AlertDialog.Builder(this)
                        .setTitle("粘贴到远端")
                        .setView(input)
                        .setPositiveButton(
                                "发送",
                                (d, i) -> {
                                    if (input.length() > 0 && session != null)
                                        session.command("T" + input.getText());
                                })
                        .setNegativeButton("取消", null)
                        .show();
        input.requestFocus();
        dialog.getWindow()
                .setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE);
    }

    private void keys() {
        String[] names = {
            "Enter",
            "Esc",
            "Tab",
            "退格",
            "删除",
            "↑",
            "↓",
            "←",
            "→",
            "Ctrl + C",
            "Ctrl + V",
            "Ctrl + A",
            "Ctrl + Z",
            "Alt + Tab"
        };
        int[] codes = {36, 9, 23, 22, 119, 111, 116, 113, 114, 54, 55, 38, 52, 23};
        dialog =
                new AlertDialog.Builder(this)
                        .setTitle("发送按键")
                        .setItems(
                                names,
                                (d, i) -> {
                                    int mod = i == 13 ? 64 : i >= 9 ? 37 : 0;
                                    if (mod > 0) key(mod, true);
                                    key(codes[i], true);
                                    key(codes[i], false);
                                    if (mod > 0) key(mod, false);
                                })
                        .show();
    }

    private void key(int k, boolean down) {
        session.key(k, down);
    }

    private void controls() {
        String[] names = {
            "复制远端剪贴板",
            session.sound ? "关闭声音" : "开启声音",
            "刷新画面",
            "远端横屏",
            "远端竖屏",
            "H.265",
            "H.264",
            "码率上限",
            "自动 UDP / TCP",
            "仅 TCP",
            "还原本地缩放",
            session.clipboard.enabled() ? "关闭自动剪贴板同步" : "开启自动剪贴板同步",
            "解码器",
            viewport.fill ? "等比显示完整桌面" : "等比铺满窗口（裁边）",
            viewport.follow ? "方向跟随窗口 · 已开启" : "方向跟随窗口 · 已关闭"
        };
        String[] commands = {
            "{\"Copy\":false}",
            "",
            "\"Refresh\"",
            "{\"Rotate\":\"landscape\"}",
            "{\"Rotate\":\"portrait\"}",
            "{\"Codec\":\"hevc\"}",
            "{\"Codec\":\"fast\"}",
            "",
            "{\"Auto\":true}",
            "{\"Auto\":false}"
        };
        dialog =
                new AlertDialog.Builder(this)
                        .setTitle("桌面控制")
                        .setItems(
                                names,
                                (d, i) -> {
                                    if (i == 14) {
                                        viewport.followWindow();
                                    } else if (i == 13) {
                                        viewport.toggleFill();
                                    } else if (i == 3 || i == 4) {
                                        viewport.manual(i == 4);
                                    } else if (i == 12) {
                                        Session target = session;
                                        dialog =
                                                new AlertDialog.Builder(this)
                                                        .setTitle("本次会话的解码器")
                                                        .setSingleChoiceItems(
                                                                new String[] {
                                                                    "自动 · 硬解优先，积压时对比",
                                                                    "硬件优先",
                                                                    "软件优先 · 更耗电"
                                                                },
                                                                target.decodePreference,
                                                                (a, j) -> {
                                                                    target.decodePreference = j;
                                                                    a.dismiss();
                                                                })
                                                        .show();
                                    } else if (i == 11) {
                                        session.clipboard.toggle();
                                    } else if (i == 10) {
                                        viewport.resetZoom();
                                    } else if (i == 1) {
                                        session.sound = !session.sound;
                                        session.command("{\"Audio\":" + session.sound + "}");
                                    } else if (i == 7) {
                                        String[] rates = {"12", "20", "35", "50", "75", "100"};
                                        dialog =
                                                new AlertDialog.Builder(this)
                                                        .setTitle("码率上限 · Mbps")
                                                        .setItems(
                                                                rates,
                                                                (a, j) ->
                                                                        session.command(
                                                                                "{\"Rate\":"
                                                                                        + rates[j]
                                                                                        + "}"))
                                                        .show();
                                    } else session.command(commands[i]);
                                })
                        .show();
    }

    void disconnect(String message) {
        Session old = session;
        if (old == null) return;
        session = null;
        picking = null;
        sync.setChecked(false);
        if (dialog != null) dialog.dismiss();
        old.finishSession();
        root.removeViewAt(1);
        viewport = null;
        screen = null;
        status = null;
        progress = null;
        recovery = null;
        form.setVisibility(View.VISIBLE);
        error.setText(message);
        error.setVisibility(message.isEmpty() ? View.GONE : View.VISIBLE);
        if (!message.isEmpty()) form.post(() -> form.fullScroll(View.FOCUS_DOWN));
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent e) {
        if (screen != null && screen.physicalKey(e)) return true;
        return super.dispatchKeyEvent(e);
    }

    @Override
    public void onWindowFocusChanged(boolean focus) {
        super.onWindowFocusChanged(focus);
        if (!focus && viewport != null) viewport.resetInput();
        if (session != null) session.clipboard.focus(focus);
    }

    @Override
    public void onBackPressed() {
        if (session == null) super.onBackPressed();
        else
            confirm(
                    "断开连接？",
                    "远端应用将保持运行。",
                    "断开",
                    v -> {
                        if (v) disconnect("");
                    });
    }

    @Override
    protected void onDestroy() {
        disconnect("");
        super.onDestroy();
    }
}
