package org.desklink;

public final class EndpointTest {
    public static void main(String[] args) {
        assert Endpoint.parse("Office.Local").equals(new Endpoint("office.local", 49215));
        assert Endpoint.parse("old", 22).port() == 22;
        assert Endpoint.parse("10.0.2.2:22681").port() == 22681;
        assert Endpoint.parse("fd11::5").address().equals("[fd11::5]:49215");
        assert Endpoint.parse("[fd11::5]:2222").host().equals("fd11::5");
        assert Endpoint.parse("[fe80::1%wlan0]").address().equals("[fe80::1%wlan0]:49215");
        assert !Endpoint.parse("host:22").profile().equals(Endpoint.parse("host:222").profile());
        for (String value : new String[]{"", ":22", "bad user", "user@host", "ssh://host",
                "host:", "host:0", "host:65536", "[fd11::5", "[]", "[host]:22", "x:y:z",
                "999.0.0.1", "host:-1"}) {
            assert Endpoint.parse(value) == null : value;
        }
        assert Endpoint.platform("SSH-2.0-OpenSSH_for_Windows_9.5", "").equals("win://");
        assert Endpoint.platform("OpenSSH", "Darwin\r\n").equals("mac://");
        assert Endpoint.platform("OpenSSH", "welcome\nLinux\n").isEmpty();
        assert Endpoint.platform("other", "Linux; echo ok") == null;
        assert Endpoint.platform("other", "") == null;
        System.out.println("Endpoint OK");
    }
}
