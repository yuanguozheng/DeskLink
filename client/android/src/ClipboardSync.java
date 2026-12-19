package org.desklink;

import static java.nio.charset.StandardCharsets.UTF_8;

import android.content.*;
import android.net.Uri;
import android.os.PersistableBundle;

import java.io.*;
import java.nio.ByteBuffer;
import java.util.Arrays;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

// 状态由主线程持有。只在获得焦点后读取会话内新复制的内容，不轮询系统剪贴板。
final class ClipboardSync implements ClipboardManager.OnPrimaryClipChangedListener {
    private static final int MAX_TEXT = 150000;
    private static final int MAX_PNG = 8 << 20;
    private final Main ui;
    private final Session owner;
    private final ClipboardManager board;
    private final ExecutorService images = Executors.newSingleThreadExecutor();
    private final String origin = "org.desklink." + UUID.randomUUID();
    private boolean enabled, ready, focused;
    private int seq, generation;
    private long seen;
    private byte[] pending;
    private long pendingTime;

    ClipboardSync(Main ui, Session owner, boolean initial) {
        this.ui = ui;
        this.owner = owner;
        enabled = initial;
        board = ui.getSystemService(ClipboardManager.class);
        focused = ui.hasWindowFocus();
    }

    boolean enabled() {
        return enabled;
    }

    void toggle() {
        enabled = !enabled;
        reset(ready);
        owner.command("{\"Sync\":" + enabled + "}");
        ui.toast(enabled ? "已开启双向剪贴板同步" : "已关闭剪贴板同步");
    }

    void reset(boolean connected) {
        board.removePrimaryClipChangedListener(this);
        generation++;
        ready = connected;
        seq = 0;
        pending = null;
        seen = System.currentTimeMillis();
        if (ready && enabled) board.addPrimaryClipChangedListener(this);
    }

    void close() {
        reset(false);
        images.shutdownNow();
    }

    void focus(boolean value) {
        focused = value;
        if (!value || !ready || !enabled) return;
        onPrimaryClipChanged();
        if (pending != null) {
            byte[] data = pending;
            pending = null;
            receive(data, true);
        }
    }

    @Override
    public void onPrimaryClipChanged() {
        if (!ready || !enabled || !focused || !ui.hasWindowFocus()) return;
        try {
            ClipDescription d = board.getPrimaryClipDescription();
            if (d == null || d.getTimestamp() <= seen) return;
            seen = d.getTimestamp();
            generation++;
            if (pending != null && seen >= pendingTime) pending = null;
            PersistableBundle extra = d.getExtras();
            if (extra != null
                    && (extra.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false)
                            || extra.getBoolean(origin, false))) return;
            if (pending != null) return;
            ClipData clip = board.getPrimaryClip();
            if (clip == null || clip.getItemCount() != 1) return;
            // 再核对实际取到的内容，避免读取描述与数据之间发生替换。
            if (clip.getDescription().getTimestamp() != seen) return;
            ClipData.Item item = clip.getItemAt(0);
            Uri uri = item.getUri();
            if (uri != null) {
                if (d.hasMimeType("image/png")
                        && "content".equals(uri.getScheme())
                        && !ClipProvider.AUTHORITY.equals(uri.getAuthority())) {
                    int id = generation;
                    images.execute(() -> readPng(uri, id));
                }
                return;
            }
            CharSequence text = item.getText();
            if (text != null
                    && text.length() > 0
                    && text.length() <= MAX_TEXT
                    && text.toString().indexOf(0) < 0)
                publish((byte) 'T', text.toString().getBytes(UTF_8));
        } catch (RuntimeException ignored) {
            /* 焦点已转移或系统不允许读取，等待下一次变更。 */
        }
    }

    private void readPng(Uri uri, int id) {
        try (InputStream in = ui.getContentResolver().openInputStream(uri)) {
            if (in == null) return;
            byte[] png = in.readNBytes(MAX_PNG + 1);
            if (png.length > MAX_PNG || !validPng(png)) return;
            owner.post(
                    () -> {
                        if (generation == id && focused && enabled && ready)
                            publish((byte) 'P', png);
                    });
        } catch (Exception ignored) {
        }
    }

    private static boolean validPng(byte[] data) {
        if (data.length < 33) return false;
        ByteBuffer header = ByteBuffer.wrap(data);
        int w = header.getInt(16), h = header.getInt(20);
        return header.getLong() == 0x89504e470d0a1a0aL
                && header.getInt(12) == 0x49484452
                && w > 0
                && h > 0
                && (long) w * h <= 32000000;
    }

    private void publish(byte type, byte[] bytes) {
        ByteBuffer packet = ByteBuffer.allocate(bytes.length + 6);
        packet.put((byte) 'C').putInt(++seq).put(type).put(bytes);
        owner.sendClip(packet.array());
    }

    void receive(byte[] data, boolean auto) {
        int offset = auto ? 4 : 0;
        if (data.length <= offset + 1) return;
        if (auto && (!enabled || !ready || ByteBuffer.wrap(data).getInt() != seq)) return;
        if (!focused || !ui.hasWindowFocus()) {
            if (auto) {
                pending = data;
                pendingTime = System.currentTimeMillis();
            }
            return;
        }
        int id = ++generation;
        if (data[offset] == 'T') {
            String text = new String(data, offset + 1, data.length - offset - 1, UTF_8);
            if (text.length() > MAX_TEXT) {
                ui.toast("剪贴板文本过长");
                return;
            }
            install(ClipData.newPlainText("DeskLink", text), auto);
        } else if (data[offset] == 'P') {
            if (data.length - offset - 1 > MAX_PNG) {
                ui.toast("剪贴板图片超过 8 MiB");
                return;
            }
            images.execute(
                    () -> {
                        try {
                            byte[] png = Arrays.copyOfRange(data, offset + 1, data.length);
                            if (!validPng(png)) return;
                            Uri uri = ClipProvider.save(ui, png);
                            owner.post(
                                    () -> {
                                        if (id == generation && focused)
                                            install(
                                                    new ClipData(
                                                            "DeskLink",
                                                            new String[] {"image/png"},
                                                            new ClipData.Item(uri)),
                                                    auto);
                                    });
                        } catch (Exception ignored) {
                        }
                    });
        }
    }

    private void install(ClipData clip, boolean auto) {
        PersistableBundle flags = new PersistableBundle();
        flags.putBoolean(origin, true);
        clip.getDescription().setExtras(flags);
        try {
            board.setPrimaryClip(clip);
            if (!auto) ui.toast("已复制到本机");
        } catch (RuntimeException e) {
            ui.toast("系统拒绝写入剪贴板");
        }
    }
}
