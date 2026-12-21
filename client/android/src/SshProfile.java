package org.desklink;

import java.util.Map;

// 只匹配同一地址上曾确认过指纹的设备密钥登录。绝不猜用户名或读取保存的密码。
record SshProfile(String host, int port, String user, String pin, int platform) {
    static SshProfile find(Endpoint ep, Map<String, ?> prefs) {
        if (ep.explicit()) return null;
        String host = ep.host();
        String lastPort = host.equals(prefs.get("host")) ? (String) prefs.get("port") : null;
        if (lastPort == null) lastPort = "22";
        SshProfile match = null;
        String prefix = "pin:" + host + ":";
        for (String name : prefs.keySet()) {
            if (!name.startsWith(prefix)) continue;
            String suffix = name.substring(prefix.length());
            if (!suffix.matches("[1-9][0-9]{0,4}")) continue;
            int port = Integer.parseInt(suffix);
            if (port > 65535) continue;
            String id = "login:" + new Endpoint(host, port).address() + "/";
            boolean legacy = !prefs.containsKey(id + "user") && host.equals(prefs.get("host"))
                    && suffix.equals(lastPort);
            if (!Boolean.TRUE.equals(prefs.get(legacy ? "deviceKey" : id + "device"))) continue;
            if (!(prefs.get(legacy ? "user" : id + "user") instanceof String user)
                    || !user.matches("[a-zA-Z0-9_][a-zA-Z0-9._-]{0,254}")) continue;
            if (!(prefs.get(name) instanceof String pin) || !pin.matches("SHA256:[A-Za-z0-9+/]{43}")) continue;
            int platform = prefs.get(id + "platform") instanceof Integer n ? n : 0;
            SshProfile candidate = new SshProfile(host, port, user, pin, platform);
            if (suffix.equals(lastPort)) return candidate;
            if (match == null || port == 22) match = candidate;
        }
        return match;
    }
}
