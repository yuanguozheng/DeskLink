package org.desklink;

import static java.nio.charset.StandardCharsets.UTF_8;

import android.media.*;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.system.Os;
import android.system.OsConstants;
import android.util.Base64;
import android.view.Surface;

import com.jcraft.jsch.*;

import java.io.*;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.concurrent.*;

final class Session extends Thread {
    static {
        System.loadLibrary("desklink");
        JSch.setConfig("ssh-ed25519", "com.jcraft.jsch.bc.SignatureEd25519");
        JSch.setConfig("keypairgen.eddsa", "com.jcraft.jsch.bc.KeyPairGenEdDSA");
    }

    private static native long open(byte[] address, int flags, int rate);

    private static native void close(long ptr);

    private static native void send(long ptr, byte[] data);

    private static native byte[] poll(long ptr, int[] meta);

    private final Main ui;
    private final String prefix, host, user;
    private final int port, flags, rate;
    private final Uri identity;
    private final byte[] secret;
    private final JSch ssh = new JSch();
    private volatile com.jcraft.jsch.Session link;
    private ChannelExec exec;
    private final ConcurrentLinkedQueue<String> commands = new ConcurrentLinkedQueue<>();
    private final Decoder decoder;
    private AudioTrack speaker;
    private volatile boolean stopped;
    private volatile String trustError;
    private boolean established;
    volatile boolean sound;
    volatile Surface surface;

    Session(
            Main ui,
            String prefix,
            String host,
            String user,
            int port,
            String password,
            Uri identity,
            int flags,
            int rate) {
        super("DeskLink");
        this.ui = ui;
        this.prefix = prefix;
        this.host = host;
        this.user = user;
        this.port = port;
        this.flags = flags;
        this.rate = rate;
        this.identity = identity;
        secret = password.getBytes(UTF_8);
        decoder = new Decoder(this);
    }

    // JNI 句柄只在本线程持有。界面退出时不在主线程等待网络或解码器。
    void command(String json) {
        if (!stopped) commands.add(json);
    }

    void finishSession() {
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
        post(() -> ui.status.setText(text));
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

    private void login() throws Exception {
        com.jcraft.jsch.Session next = ssh.getSession(user, host, port);
        link = next;
        if (stopped) throw new InterruptedException();
        next.setConfig("StrictHostKeyChecking", "yes");
        next.setConfig("PreferredAuthentications", identity == null ? "password" : "publickey");
        if (identity == null) next.setPassword(secret.clone());
        next.setServerAliveInterval(5000);
        next.setServerAliveCountMax(3);
        next.connect(10000);
    }

    // Rust 使用 socketpair，让 SSH 的可靠流留在应用内，无需开放本地监听端口。
    private void attach(int fd, String command) throws Exception {
        try (ParcelFileDescriptor socket = ParcelFileDescriptor.adoptFd(fd)) {
            if (exec != null) exec.disconnect();
            if (!link.isConnected()) {
                try {
                    login();
                } catch (JSchException e) {
                    if (established
                            && trustError == null
                            && !String.valueOf(e.getMessage()).contains("Auth fail")) return;
                    throw e;
                }
            }
            exec = (ChannelExec) link.openChannel("exec");
            exec.setCommand(command);
            exec.setInputStream(new ParcelFileDescriptor.AutoCloseInputStream(socket.dup()));
            // 远端 EOF 必须同步关闭写半边，否则读半边仍持有 fd，重连会多等到看门狗超时。
            exec.setOutputStream(
                    new ParcelFileDescriptor.AutoCloseOutputStream(socket.dup()) {
                        @Override
                        public void close() throws IOException {
                            try {
                                Os.shutdown(getFD(), OsConstants.SHUT_WR);
                            } catch (Exception ignored) {
                            }
                            super.close();
                        }
                    });
            exec.connect(8000);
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
            ssh.setHostKeyRepository(new Trust());
            loadKey();
            login();
            if (stopped) return;
            handle = open((prefix + user + "@" + host).getBytes(UTF_8), flags, rate);
            if (handle == 0) throw new IOException("无法初始化会话");
            int[] meta = new int[6];
            while (!stopped) {
                String action;
                while ((action = commands.poll()) != null) send(handle, action.getBytes(UTF_8));
                decoder.drain();
                byte[] data = poll(handle, meta);
                if (data == null) continue;
                if (meta[0] == 8) {
                    established = true;
                    decoder.frame(data, meta[2], meta[3], meta[4] != 0, meta[5] != 0);
                    continue;
                }
                if (meta[0] == 7) {
                    audio(data);
                    continue;
                }
                String text = new String(data, UTF_8);
                switch (meta[0]) {
                    case 1:
                        attach(meta[2], text);
                        break;
                    case 2:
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
                    case 6:
                        post(() -> ui.clip(text));
                        break;
                }
            }
        } catch (Exception | LinkageError e) {
            reason =
                    trustError != null
                            ? trustError
                            : "连接失败 · " + e.getClass().getSimpleName() + " · " + e.getMessage();
        } finally {
            String result = reason;
            if (handle != 0) close(handle);
            Arrays.fill(secret, (byte) 0);
            decoder.release();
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
