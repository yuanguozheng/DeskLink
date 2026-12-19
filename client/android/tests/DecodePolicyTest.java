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

    private static void window() {
        DecodePolicy.Window window = new DecodePolicy.Window();
        window.submitted(10);
        window.submitted(20);
        assert !window.waitForOutput(0); // 首帧前不妨碍组件预填。
        window.output(10);
        assert !window.waitForOutput(0);
        window.submitted(30);
        assert window.waitForOutput(0);
        assert window.waitForOutput(49);
        assert !window.waitForOutput(50);
        window.submitted(40);
        window.output(30); // 即使缺少 20 的回调，也能继续推进。
        window.output(10);
        assert !window.waitForOutput(0);
        window.submitted(50);
        assert window.waitForOutput(0);
        assert !window.waitForOutput(51);
        window.submitted(60);
        window.output(40);
        assert window.waitForOutput(0);
        assert !window.waitForOutput(50);
        window.submitted(70);
        assert !window.waitForOutput(0); // 持续需要更深缓冲，交回组件调度。
        window.output(60);
        assert !window.waitForOutput(0);
        window.submitted(80);
        assert window.waitForOutput(0); // 积压消退后自动恢复。
    }

    public static void main(String[] args) {
        window();
        DecodePolicy stable = new DecodePolicy(DecodePolicy.AUTO);
        for (int i = 0; i < 5; i++) {
            // 低帧率但客户端队列为空，或仅有一个拥塞窗口，都不切换。
            assert !stable.sample(20, 1000, 8500, false);
            assert !stable.sample(41, 60000, 65000, false);
            assert !stable.sample(60, 20000, 48000, false);
            assert !stable.sample(41, 60000, 65000, true);
        }
        assert !stable.software();

        DecodePolicy limited = new DecodePolicy(DecodePolicy.AUTO);
        assert !limited.sample(46, 38216, 59909, false);
        assert limited.sample(54, 23306, 31257, false);
        assert limited.software();
        assert !limited.sample(57, 7000, 12000, false);
        assert !limited.sample(60, 500, 9000, false);
        assert limited.software();

        // 渲染回调仍有 57 fps，但实际呈现已落后，持续积压时也要允许对照。
        DecodePolicy stalled = new DecodePolicy(DecodePolicy.AUTO);
        assert !stalled.sample(46, 56658, 52028, false);
        assert stalled.sample(57, 18813, 29369, false);
        assert stalled.software();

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
