package org.desklink;

public final class EndpointTest {
    public static void main(String[] args) {
        assert Endpoint.parse("Office.Local").equals(new Endpoint("office.local", 49215));
        assert Endpoint.parse("10.0.2.2:22681").port() == 22681;
        assert Endpoint.parse("fd11::5").address().equals("[fd11::5]:49215");
        assert Endpoint.parse("[fd11::5]:2222").host().equals("fd11::5");
        assert Endpoint.parse("[fe80::1%wlan0]").address().equals("[fe80::1%wlan0]:49215");
        for (String value : new String[]{"", ":22", "bad user", "user@host", "ssh://host",
                "host:", "host:0", "host:65536", "[fd11::5", "[]", "[host]:22", "x:y:z",
                "999.0.0.1", "host:-1"}) {
            assert Endpoint.parse(value) == null : value;
        }
        assert Endpoint.parse("fd11::5").input().equals("fd11::5");
        assert Endpoint.parse("[fd11::5]:49215").explicit();
        assert Endpoint.migrate("[fd11::5]:49215").equals("fd11::5");
        assert Endpoint.migrate("box:2222").equals("box:2222");
        var prefs = new java.util.HashMap<String, Object>();
        var ep = Endpoint.parse("fd11::10");
        String id = "login:[fd11::10]:2222/";
        prefs.put(id + "user", "alice");
        prefs.put(id + "device", true);
        assert SshProfile.find(ep, prefs) == null;
        prefs.put("pin:fd11::10:2222", "SHA256:" + "a".repeat(43));
        assert SshProfile.find(ep, prefs).port() == 2222;
        assert SshProfile.find(Endpoint.parse("[fd11::10]:49215"), prefs) == null;
        assert SshProfile.find(Endpoint.parse("fd11::1"), prefs) == null;
        prefs.put(id + "device", false);
        assert SshProfile.find(ep, prefs) == null;
        prefs.remove(id + "user");
        prefs.putAll(java.util.Map.of("host","fd11::10","user","old","port","2222","deviceKey",true));
        assert SshProfile.find(ep,prefs).user().equals("old");
        System.out.println("Endpoint and saved SSH profiles OK");
    }
}
