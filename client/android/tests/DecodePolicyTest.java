package org.desklink;

// 无需 Android 运行时，以每三秒的统计窗口重放解码负载。
public final class DecodePolicyTest {
    private static DecodePolicy overloaded() {
        DecodePolicy policy = new DecodePolicy(DecodePolicy.AUTO);
        assert !policy.software();
        assert !policy.sample(39, 40000, 68000, false);
        assert policy.sample(43, 52000, 60000, false);
        assert policy.software();
        return policy;
    }

    public static void main(String[] args) {
        DecodePolicy stable = new DecodePolicy(DecodePolicy.AUTO);
        for (int i = 0; i < 5; i++) {
            // 低帧率但客户端队列为空，或仅有一个拥塞窗口，都不切换。
            assert !stable.sample(20, 1000, 8500, false);
            assert !stable.sample(41, 60000, 65000, false);
            assert !stable.sample(60, 20000, 48000, false);
            assert !stable.sample(41, 60000, 65000, true);
        }
        assert !stable.software();

        DecodePolicy faster = overloaded();
        assert !faster.sample(40, 55000, 80000, false);
        assert !faster.sample(56, 5000, 31000, false);
        assert faster.software();
        assert faster.sample(56, 5000, 31000, true);
        assert !faster.software();

        DecodePolicy slower = overloaded();
        assert slower.sample(24, 85000, 116000, false);
        assert !slower.software();
        for (int i = 0; i < 8; i++) assert !slower.sample(34, 40000, 58000, false);
        DecodePolicy queued = overloaded();
        assert !queued.sample(50, 80000, 70000, false);
        assert queued.sample(50, 80000, 70000, false);
        assert !queued.software();

        DecodePolicy manual = new DecodePolicy(DecodePolicy.HARDWARE);
        for (int i = 0; i < 5; i++) assert !manual.sample(30, 34000, 81000, false);
        assert !manual.software();
        DecodePolicy cpu = new DecodePolicy(DecodePolicy.SOFTWARE);
        assert cpu.software();
        cpu.reject();
        assert !cpu.software();
        System.out.println("DecodePolicy OK");
    }
}
