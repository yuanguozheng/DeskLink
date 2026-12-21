package org.desklink;

import static java.nio.charset.StandardCharsets.UTF_8;

import android.media.*;
import android.net.Uri;
import android.os.PowerManager;
import android.view.Surface;

import java.io.*;
import java.nio.ByteBuffer;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.*;

final class Session extends Thread {
    static {
        System.loadLibrary("desklink");
    }

    static native int directChannel(byte[] data, boolean init);

    int fileChannel(String ticket) {
        return directChannel((ep.address() + "\n" + ticket).getBytes(UTF_8), false);
    }

    private static native long open(byte[] address, int flags, int rate);

    private static native void close(long ptr);

    private static native void send(long ptr, byte[] data);

    private static native long openInput(long ptr);

    private static native void dispatchInput(long tx, int kind, int x, int y, boolean down);

    private static native void closeInput(long tx);

    // 只保护独立输入指针的生存期。关闭时先撤销，再在会话线程销毁。
    private final Object inputLock = new Object();
    private long input;

    private void inputEvent(int button, int x, int y, boolean down) {
        synchronized (inputLock) {
            if (input != 0 && !stopped && grant != null) dispatchInput(input, button, x, y, down);
        }
    }

    void mouse(int button, int x, int y, boolean down) {
        inputEvent(button, x, y, down);
    }

    void key(int code, boolean down) {
        inputEvent(-1, code, 0, down);
    }

    void releaseInput() {
        inputEvent(-2, 0, 0, false);
    }

    static native boolean keyPending(long ptr);

    private static native Object poll(long ptr, int[] meta);

    private final Main ui;
    private final Endpoint ep;
    private volatile SshTransport ssh;

    SshTransport sshTransport() throws IOException {
        SshTransport transport = ssh;
        if (transport == null || stopped) throw new IOException("SSH 会话已结束");
        return transport;
    }

    private void closeSsh() {
        SshTransport transport = ssh;
        ssh = null;
        if (transport != null) transport.close();
    }

    private final int flags, rate;
    private final ConcurrentLinkedQueue<byte[]> commands = new ConcurrentLinkedQueue<>();
    private final Decoder decoder;
    private AudioTrack speaker;
    private volatile boolean stopped;
    private boolean recovering;
    final ClipboardSync clipboard;
    private byte[] grant;
    private Transfer transfer;
    private List<Uri> awaitingSelection;
    private String mode = "";
    volatile boolean sound;
    volatile Surface surface;
    volatile Preview.Target previewTarget;
    volatile int decodePreference;
    final PowerManager power;

    Session(Main ui, Endpoint ep, int flags, int rate) {
        super("DeskLink");
        this.ui = ui;
        power = ui.getSystemService(PowerManager.class);
        this.ep = ep;
        this.flags = flags;
        this.rate = rate;
        decoder = new Decoder(this);
        clipboard = new ClipboardSync(ui, this, (flags & 4) != 0);
    }

    // 视频会话句柄只在本线程持有。界面退出时不在主线程等待网络或解码器。
    void command(String json) {
        if (!stopped) commands.add(json.getBytes(UTF_8));
    }

    void pump(long handle) {
        byte[] action;
        while ((action = commands.poll()) != null) {
            send(handle, action);
            if (action.length != 0 && action[0] == 'P') java.util.Arrays.fill(action, (byte) 0);
        }
    }

    void sendClip(byte[] packet) {
        if (!stopped) commands.add(packet);
    }

    boolean transferring() {
        return transfer != null || awaitingSelection != null;
    }

    boolean ready() {
        return grant != null && !stopped;
    }

    void files(List<Uri> selected) {
        // 从系统文件选择器返回时 桌面可能还在恢复，仅暂存尚未开始发送的 URI。
        if (selected != null && !ready() && !stopped) {
            awaitingSelection = selected;
            ui.showProgress("已选择文件，等待桌面重连");
            return;
        }
        if (!ready() || transfer != null) {
            ui.toast("请等待连接或当前传输完成");
            return;
        }
        transfer = new Transfer(this, ui.getContentResolver(), selected, grant);
        transfer.start();
    }

    void cancelFiles() {
        if (transfer != null) transfer.cancelJob();
        if (awaitingSelection != null) {
            awaitingSelection = null;
            ui.showProgress("");
        }
    }

    void fileProgress(Transfer task, String msg) {
        post(
                () -> {
                    if (task == transfer) ui.showProgress(msg);
                });
    }

    void fileDone(Transfer task, String msg) {
        post(
                () -> {
                    if (task == transfer) {
                        transfer = null;
                        ui.showProgress("");
                        ui.toast(msg);
                        ui.status.setText(mode);
                    }
                });
    }

    // 授权与会话绑定。断线取消传输，不将旧文件或剪贴板操作重放至新连接。
    private void access(byte[] token) {
        if (grant != null) Arrays.fill(grant, (byte) 0);
        grant = token;
        if (transfer != null) {
            cancelFiles();
            transfer = null;
            ui.showProgress("");
            ui.toast("连接中断，文件传输已取消");
        }
        clipboard.reset(token != null);
        if (token != null && awaitingSelection != null) {
            List<Uri> selected = awaitingSelection;
            awaitingSelection = null;
            ui.showProgress("");
            files(selected);
        }
    }

    void finishSession() {
        awaitingSelection = null;
        access(null);
        clipboard.close();
        stopped = true;
        interrupt();
    }

    void post(Runnable action) {
        ui.runOnUiThread(
                () -> {
                    if (ui.session == this && !stopped) action.run();
                });
    }

    void status(String text) {
        post(
                () -> {
                    ui.status.setText(text);
                    if (ui.recovery.isShown()) ui.recovery.setText(text);
                });
    }

    void performance(boolean hardware, int fps) {
        post(
                () -> {
                    if (ready())
                        ui.status.setText(mode + (hardware ? " · 硬解 " : " · 系统解码 ") + fps + " fps");
                });
    }

    void videoSize(int w, int h) {
        post(() -> ui.screen.resize(w, h));
    }

    private void audio(byte[] data) {
        if (!sound) return;
        try {
            if (speaker == null) {
                int stereo = AudioFormat.CHANNEL_OUT_STEREO, pcm = AudioFormat.ENCODING_PCM_16BIT;
                speaker =
                        new AudioTrack.Builder()
                                .setAudioFormat(
                                        new AudioFormat.Builder()
                                                .setEncoding(pcm)
                                                .setSampleRate(48000)
                                                .setChannelMask(stereo)
                                                .build())
                                .setBufferSizeInBytes(
                                        Math.max(
                                                15360,
                                                AudioTrack.getMinBufferSize(48000, stereo, pcm)))
                                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                                .build();
                speaker.play();
            }
            speaker.write(data, 0, data.length, AudioTrack.WRITE_NON_BLOCKING);
        } catch (RuntimeException e) {
            sound = false;
            command("{\"Audio\":false}");
            status("音频设备不可用");
        }
    }

    @Override
    public void run() {
        String reason = "";
        long handle = 0;
        try {
            boolean remembered = false;
            DeviceVault.init(ui);
            directChannel(ui.getNoBackupFilesDir().getAbsolutePath().getBytes(UTF_8), true);
            try {
                SshProfile profile = SshProfile.find(ep, ui.prefs.getAll());
                if (profile != null) ssh = new SshTransport(profile);
            } catch (Exception | LinkageError ignored) {
                // 旧版设备密钥不存在或已失效时，仍可以使用独立的直连身份。
            }
            if (stopped) return;
            // Rust 的裸地址优先尝试 SSH；显式端口仅走直连。
            handle = open((ssh == null ? ep.address() : ep.host()).getBytes(UTF_8), flags, rate);
            if (handle == 0) throw new IOException("无法初始化会话");
            android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_DISPLAY);
            synchronized (inputLock) {
                input = openInput(handle);
            }
            int[] meta = new int[7];
            while (!stopped) {
                pump(handle);
                decoder.check();
                Object packet = poll(handle, meta);
                if (packet == null) continue;
                if (meta[0] == 8) {
                    if (!remembered && meta[5] != 0) {
                        remembered = true;
                        post(() -> ui.rememberHost(ep.input()));
                    }
                    decoder.frame(
                            handle,
                            (ByteBuffer) packet,
                            meta[2],
                            meta[3],
                            meta[4] != 0,
                            meta[5] != 0,
                            meta[6]);
                    // 直连握手成功后仍可能等不到视频，收到关键帧后才结束恢复提示。
                    if (recovering && meta[5] != 0) {
                        recovering = false;
                        android.util.Log.i("DeskLink", "video resumed");
                        post(() -> ui.recovery.setVisibility(android.view.View.GONE));
                    }
                    continue;
                }
                byte[] data = (byte[]) packet;
                if (meta[0] == 7) {
                    audio(data);
                    continue;
                }
                if (meta[0] == 9) {
                    boolean viaSsh = ssh != null;
                    if (viaSsh) {
                        boolean linux = ssh.linux();
                        post(() -> ui.viewport.platform(linux));
                    }
                    android.util.Log.i("DeskLink", viaSsh ? "session ready ssh" : "session ready direct");
                    if (recovering) status("已连接，等待视频关键帧…");
                    post(() -> access(data));
                    continue;
                }
                if (meta[0] == 6 || meta[0] == 10) {
                    boolean auto = meta[0] == 10;
                    post(() -> clipboard.receive(data, auto));
                    continue;
                }
                String text = new String(data, UTF_8);
                switch (meta[0]) {
                    case 1:
                        sshTransport().attach(meta[2], text);
                        break;
                    case 2:
                        post(
                                () -> {
                                    mode = text;
                                    ui.status.setText(text);
                                });
                        break;
                    case 3:
                        status(text);
                        break;
                    case 4:
                        reason = text;
                        return;
                    case 5:
                        post(
                                () ->
                                        ui.confirm(
                                                "桌面正在使用中",
                                                text + "\n接管将断开对方。",
                                                "接管",
                                                yes -> command(yes ? "yes" : "no")));
                        break;
                    case 12:
                        closeSsh();
                        post(() -> ui.password(text, value -> command("P" + value)));
                        break;
                    case 13:
                        closeSsh();
                        post(() -> ui.viewport.platform(data[0] != 0));
                        break;
                    case 11:
                        recovering = true;
                        android.util.Log.i("DeskLink", "session recovering");
                        post(
                                () -> {
                                    ui.viewport.resetInput();
                                    access(null);
                                    ui.recovery.setText(text);
                                    ui.recovery.setVisibility(android.view.View.VISIBLE);
                                    ui.status.setText(text);
                                });
                        break;
                }
            }
        } catch (Exception | LinkageError e) {
            reason = "连接失败 · " + e.getMessage();
        } finally {
            String result = reason;
            long tx;
            synchronized (inputLock) {
                tx = input;
                input = 0;
            }
            if (tx != 0) closeInput(tx);
            if (handle != 0) close(handle);
            closeSsh();
            decoder.close();
            if (speaker != null) speaker.release();
            ui.runOnUiThread(
                    () -> {
                        if (ui.session == this) ui.disconnect(result);
                    });
        }
    }
}
