package org.desklink;

import static java.nio.charset.StandardCharsets.UTF_8;

import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import java.io.IOException;
import java.security.KeyStore;
import java.util.Base64;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

// 仅在会话线程访问。密码绑定已核对的主机指纹、地址、端口和账号，不能跨主机复用。
final class LoginStore {
    private static final String ALIAS = "DeskLink.Login.v1";

    private static synchronized SecretKey key(boolean create) throws Exception {
        KeyStore store = KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        if (store.containsAlias(ALIAS)) return (SecretKey) store.getKey(ALIAS, null);
        if (!create) throw new IOException("已保存的密码不可用");
        KeyGenerator gen = KeyGenerator.getInstance("AES", "AndroidKeyStore");
        gen.init(new KeyGenParameterSpec.Builder(ALIAS,
                        KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setKeySize(256)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .build());
        return gen.generateKey();
    }

    private static Cipher cipher(SharedPreferences prefs, Endpoint ep, String user, byte[] iv)
            throws Exception {
        String pin = prefs.getString("pin:" + ep.host() + ":" + ep.port(), null);
        if (pin == null) throw new IOException("缺少已核对的主机指纹");
        Cipher c = Cipher.getInstance("AES/GCM/NoPadding");
        if (iv == null) c.init(Cipher.ENCRYPT_MODE, key(true));
        else c.init(Cipher.DECRYPT_MODE, key(false), new GCMParameterSpec(128, iv));
        c.updateAAD((ep.profile() + user + "/" + pin).getBytes(UTF_8));
        return c;
    }

    static byte[] read(SharedPreferences prefs, Endpoint ep, String user) throws IOException {
        try {
            String[] parts = prefs.getString(ep.profile() + "saved", "").split(":");
            Base64.Decoder b = Base64.getDecoder();
            return cipher(prefs, ep, user, b.decode(parts[0])).doFinal(b.decode(parts[1]));
        } catch (Exception e) {
            throw new IOException("无法读取保存的密码，请在登录设置中重新输入");
        }
    }

    static String seal(SharedPreferences prefs, Endpoint ep, String user, byte[] secret)
            throws Exception {
        Cipher c = cipher(prefs, ep, user, null);
        Base64.Encoder b = Base64.getEncoder();
        return b.encodeToString(c.getIV()) + ":" + b.encodeToString(c.doFinal(secret));
    }
}
