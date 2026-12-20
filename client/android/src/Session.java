package org.desklink;

import static java.nio.charset.StandardCharsets.UTF_8;

import android.media.*;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.os.PowerManager;
import android.system.Os;
import android.system.OsConstants;
import android.util.Base64;
import android.view.Surface;

import com.jcraft.jsch.*;

import java.io.*;
import java.nio.ByteBuffer;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.List;
import java.util.concurrent.*;

final class Session extends Thread {
    static {
        System.loadLibrary("desklink");
        JSch.setConfig("ssh-ed25519", "com.jcraft.jsch.bc.SignatureEd25519");
        JSch.setConfig("keypairgen.eddsa", "com.jcraft.jsch.bc.KeyPairGenEdDSA");
    }

    static native int directChannel(byte[] data, boolean init);

    int fileChannel(String ticket) {
        return directChannel((new Endpoint(host, port).address() + "\n" + ticket).getBytes(UTF_8), false);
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
    private final String prefix, host, user;
    private final int port, flags, rate;
    private final Uri identity;
    private final boolean deviceKey;
    private byte[] secret;
    private final int platform;
    private final boolean useSaved, remember;
    private final JSch ssh = new JSch();
    private volatile com.jcraft.jsch.Session link;
    private ChannelExec exec;
    private final ConcurrentLinkedQueue<byte[]> commands = new ConcurrentLinkedQueue<>();
    private final Decoder decoder;
    private AudioTrack speaker;
    private volatile boolean stopped;
    private volatile String trustError;
    private volatile boolean established;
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

    Session(
            Main ui,
            int platform,
            String prefix,
            boolean useSaved,
            boolean remember,
            String host,
            String user,
            int port,
            String password,
            Uri identity,
            boolean deviceKey,
            int flags,
            int rate) {
        super("DeskLink");
        this.ui = ui;
        power = ui.getSystemService(PowerManager.class);
        this.prefix = prefix;
        this.platform = platform;
        this.useSaved = useSaved;
        this.remember = remember;
        this.host = host;
        this.user = user;
        this.port = port;
        this.flags = flags;
        this.rate = rate;
        this.identity = identity;
        this.deviceKey = deviceKey;
        secret = password.getBytes(UTF_8);
        decoder = new Decoder(this);
        clipboard = new ClipboardSync(ui, this, (flags & 4) != 0);
    }

    // 视频会话句柄只在本线程持有。界面退出时不在主线程等待网络或解码器。
    void command(String json) {
        if (!stopped) commands.add(json.getBytes(UTF_8));
    }

    void pump(long handle) {
        byte[] action;
        while ((action = commands.poll()) != null) send(handle, action);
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
        // 从系统文件选择器返回时 SSH 可能还在恢复，仅暂存尚未开始发送的 URI。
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
        com.jcraft.jsch.Session current = link;
        if (current != null) new Thread(current::disconnect, "DeskLink-close").start();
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

    private final class Trust implements HostKeyRepository {
        public int check(String ignored, byte[] key) {
            String name = "pin:" + host + ":" + port;
            try {
                String hash =
                        "SHA256:"
                                + Base64.encodeToString(
                                        MessageDigest.getInstance("SHA-256").digest(key),
                                        Base64.NO_WRAP | Base64.NO_PADDING);
                String prior = ui.prefs.getString(name, null);
                if (hash.equals(prior)) return OK;
                if (prior != null || established) {
                    trustError = "SSH 主机指纹已变化，已拒绝连接。请核对主机身份。";
                    return CHANGED;
                }
                CompletableFuture<Boolean> allow = new CompletableFuture<>();
                post(
                        () ->
                                ui.confirm(
                                        "核对 SSH 主机指纹",
                                        host
                                                + " · "
                                                + port
                                                + "\n\n"
                                                + hash
                                                + "\n\n请与主机上的公钥指纹核对，一致后再信任。",
                                        "信任并连接",
                                        allow::complete));
                if (allow.get(90, TimeUnit.SECONDS)
                        && !stopped
                        && ui.prefs.edit().putString(name, hash).commit()) return OK;
            } catch (Exception ignoredError) {
            }
            trustError = "未确认 SSH 主机身份";
            return NOT_INCLUDED;
        }

        public void add(HostKey key, UserInfo ui) {}

        public void remove(String a, String b) {}

        public void remove(String a, String b, byte[] key) {}

        public HostKey[] getHostKey() {
            return new HostKey[0];
        }

        public HostKey[] getHostKey(String a, String b) {
            return getHostKey();
        }

        public String getKnownHostsRepositoryID() {
            return "DeskLink";
        }
    }

    private void loadKey() throws Exception {
        if (deviceKey) {
            ssh.addIdentity(DeviceKey.open(false), null);
            return;
        }
        if (identity == null) return;
        try (InputStream in = ui.getContentResolver().openInputStream(identity)) {
            if (in == null) throw new IOException("无法读取私钥");
            byte[] buf = new byte[65537];
            try {
                int n = 0, count;
                while (n < buf.length && (count = in.read(buf, n, buf.length - n)) > 0) n += count;
                if (n == 0 || n == buf.length) throw new IOException("私钥文件无效或超过 64 KB");
                byte[] key = Arrays.copyOf(buf, n);
                try {
                    ssh.addIdentity("Android", key, null, secret.length == 0 ? null : secret);
                } finally {
                    Arrays.fill(key, (byte) 0);
                }
            } finally {
                Arrays.fill(buf, (byte) 0);
            }
        }
    }

    com.jcraft.jsch.Session newLink() throws Exception {
        com.jcraft.jsch.Session next = ssh.getSession(user, host, port);
        if (stopped) throw new InterruptedException();
        next.setConfig("StrictHostKeyChecking", "yes");
        next.setConfig(
                "PreferredAuthentications",
                !deviceKey && identity == null ? "password" : "publickey");
        if (!deviceKey && identity == null) next.setPassword(secret.clone());
        next.setServerAliveInterval(5000);
        next.setServerAliveCountMax(3);
        return next;
    }

    // 仅在首次认证后的同一条 SSH 连接上识别。只接受白名单结果，不执行远端返回的内容。
    private String detect() throws Exception {
        if (prefix != null) return prefix;
        status("正在识别主机系统…");
        String banner = link.getServerVersion();
        String windows = Endpoint.platform(banner, "");
        if (windows != null) return windows;
        ChannelExec probe = (ChannelExec) link.openChannel("exec");
        try {
            probe.setCommand("uname -s");
            probe.setInputStream(null);
            InputStream in = probe.getInputStream();
            probe.connect(3000);
            long end = System.nanoTime() + TimeUnit.SECONDS.toNanos(3);
            byte[] buf = new byte[2048];
            int size = 0;
            while (!stopped && System.nanoTime() < end && size < buf.length) {
                int available = in.available();
                if (available > 0) {
                    int n = in.read(buf, size, Math.min(buf.length - size, available));
                    if (n <= 0) break;
                    size += n;
                } else if (probe.isClosed() || probe.isEOF()) break;
                else Thread.sleep(10);
            }
            String result = Endpoint.platform(banner, new String(buf, 0, size, UTF_8));
            if (result != null) return result;
        } catch (JSchException | IOException ignored) {
            // 受限 SSH 可能只允许启动 DeskLink，仍可手动选择平台。
        } finally {
            probe.disconnect();
        }
        throw new IOException("无法识别主机系统，请在登录与高级设置中选择平台");
    }

    private void saveLogin(Endpoint ep) {
        String id = ep.profile();
        android.content.SharedPreferences.Editor edit = ui.prefs.edit()
                .putString("host", host).putString("port", String.valueOf(port))
                .putString("user", user).putString(id + "user", user)
                .putBoolean(id + "device", deviceKey).putInt(id + "platform", platform);
        if (!remember) edit.remove(id + "saved");
        else if (!useSaved) {
            try {
                edit.putString(id + "saved", LoginStore.seal(ui.prefs, ep, user, secret));
            } catch (Exception e) {
                edit.remove(id + "saved");
                post(() -> ui.toast("系统密钥不可用，本次未保存密码"));
            }
        }
        edit.apply();
    }

    private void login() throws Exception {
        link = newLink();
        if (stopped) throw new InterruptedException();
        link.connect(10000);
    }

    // Rust 使用 socketpair，让 SSH 的可靠流留在应用内，无需开放本地监听端口。
    private void attach(int fd, String command) throws Exception {
        try (ParcelFileDescriptor socket = ParcelFileDescriptor.adoptFd(fd)) {
            if (exec != null) exec.disconnect();
            if (link == null || !link.isConnected()) {
                login();
            }
            exec = (ChannelExec) link.openChannel("exec");
            exec.setCommand(command);
            // 通道尚未打开时 JSch 不一定关闭流。失败时主动关闭两份描述符，避免握手空等 15 秒。
            InputStream inputPipe = new ParcelFileDescriptor.AutoCloseInputStream(socket.dup());
            OutputStream outputPipe = null;
            boolean opened = false;
            try {
                exec.setInputStream(inputPipe);
                // 远端 EOF 必须同步关闭写半边，否则读半边仍持有 fd，重连会多等到看门狗超时。
                outputPipe =
                        new ParcelFileDescriptor.AutoCloseOutputStream(socket.dup()) {
                            @Override
                            public void close() throws IOException {
                                try {
                                    Os.shutdown(getFD(), OsConstants.SHUT_WR);
                                } catch (Exception ignored) {
                                }
                                super.close();
                            }
                        };
                exec.setOutputStream(outputPipe);
                exec.connect(8000);
                opened = true;
            } finally {
                if (!opened) {
                    try {
                        if (outputPipe != null) outputPipe.close();
                    } catch (IOException ignored) {
                    }
                    try {
                        inputPipe.close();
                    } catch (IOException ignored) {
                    }
                }
            }
        } catch (JSchException e) {
            String message = String.valueOf(e.getMessage());
            if (!established
                    || stopped
                    || trustError != null
                    || message.contains("Auth fail")
                    || message.contains("Auth cancel")) throw e;
            // 管道随 try 块关闭，Rust 的握手会收到 EOF 并退避。不能继续借用失效的 SSH。
            android.util.Log.w("DeskLink", "SSH 重建失败，等待重试 · " + e.getClass().getSimpleName());
            com.jcraft.jsch.Session stale = link;
            exec = null;
            link = null;
            if (stale != null) stale.disconnect();
        }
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
            Endpoint ep = new Endpoint(host, port);
            if (platform == -1) {
                directChannel(ui.getNoBackupFilesDir().getAbsolutePath().getBytes(UTF_8), true);
                handle = open(ep.address().getBytes(UTF_8), flags, rate);
            } else {
                ssh.setHostKeyRepository(new Trust());
                if (useSaved) secret = LoginStore.read(ui.prefs, ep, user);
                loadKey();
                login();
                if (stopped) return;
                saveLogin(ep);
                String scheme = detect();
                if (stopped) return;
                boolean linux = scheme.isEmpty();
                post(() -> ui.viewport.platform(linux));
                status("正在启动 " + (linux ? "Linux" : scheme.equals("mac://") ? "macOS" : "Windows") + " 桌面…");
                handle = open((scheme + user + "@" + host).getBytes(UTF_8),
                        linux ? flags : flags & ~24, rate);
                ui.prefs.edit().putBoolean("direct", false).remove("directAddress").apply();
            }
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
                    established = true;
                    decoder.frame(
                            handle,
                            (ByteBuffer) packet,
                            meta[2],
                            meta[3],
                            meta[4] != 0,
                            meta[5] != 0,
                            meta[6]);
                    // SSH 握手成功后仍可能等不到视频，收到关键帧后才结束恢复提示。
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
                    android.util.Log.i("DeskLink", "session ready");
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
                        attach(meta[2], text);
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
                        post(() -> ui.confirm("核对配对码", text, "一致，允许",
                                yes -> command(yes ? "yes" : "no")));
                        break;
                    case 13:
                        ui.prefs.edit().putBoolean("direct", true)
                                .putString("directAddress", ep.address()).apply();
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
            if (trustError == null
                    && e instanceof JSchException
                    && "Auth fail for methods 'publickey'".equals(e.getMessage())) {
                reason =
                        deviceKey
                                ? "本机密钥未通过验证，请核对用户名并在主机授权本机公钥。"
                                : identity == null
                                        ? "主机只接受公钥，请生成本机密钥并授权，或导入已有私钥。"
                                        : "私钥未通过验证，请核对用户名和主机已授权的公钥。";
            } else
                reason =
                        trustError != null
                                ? trustError
                                : "连接失败 · " + e.getClass().getSimpleName() + " · " + e.getMessage();
        } finally {
            String result = reason;
            long tx;
            synchronized (inputLock) {
                tx = input;
                input = 0;
            }
            if (tx != 0) closeInput(tx);
            if (handle != 0) close(handle);
            Arrays.fill(secret, (byte) 0);
            decoder.close();
            if (speaker != null) speaker.release();
            if (link != null) link.disconnect();
            try {
                ssh.removeAllIdentity();
            } catch (JSchException ignored) {
            }
            ui.runOnUiThread(
                    () -> {
                        if (ui.session == this) ui.disconnect(result);
                    });
        }
    }
}
