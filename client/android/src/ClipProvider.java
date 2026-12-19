package org.desklink;

import android.content.*;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;

import java.io.*;
import java.util.UUID;

// 仅授权剪贴板当前 PNG 的只读 URI，不能访问会话文件、下载目录或其它缓存。
public final class ClipProvider extends ContentProvider {
    static final String AUTHORITY = "org.desklink.clip";

    static Uri save(Context context, byte[] png) throws IOException {
        File dir = new File(context.getCacheDir(), "clipboard");
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException();
        File file = new File(dir, UUID.randomUUID() + ".png");
        try (OutputStream out = new FileOutputStream(file)) {
            out.write(png);
        }
        File[] old = dir.listFiles();
        if (old != null) for (File previous : old) if (!file.equals(previous)) previous.delete();
        return new Uri.Builder()
                .scheme("content")
                .authority(AUTHORITY)
                .appendPath(file.getName())
                .build();
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public String getType(Uri uri) {
        return "image/png";
    }

    private File resolve(Uri uri) {
        String name = uri.getLastPathSegment();
        if (!AUTHORITY.equals(uri.getAuthority())
                || name == null
                || !name.matches("[0-9a-f-]{36}\\.png")) throw new IllegalArgumentException();
        return new File(new File(getContext().getCacheDir(), "clipboard"), name);
    }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!"r".equals(mode)) throw new FileNotFoundException();
        return ParcelFileDescriptor.open(resolve(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public Cursor query(
            Uri uri, String[] projection, String selection, String[] args, String sort) {
        File file = resolve(uri);
        String[] columns =
                projection == null
                        ? new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE}
                        : projection;
        MatrixCursor cursor = new MatrixCursor(columns);
        MatrixCursor.RowBuilder row = cursor.newRow();
        for (String c : columns)
            row.add(
                    OpenableColumns.DISPLAY_NAME.equals(c)
                            ? "DeskLink.png"
                            : OpenableColumns.SIZE.equals(c) ? file.length() : null);
        return cursor;
    }

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int update(Uri uri, ContentValues values, String s, String[] args) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int delete(Uri uri, String s, String[] args) {
        throw new UnsupportedOperationException();
    }
}
