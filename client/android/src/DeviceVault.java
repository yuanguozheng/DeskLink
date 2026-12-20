package org.desklink;

import android.content.Context;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.AtomicFile;
import java.io.File;
import java.io.FileOutputStream;
import java.security.KeyStore;
import java.security.SecureRandom;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

// 系统密钥不离开 Keystore。只在会话初始化时解封设备库密钥。
final class DeviceVault {
    private static final String ALIAS = "DeskLink.vault.1";
    private static native boolean install(byte[] key);
    private static boolean ready;

    static synchronized void init(Context context) throws Exception {
        if (ready) return;
        File root = context.getNoBackupFilesDir();
        AtomicFile file = new AtomicFile(new File(root, "device.wrap"));
        KeyStore store = KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        if (!store.containsAlias(ALIAS)) {
            if (file.getBaseFile().exists()) throw new java.io.IOException("设备密钥不可用");
            KeyGenerator gen = KeyGenerator.getInstance("AES", "AndroidKeyStore");
            gen.init(new KeyGenParameterSpec.Builder(ALIAS,
                    KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256).build());
            gen.generateKey();
        }
        SecretKey key = (SecretKey) store.getKey(ALIAS, null);
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        byte[] raw = new byte[32];
        try {
            if (file.getBaseFile().exists()) {
                byte[] blob = file.readFully();
                if (blob.length != 60) throw new java.io.IOException("设备密钥文件损坏");
                cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(128, blob, 0, 12));
                cipher.doFinal(blob, 12, 48, raw);
            } else {
                cipher.init(Cipher.ENCRYPT_MODE, key);
                new SecureRandom().nextBytes(raw);
                byte[] encrypted = cipher.doFinal(raw);
                FileOutputStream out = file.startWrite();
                try {
                    out.write(cipher.getIV());
                    out.write(encrypted);
                    file.finishWrite(out);
                } catch (Exception e) {
                    file.failWrite(out);
                    throw e;
                }
            }
            if (!install(raw)) throw new java.io.IOException("无法初始化设备密钥");
            ready = true;
        } finally {
            Arrays.fill(raw, (byte) 0);
        }
    }
}
