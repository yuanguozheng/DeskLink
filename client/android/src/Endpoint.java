package org.desklink;

import java.net.Inet6Address;
import java.net.InetAddress;
import java.util.Locale;

// 裸 IPv6 始终视为完整地址，显式端口使用 [IPv6]:port，避免误截最后一段。
record Endpoint(String host, int port) {
    static Endpoint parse(String input) {
        return parse(input, 49215);
    }

    static Endpoint parse(String input, int fallback) {
        String s = input.trim(), host = s, port = String.valueOf(fallback);
        if (s.startsWith("[")) {
            int end = s.indexOf(']');
            if (end < 2 || !s.substring(1, end).contains(":")) return null;
            host = s.substring(1, end);
            if (end + 1 < s.length()) {
                if (s.charAt(end + 1) != ':') return null;
                port = s.substring(end + 2);
            }
        } else if (s.contains(":") && s.indexOf(':') == s.lastIndexOf(':')) {
            host = s.substring(0, s.indexOf(':'));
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
        return n >= 1 && n <= 65535 ? new Endpoint(host, n) : null;
    }

    String address() {
        return (host.contains(":") ? "[" + host + "]" : host) + ":" + port;
    }

    String profile() {
        return "login:" + address() + "/";
    }

    static String platform(String banner, String output) {
        if (banner.contains("OpenSSH_for_Windows")) return "win://";
        for (String line : output.split("\\R")) {
            String os = line.trim();
            if (os.equals("Linux")) return "";
            if (os.equals("Darwin")) return "mac://";
            if (os.startsWith("MINGW") || os.startsWith("MSYS") || os.startsWith("CYGWIN"))
                return "win://";
        }
        return null;
    }
}
