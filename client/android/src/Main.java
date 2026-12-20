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
    private static final String[] SYSTEM = {"自动", "Linux", "Windows", "macOS"},
            PREFIX = {null, "", "win://", "mac://"};
    private FrameLayout root;
    private ScrollView form;
    private EditText address, user, password;
    private LinearLayout settings;
    private Button forget;
    private CheckBox remember, legacySsh;
    private LinearLayout loginBox;
    private Endpoint selected;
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
        int plain = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        add(box, label("IP 或主机名 · 直连默认端口 49215", 14, MUTED), 16);
        String last = prefs.getString("host", "");
        String initial = last.isEmpty() ? "" : new Endpoint(last,
                Integer.parseInt(prefs.getString("port", "22"))).address();
        if (prefs.getBoolean("direct", true)) initial = prefs.getString("directAddress", last);
        address = field("主机名:端口 或 [IPv6]:端口", initial,
                plain | InputType.TYPE_TEXT_VARIATION_URI);
        add(box, address, 8);
        add(box, button("连接桌面", true, this::connect), 16);
        error = label("", 14, 0xffffad9e);
        error.setVisibility(View.GONE);
        add(box, error, 10);
        add(box, button("登录与高级设置", false, () -> settings.setVisibility(
                settings.isShown() ? View.GONE : View.VISIBLE)), 8);
        settings = column();
        settings.setVisibility(View.GONE);
        add(box, settings, 4);
        legacySsh = new CheckBox(this);
        legacySsh.setText("兼容旧版 SSH · 默认端口 22");
        legacySsh.setChecked(!prefs.getBoolean("direct", true));
        add(settings, legacySsh, 4);
        loginBox = column();
        add(settings, loginBox, 4);
        user = field("用户名", prefs.getString("user", ""), plain);
        password =
                field("密码", "", InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        password.setSaveEnabled(false);
        password.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        add(loginBox, user, 8);
        add(loginBox, password, 8);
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
        add(loginBox, deviceButton, 8);
        add(loginBox, key, 8);
        remember = new CheckBox(this);
        remember.setText("在此设备加密保存密码");
        remember.setOnClickListener(v -> updatePassword());
        add(loginBox, remember, 4);
        forget = button("删除已保存的密码", false, () -> {
            if (selected == null) return;
            prefs.edit().remove(selected.profile() + "saved").apply();
            remember.setChecked(false);
            updatePassword();
            toast("已删除此地址的密码");
        });
        add(loginBox, forget, 4);
        add(loginBox, label("主机系统", 14, MUTED), 12);
        os = new RadioGroup(this);
        os.setOrientation(RadioGroup.HORIZONTAL);
        for (String nameOfSystem : SYSTEM) {
            RadioButton b = new RadioButton(this);
            b.setId(View.generateViewId());
            b.setText(nameOfSystem);
            b.setTextColor(INK);
            b.setTextSize(13);
            b.setMinWidth(0);
            os.addView(b, new RadioGroup.LayoutParams(-2, -2, 1));
        }
        add(loginBox, os, 4);
        LinearLayout options = new LinearLayout(this);
        avc = new CheckBox(this);
        avc.setText("使用 H.264");
        avc.setChecked(prefs.getBoolean("avc", false));
        tcp = new CheckBox(this);
        tcp.setText("仅 TCP");
        tcp.setChecked(prefs.getBoolean("tcp", false));
        row(options, avc, 1, 0);
        row(options, tcp, 1, 0);
        add(settings, options, 12);
        add(settings, label("默认 H.265 · 自动切换 UDP / TCP", 13, MUTED), 4);
        sync = new CheckBox(this);
        sync.setText("自动同步剪贴板 · 文本和 PNG");
        sync.setChecked(false);
        add(settings, sync, 6);
        add(settings, button("连接桌面", true, this::connect), 12);
        add(box, label("首次在主机选择「共享本机」，核对两端配对码。已配对设备可直接连接。旧版 SSH 可在设置中启用。", 13, MUTED), 15);
        user.addTextChangedListener(new android.text.TextWatcher() {
            public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            public void onTextChanged(CharSequence s, int start, int before, int count) {}
            public void afterTextChanged(android.text.Editable s) {
                remember.setChecked(savedPassword());
                updatePassword();
            }
        });
        address.addTextChangedListener(new android.text.TextWatcher() {
            public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            public void onTextChanged(CharSequence s, int start, int before, int count) {}
            public void afterTextChanged(android.text.Editable s) {
                selectAddress();
            }
        });
        legacySsh.setOnClickListener(v -> {
            if (selected != null && selected.port() == (legacySsh.isChecked() ? 49215 : 22))
                address.setText(selected.host());
            selectAddress();
        });
        selectAddress();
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

    // 地址变化时清空未提交的凭据，不向新主机沿用上一个账号或密码。
    private void selectAddress() {
        loginBox.setVisibility(legacySsh.isChecked() ? View.VISIBLE : View.GONE);
        selected = Endpoint.parse(value(address), legacySsh.isChecked() ? 22 : 49215);
        String id = selected == null ? "invalid/" : selected.profile();
        boolean legacy = selected != null && !prefs.contains(id + "user")
                && selected.host().equals(prefs.getString("host", ""))
                && String.valueOf(selected.port()).equals(prefs.getString("port", "22"));
        user.setText(prefs.getString(id + "user", legacy ? prefs.getString("user", "") : ""));
        int platform = prefs.getInt(id + "platform", 0);
        os.check(os.getChildAt(platform).getId());
        remember.setChecked(prefs.contains(id + "saved"));
        useDevice(prefs.getBoolean(id + "device", legacy && prefs.getBoolean("deviceKey", false)));
        error.setVisibility(View.GONE);
    }

    private boolean savedPassword() {
        return selected != null && prefs.contains(selected.profile() + "saved")
                && value(user).equals(prefs.getString(selected.profile() + "user", ""));
    }

    private void updatePassword() {
        boolean canSave = !deviceKey && identity == null;
        remember.setVisibility(canSave ? View.VISIBLE : View.GONE);
        forget.setVisibility(selected != null && prefs.contains(selected.profile() + "saved")
                ? View.VISIBLE : View.GONE);
        password.setHint(identity != null ? "私钥口令（若有）"
                : savedPassword() && remember.isChecked() ? "已保存密码 · 留空使用" : "密码");
    }

    private void useDevice(boolean enabled) {
        deviceKey = enabled;
        identity = null;
        password.setText("");
        password.setVisibility(enabled ? View.GONE : View.VISIBLE);
        updatePassword();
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
        updatePassword();
    }

    private String value(EditText field) {
        return field.getText().toString().trim();
    }

    private void connect() {
        if (session != null) return;
        if (selected == null) {
            address.setError("请输入 IP 或主机名，端口范围 1–65535，IPv6 带端口时需加方括号");
            return;
        }
        String host = selected.host(), login = value(user);
        int p = selected.port();
        boolean direct = !legacySsh.isChecked();
        if (!direct && !login.matches("[a-zA-Z0-9_][a-zA-Z0-9._-]{0,254}")) {
            settings.setVisibility(View.VISIBLE);
            user.requestFocus();
            user.setError("首次连接请填写 SSH 用户名");
            return;
        }
        if (generating) {
            toast("请等待本机密钥生成");
            return;
        }
        boolean useSaved = !direct && !deviceKey && identity == null && password.length() == 0;
        if (useSaved && (!savedPassword() || !remember.isChecked())) {
            settings.setVisibility(View.VISIBLE);
            password.requestFocus();
            password.setError("请生成本机密钥、输入密码或导入私钥");
            return;
        }
        int platform = direct ? -1 : os.indexOfChild(os.findViewById(os.getCheckedRadioButtonId()));
        prefs.edit().putBoolean("avc", avc.isChecked()).putBoolean("tcp", tcp.isChecked()).apply();
        boolean follow = platform == 1;
        boolean portrait = root.getHeight() > root.getWidth();
        session =
                new Session(
                        this,
                        platform,
                        direct ? null : PREFIX[platform],
                        useSaved,
                        remember.isChecked() && !deviceKey && identity == null,
                        host,
                        login,
                        p,
                        direct ? "" : password.getText().toString(),
                        identity,
                        deviceKey,
                        (avc.isChecked() ? 1 : 0)
                                | (tcp.isChecked() ? 2 : 0)
                                | (sync.isChecked() ? 4 : 0)
                                | (portrait ? 8 : 16),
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
        status = label("正在连接 " + host, 13, MUTED);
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
        updatePassword();
        settings.setVisibility(message.isEmpty() ? View.GONE : View.VISIBLE);
        error.setText(message);
        error.setVisibility(message.isEmpty() ? View.GONE : View.VISIBLE);
        if (!message.isEmpty()) form.post(() -> form.fullScroll(View.FOCUS_UP));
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
