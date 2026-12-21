package org.desklink;

import java.net.Inet6Address;
import java.net.InetAddress;
import java.util.Locale;

// 裸 IPv6 始终视为完整地址，显式端口使用 [IPv6]:port，避免误截最后一段。
record Endpoint(String host, int port, boolean explicit) {
    Endpoint(String host, int port) { this(host, port, false); }
    String input() { return explicit ? address() : host; }

    static Endpoint parse(String input) {
        String s = input.trim(), host = s, port = "49215";
        boolean explicit = false;
        if (s.startsWith("[")) {
            int end = s.indexOf(']');
            if (end < 2 || !s.substring(1, end).contains(":")) return null;
            host = s.substring(1, end);
            if (end + 1 < s.length()) {
                if (s.charAt(end + 1) != ':') return null;
                explicit = true;
                port = s.substring(end + 2);
            }
        } else if (s.contains(":") && s.indexOf(':') == s.lastIndexOf(':')) {
            host = s.substring(0, s.indexOf(':'));
            explicit = true;
            port = s.substring(s.indexOf(':') + 1);
        }
        if (host.length() > 255 || !port.matches("[0-9]{1,5}")) return null;
        if (host.contains(":")) {
            if (!host.matches("[0-9a-fA-F:.]+(%[a-zA-Z0-9_.-]+)?")) return null;
            try {
                if (!(InetAddress.getByName(host.split("%")[0]) instanceof Inet6Address)) return null;
            } catch (Exception invalid) {
                return null;
            }
        } else {
            if (!host.matches("[a-zA-Z0-9_][a-zA-Z0-9._-]*")) return null;
            if (host.matches("[0-9.]+") && host.chars().filter(c -> c == '.').count() == 3) {
                for (String part : host.split("\\.", -1)) {
                    if (!part.matches("0|[1-9][0-9]{0,2}") || Integer.parseInt(part) > 255)
                        return null;
                }
            }
            host = host.toLowerCase(Locale.ROOT);
        }
        int n = Integer.parseInt(port);
        return n >= 1 && n <= 65535 ? new Endpoint(host, n, explicit) : null;
    }

    static String migrate(String input) {
        Endpoint old = parse(input);
        if (old == null) return "";
        return old.port == 49215 ? old.host : old.address();
    }

    String address() {
        return (host.contains(":") ? "[" + host + "]" : host) + ":" + port;
    }

}
