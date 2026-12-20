package org.desklink;

import static java.nio.charset.StandardCharsets.US_ASCII;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;

import com.jcraft.jsch.Identity;

import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.security.*;
import java.security.interfaces.RSAPublicKey;
import java.util.Base64;

// 每次安装独立生成。JSch 只拿到公钥和签名结果，私钥操作由 AndroidKeyStore 完成。
final class DeviceKey implements Identity {
    private static final String ALIAS = "DeskLink.SSH.v1";
    private static final String STORE = "AndroidKeyStore";
    private final byte[] blob;
    private final PrivateKey signer;

    private DeviceKey(KeyStore store) throws Exception {
        RSAPublicKey key = (RSAPublicKey) store.getCertificate(ALIAS).getPublicKey();
        blob =
                pack(
                        "ssh-rsa",
                        key.getPublicExponent().toByteArray(),
                        key.getModulus().toByteArray());
        signer = (PrivateKey) store.getKey(ALIAS, null);
        if (signer == null) throw new IOException("本机密钥不可用");
    }

    // 连接时绝不静默换钥。只有用户明确点按生成按钮才能创建。
    static synchronized DeviceKey open(boolean create) throws Exception {
        KeyStore store = KeyStore.getInstance(STORE);
        store.load(null);
        if (!store.containsAlias(ALIAS)) {
            if (!create) throw new IOException("请先生成本机密钥，并在主机授权公钥");
            KeyPairGenerator gen =
                    KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_RSA, STORE);
            gen.initialize(
                    new KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_SIGN)
                            .setKeySize(3072)
                            .setDigests(KeyProperties.DIGEST_SHA256, KeyProperties.DIGEST_SHA512)
                            .setSignaturePaddings(KeyProperties.SIGNATURE_PADDING_RSA_PKCS1)
                            .build());
            gen.generateKeyPair();
        }
        return new DeviceKey(store);
    }

    // SSH 的字符串和正整数均以前置的四字节大端长度编码。
    private static byte[] pack(String algorithm, byte[]... parts) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        DataOutputStream out = new DataOutputStream(bytes);
        out.writeInt(algorithm.length());
        out.write(algorithm.getBytes(US_ASCII));
        for (byte[] part : parts) {
            out.writeInt(part.length);
            out.write(part);
        }
        return bytes.toByteArray();
    }

    String publicLine() {
        return "ssh-rsa " + Base64.getEncoder().encodeToString(blob) + " DeskLink-Android";
    }

    public byte[] getPublicKeyBlob() {
        return blob.clone();
    }

    public String getName() {
        return ALIAS;
    }

    public String getAlgName() {
        return "ssh-rsa";
    }

    public boolean isEncrypted() {
        return false;
    }

    public boolean setPassphrase(byte[] ignored) {
        return false;
    }

    // 清理会话不能删除跨连接使用的系统密钥。
    public void clear() {}

    public byte[] getSignature(byte[] data) {
        return null;
    }

    public byte[] getSignature(byte[] data, String algorithm) {
        String name;
        if ("rsa-sha2-512".equals(algorithm)) name = "SHA512withRSA";
        else if ("rsa-sha2-256".equals(algorithm)) name = "SHA256withRSA";
        else return null;
        try {
            Signature sig = Signature.getInstance(name);
            sig.initSign(signer);
            sig.update(data);
            return pack(algorithm, sig.sign());
        } catch (GeneralSecurityException | IOException e) {
            android.util.Log.w("DeskLink", "本机 SSH 签名失败 " + e.getClass().getSimpleName());
            return null;
        }
    }
}
