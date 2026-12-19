package org.desklink;

// 仅由会话线程调用。每个分辨率和编码组合最多试一次备选，避免反复申请关键帧。
final class DecodePolicy {
    static final int AUTO = 0, HARDWARE = 1, SOFTWARE = 2;
    final int preference;
    private boolean tried, software, trial, warming;
    private int slow, baselineFps;
    private long baselineUs;

    DecodePolicy(int preference) {
        this.preference = preference;
        software = preference == SOFTWARE;
    }

    boolean software() {
        return software;
    }

    void reject() {
        tried = true;
        trial = software = false;
        slow = 0;
    }

    // 返回值表示需要在下一个关键帧重新选择解码器。低帧率本身不能证明解码跟不上。
    boolean sample(int fps, long waitUs, long decodeUs, boolean restricted) {
        if (preference != AUTO) return false;
        if (restricted) {
            slow = 0;
            if (!software) return false;
            reject();
            return true;
        }
        long latency = waitUs + decodeUs;
        if (trial) {
            // 首个窗口包含重建和积压的关键帧。严重恶化立即回退，其他情况用稳态窗口判断。
            if (warming && fps >= baselineFps - 8 && latency < baselineUs + 50000) {
                warming = false;
                return false;
            }
            trial = false;
            if (fps >= baselineFps + 4 && latency <= baselineUs + 8000
                    || fps >= baselineFps - 1 && latency + 20000 <= baselineUs) return false;
            reject();
            return true;
        }
        if (tried) return false;
        if (fps <= 0 || fps >= 57 || waitUs < 16000 || decodeUs < 33000 || latency < 65000) {
            slow = 0;
            return false;
        }
        if (++slow == 1) {
            baselineFps = fps;
            baselineUs = latency;
            return false;
        }
        baselineFps = (baselineFps + fps) / 2;
        baselineUs = (baselineUs + latency) / 2;
        warming = trial = software = tried = true;
        return true;
    }
}
