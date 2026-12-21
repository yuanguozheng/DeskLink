package org.desklink;

import static java.nio.charset.StandardCharsets.UTF_8;

import android.content.*;
import android.database.Cursor;
import android.net.Uri;
import android.os.Environment;
import android.os.ParcelFileDescriptor;
import android.os.StatFs;
import android.os.SystemClock;
import android.provider.MediaStore;
import android.provider.OpenableColumns;


import java.io.*;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.List;

// 独立的加密连接，不与视频、键鼠争用同一条可靠字节流。使用 DeskLink 的大端文件协议。
final class Transfer extends Thread {
    private static final int RATE = 80;
    private final Session owner;
    private final ContentResolver resolver;
    private final List<Uri> upload;
    private final byte[] token;
    private final String command;
    private volatile boolean cancelled;
    private volatile ParcelFileDescriptor direct;
    private volatile com.jcraft.jsch.Session ssh;

    private void closeDirect() {
        ParcelFileDescriptor socket = direct;
        if (socket == null) return;
        try {
            android.system.Os.shutdown(socket.getFileDescriptor(), android.system.OsConstants.SHUT_RDWR);
        } catch (Exception ignored) {}
        try { socket.close(); } catch (IOException ignored) {}
    }
    private long lastReport;
    private int completed;
    private final byte[] buffer = new byte[65536];

    Transfer(Session owner, ContentResolver resolver, List<Uri> upload, byte[] grant) {
        super("DeskLink-files");
        this.owner = owner;
        this.resolver = resolver;
        this.upload = upload;
        token = Arrays.copyOf(grant, 32);
        command = new String(grant, 32, grant.length - 32, UTF_8);
    }

    void cancelJob() {
        cancelled = true;
        interrupt();
        com.jcraft.jsch.Session active = ssh;
        if (active != null) new Thread(active::disconnect, "DeskLink-stop-files").start();
        closeDirect();
    }

    private void check() throws IOException {
        if (cancelled || isInterrupted()) throw new InterruptedIOException("传输已取消");
    }

    private void report(String message) {
        owner.fileProgress(this, message);
    }

    // 仅接受单个文件名。拒绝路径分隔符、空名称及非法 UTF-8，避免远程名称越过接收目录。
    static String filename(byte[] raw) throws IOException {
        String name = new String(raw, UTF_8);
        if (raw.length == 0
                || raw.length > 255
                || !Arrays.equals(raw, name.getBytes(UTF_8))
                || name.equals(".")
                || name.equals("..")
                || name.indexOf('/') >= 0
                || name.indexOf('\\') >= 0
                || name.indexOf(':') >= 0
                || name.codePoints().anyMatch(Character::isISOControl))
            throw new IOException("文件名无效");
        return name;
    }

    private byte[] stream(InputStream in, OutputStream out, long size, int i, int n)
            throws Exception {
        MessageDigest hash = MessageDigest.getInstance("SHA-256");
        long start = SystemClock.elapsedRealtime(), done = 0;
        while (done < size) {
            check();
            int read = in.read(buffer, 0, (int) Math.min(buffer.length, size - done));
            if (read < 0) throw new EOFException("文件数据不完整");
            if (read == 0) continue;
            hash.update(buffer, 0, read);
            out.write(buffer, 0, read);
            done += read;
            long now = SystemClock.elapsedRealtime();
            if (now - lastReport >= 250) {
                report(
                        (upload == null ? "接收 " : "发送 ")
                                + i
                                + "/"
                                + n
                                + " · "
                                + (int) (done * 100.0 / size)
                                + "%");
                lastReport = now;
            }
            if (upload != null) {
                long wait = done / (RATE * 125L) - (now - start);
                if (wait > 0) Thread.sleep(wait);
            }
        }
        check();
        return hash.digest();
    }

    private void sendFiles(DataInputStream in, DataOutputStream out) throws Exception {
        int n = upload.size();
        if (n == 0 || n > 256) throw new IOException("每批可发送 1 到 256 个文件");
        out.writeShort(n);
        for (int i = 0; i < n; i++) {
            check();
            Uri uri = upload.get(i);
            if (!"content".equals(uri.getScheme())) throw new IOException("请选择系统文件");
            String[] columns = {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE};
            String name;
            long size;
            try (Cursor row = resolver.query(uri, columns, null, null, null)) {
                if (row == null || !row.moveToFirst() || row.isNull(0) || row.isNull(1))
                    throw new IOException("无法读取文件大小，请先保存到本机");
                name = row.getString(0);
                size = row.getLong(1);
            }
            if (size < 0) throw new IOException("无法读取文件大小");
            byte[] raw = name.getBytes(UTF_8);
            filename(raw);
            try (InputStream src = resolver.openInputStream(uri)) {
                if (src == null) throw new IOException("无法读取文件");
                out.writeShort(raw.length);
                out.writeLong(size);
                out.write(raw);
                byte[] digest = stream(src, out, size, i + 1, n);
                if (src.read() != -1) throw new IOException("发送期间文件大小变化");
                out.write(digest);
            }
        }
        out.flush();
        if (in.readUnsignedShort() != 0x4f4b) throw new IOException("主机未确认文件校验");
        completed = n;
    }

    private void receiveFiles(DataInputStream in) throws Exception {
        report("请在远程桌面选择文件");
        int n = in.readUnsignedShort();
        if (n == 0) return;
        if (n > 256) throw new IOException("文件数量超过限制");
        for (int i = 1; i <= n; i++) {
            check();
            int length = in.readUnsignedShort();
            long size = in.readLong();
            if (length < 1 || length > 255 || size < 0) throw new IOException("文件信息无效");
            if (size
                    > new StatFs(Environment.getExternalStorageDirectory().getPath())
                                    .getAvailableBytes()
                            - (16L << 20)) throw new IOException("本机可用空间不足");
            byte[] raw = new byte[length];
            in.readFully(raw);
            String name = filename(raw);
            ContentValues values = new ContentValues();
            values.put(
                    MediaStore.MediaColumns.RELATIVE_PATH,
                    Environment.DIRECTORY_DOWNLOADS + "/DeskLink/");
            values.put(MediaStore.MediaColumns.DISPLAY_NAME, name);
            values.put(MediaStore.MediaColumns.IS_PENDING, 1);
            Uri uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
            if (uri == null) throw new IOException("无法创建下载文件");
            boolean published = false;
            try {
                byte[] digest;
                try (OutputStream out = resolver.openOutputStream(uri, "w")) {
                    if (out == null) throw new IOException("无法写入下载目录");
                    digest = stream(in, out, size, i, n);
                }
                byte[] expected = new byte[32];
                in.readFully(expected);
                if (!MessageDigest.isEqual(digest, expected))
                    throw new IOException("文件 SHA-256 校验失败");
                check();
                values.clear();
                values.put(MediaStore.MediaColumns.IS_PENDING, 0);
                if (resolver.update(uri, values, null, null) != 1)
                    throw new IOException("无法保存下载文件");
                published = true;
                completed++;
            } finally {
                if (!published) resolver.delete(uri, null, null);
            }
        }
    }

    @Override
    public void run() {
        android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_BACKGROUND);
        String result;
        try {
            report("正在建立文件通道…");
            check();
            InputStream source;
            OutputStream sink;
            if (command.startsWith("direct:")) {
                int fd = owner.fileChannel(command.substring(7));
                if (fd < 0) throw new IOException("无法建立加密文件通道");
                direct = ParcelFileDescriptor.adoptFd(fd);
                source = new FileInputStream(direct.getFileDescriptor());
                sink = new FileOutputStream(direct.getFileDescriptor());
            } else {
                SshTransport transport = owner.sshTransport();
                ssh = transport.newLink();
                check();
                ssh.connect(4000);
                check();
                ssh.setConfig("max_input_buffer_size", "2097152");
                var channel = (com.jcraft.jsch.ChannelExec) ssh.openChannel("exec");
                channel.setCommand(transport.command(command, true));
                source = channel.getInputStream();
                sink = channel.getOutputStream();
                channel.connect(4000);
            }
            DataInputStream in = new DataInputStream(new BufferedInputStream(source, 65536));
            DataOutputStream out = new DataOutputStream(new BufferedOutputStream(sink, 65536));
            check();
            out.write(token);
            out.writeByte(upload == null ? 2 : 1);
            out.writeInt(RATE);
            out.flush();
            if (upload == null) receiveFiles(in);
            else sendFiles(in, out);
            result =
                    completed == 0
                            ? "远端取消了选择"
                            : completed
                                    + " 个文件已校验 · "
                                    + (upload == null
                                            ? "本机 Download/DeskLink"
                                            : "远端 Downloads/DeskLink");
        } catch (Exception e) {
            result =
                    cancelled
                            ? "文件传输已取消"
                            : "文件传输失败 · " + (e.getMessage() == null ? "文件通道已关闭" : e.getMessage());
            if (completed > 0) result += "，已保存 " + completed + " 个";
        } finally {
            if (ssh != null) ssh.disconnect();
            closeDirect();
            Arrays.fill(token, (byte) 0);
        }
        owner.fileDone(this, result);
    }
}
