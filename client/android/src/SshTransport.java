package org.desklink;

import android.os.ParcelFileDescriptor;
import android.system.Os;
import android.system.OsConstants;
import com.jcraft.jsch.*;
import java.io.*;
import java.security.MessageDigest;
import java.util.Base64;

// 只在已保存 SSH 登录信息时载入 JSch。每次握手严格核对旧指纹，禁止密码和交互认证。
final class SshTransport implements AutoCloseable {
    static {
        JSch.setConfig("ssh-ed25519", "com.jcraft.jsch.bc.SignatureEd25519");
        JSch.setConfig("keypairgen.eddsa", "com.jcraft.jsch.bc.KeyPairGenEdDSA");
    }
    private final SshProfile profile;
    private final JSch ssh = new JSch();
    private com.jcraft.jsch.Session link;
    private volatile int platform;

    SshTransport(SshProfile profile) throws Exception {
        this.profile = profile;
        platform = profile.platform();
        ssh.setHostKeyRepository(new Pin(profile.pin()));
        ssh.addIdentity(DeviceKey.open(), null);
    }

    private record Pin(String fingerprint) implements HostKeyRepository {
        public int check(String host, byte[] key) {
            try {
                byte[] hash = MessageDigest.getInstance("SHA-256").digest(key);
                return fingerprint.equals("SHA256:" + Base64.getEncoder().withoutPadding()
                        .encodeToString(hash)) ? OK : CHANGED;
            } catch (Exception e) { return CHANGED; }
        }
        public void add(HostKey key, UserInfo ui) {}
        public void remove(String host, String type) {}
        public void remove(String host, String type, byte[] key) {}
        public HostKey[] getHostKey() { return new HostKey[0]; }
        public HostKey[] getHostKey(String host, String type) { return getHostKey(); }
        public String getKnownHostsRepositoryID() { return "DeskLink"; }
    }

    com.jcraft.jsch.Session newLink() throws JSchException {
        var next = ssh.getSession(profile.user(), profile.host(), profile.port());
        next.setConfig("StrictHostKeyChecking", "yes");
        next.setConfig("PreferredAuthentications", "publickey");
        next.setServerAliveInterval(5000);
        next.setServerAliveCountMax(3);
        return next;
    }

    private int detect() throws Exception {
        if (platform >= 1 && platform <= 3) return platform;
        if (link.getServerVersion().contains("OpenSSH_for_Windows")) return 2;
        ChannelExec probe = (ChannelExec) link.openChannel("exec");
        try {
            probe.setCommand("uname -s");
            probe.setInputStream(null);
            InputStream in = probe.getInputStream();
            probe.connect(1000);
            long end = android.os.SystemClock.elapsedRealtime() + 750;
            while (android.os.SystemClock.elapsedRealtime() < end) {
                if (in.available() > 0 || probe.isEOF() || probe.isClosed()) break;
                Thread.sleep(10);
            }
            byte[] data = new byte[64];
            int count = in.available() == 0 ? 0 : in.read(data);
            if (count > 0 && new String(data, 0, count, java.nio.charset.StandardCharsets.US_ASCII)
                    .trim().equals("Darwin")) return 3;
            return 1;
        } finally { probe.disconnect(); }
    }

    boolean linux() { return platform == 1; }

    String command(String linuxCommand, boolean files) {
        String arg = files ? " --bridge-files" : " --bridge";
        return switch (platform) {
            case 2 -> ".\\DeskLink\\DeskLink.exe" + arg;
            case 3 -> "exec ./DeskLink/DeskLink.app/Contents/MacOS/DeskLink" + arg;
            default -> linuxCommand;
        };
    }

    // Rust 持有 socketpair 的另一端。失败必须关闭全部副本，立即触发直连或重连。
    void attach(int fd, String command) {
        try (ParcelFileDescriptor socket = ParcelFileDescriptor.adoptFd(fd)) {
            close();
            link = newLink();
            link.connect(2200);
            platform = detect();
            ChannelExec channel = (ChannelExec) link.openChannel("exec");
            channel.setCommand(command(command, false));
            InputStream input = new ParcelFileDescriptor.AutoCloseInputStream(socket.dup());
            OutputStream output = null;
            boolean opened = false;
            try {
                channel.setInputStream(input);
                output = new ParcelFileDescriptor.AutoCloseOutputStream(socket.dup()) {
                    @Override public void close() throws IOException {
                        try { Os.shutdown(getFD(), OsConstants.SHUT_WR); }
                        catch (Exception ignored) {}
                        super.close();
                    }
                };
                channel.setOutputStream(output);
                channel.connect(1500);
                opened = true;
            } finally {
                if (!opened) {
                    try { input.close(); } finally { if (output != null) output.close(); }
                }
            }
        } catch (Exception | LinkageError e) {
            close();
            android.util.Log.i("DeskLink", "SSH unavailable: " + e.getClass().getSimpleName());
        }
    }

    @Override public void close() {
        if (link != null) link.disconnect();
        link = null;
    }
}
