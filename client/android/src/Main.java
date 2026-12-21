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
    private FrameLayout root;
    private ScrollView form;
    private EditText address;
    private LinearLayout settings, recent;
    private CheckBox avc, tcp, sync;
    private TextView progress;
    TextView recovery;
    private Session picking;
    private TextView error;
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
        // 旧版历史总会补上默认端口。迁移一次，保留用户之后明确输入的端口。
        if (!prefs.contains("autoRoute")) {
            ArrayList<String> recentHosts = new ArrayList<>();
            for (String item : history()) {
                String migrated = Endpoint.migrate(item);
                if (!recentHosts.contains(migrated)) recentHosts.add(migrated);
            }
            prefs.edit().putString("recent", String.join(",", recentHosts))
                    .putString("directAddress", Endpoint.migrate(prefs.getString("directAddress", "")))
                    .putBoolean("autoRoute", true).apply();
        }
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
        String initial = prefs.getString("directAddress", "");
        address = field("IP 或主机名", initial,
                plain | InputType.TYPE_TEXT_VARIATION_URI);
        add(box, address, 8);
        add(box, button("连接桌面", true, this::connect), 16);
        error = label("", 14, 0xffffad9e);
        error.setVisibility(View.GONE);
        add(box, error, 10);
        recent = column();
        add(box, recent, 8);
        refreshRecent();
        address.setImeOptions(android.view.inputmethod.EditorInfo.IME_ACTION_GO);
        address.setOnEditorActionListener((v, action, event) -> {
            if (action != android.view.inputmethod.EditorInfo.IME_ACTION_GO) return false;
            connect();
            return true;
        });
        add(box, button("画质、网络与剪贴板", false, () -> settings.setVisibility(
                settings.isShown() ? View.GONE : View.VISIBLE)), 8);
        settings = column();
        settings.setVisibility(View.GONE);
        add(box, settings, 4);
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
        add(box, label("优先使用已保存的 SSH 密钥，无法使用时自动直连。", 13, MUTED), 15);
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

    // 仅保存收到视频关键帧的主机。移除历史记录不改变已授权设备。
    void rememberHost(String endpoint) {
        ArrayList<String> list = history();
        list.remove(endpoint);
        list.add(0, endpoint);
        if (list.size() > 4) list.remove(4);
        prefs.edit().putString("recent", String.join(",", list))
                .putString("directAddress", endpoint).apply();
    }

    private ArrayList<String> history() {
        ArrayList<String> list = new ArrayList<>();
        for (String item : prefs.getString("recent", "").split(","))
            if (Endpoint.parse(item) != null) list.add(item);
        return list;
    }

    private void refreshRecent() {
        recent.removeAllViews();
        ArrayList<String> list = history();
        if (list.isEmpty()) return;
        add(recent, label("最近连接", 14, MUTED), 10);
        for (String item : list) {
            add(recent, button(item, false, () -> {
                address.setText(item);
                connect();
            }), 6);
        }
        add(recent, button("清空记录（保留配对）", false, () -> {
            prefs.edit().remove("recent").remove("directAddress").apply();
            address.setText("");
            refreshRecent();
        }), 6);
    }

    private String value(EditText field) {
        return field.getText().toString().trim();
    }

    private void connect() {
        if (session != null) return;
        Endpoint selected = Endpoint.parse(value(address));
        if (selected == null) {
            address.setError("请输入 IP 或主机名，端口范围 1–65535，IPv6 带端口时需加方括号");
            return;
        }
        getSystemService(android.view.inputmethod.InputMethodManager.class)
                .hideSoftInputFromWindow(address.getWindowToken(), 0);
        prefs.edit().putBoolean("avc", avc.isChecked()).putBoolean("tcp", tcp.isChecked()).apply();
        boolean portrait = root.getHeight() > root.getWidth();
        session = new Session(this, selected,
                        (avc.isChecked() ? 1 : 0)
                                | (tcp.isChecked() ? 2 : 0)
                                | (sync.isChecked() ? 4 : 0)
                                | (portrait ? 8 : 16),
                        35);
        form.setVisibility(View.GONE);
        LinearLayout desktop = column();
        desktop.setBackgroundColor(0xff000000);
        screen = new Screen(this, session);
        viewport = new Viewport(this, screen, session, false, portrait);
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
        status = label("正在连接 " + selected.address(), 13, MUTED);
        row(tools, status, 0, 12);
        bar.addView(tools);
        add(desktop, bar, 0);
        root.addView(desktop);
        session.start();
    }

    void password(String message, Consumer<String> reply) {
        EditText field = new EditText(this);
        field.setSingleLine(true);
        field.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        field.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        dialog = new AlertDialog.Builder(this).setTitle("DeskLink 共享密码")
                .setMessage(message).setView(field)
                .setPositiveButton("连接", (d,i) -> {
                    reply.accept(field.getText().toString());
                    field.getText().clear();
                })
                .setNegativeButton("取消", (d,i) -> reply.accept(""))
                .setOnCancelListener(d -> reply.accept("")).show();
        field.requestFocus();
        if (dialog.getWindow() != null)
            dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE);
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
        refreshRecent();
        settings.setVisibility(View.GONE);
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
