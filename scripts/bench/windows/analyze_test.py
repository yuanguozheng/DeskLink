"""用已知频率验证显示统计，不需要运行远端桌面。"""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class DisplayCadence(unittest.TestCase):
    def analyze(self, lines):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "trace.log"
            # 模拟 Metal 完成回调乱序，分析必须使用原始采样时间。
            path.write_text("\n".join(reversed(lines)), encoding="utf-8")
            script = Path(__file__).with_name("analyze.py")
            return json.loads(subprocess.check_output(
                [sys.executable, script, str(path), "--video-seconds", "2"]))

    def test_independent_motion_and_two_clocks(self):
        lines = []
        # Include both endpoints of 720 intervals, even for the 30 Hz track.
        for frame in range(721):
            tick = 1_000_000 + round(frame * 1_000_000 / 60)
            us = tick + (frame % 2) * 1000
            fields = f"us={us} wall_ms={us//1000} refresh_us={tick}"
            # 标记层每两次刷新才变，白色窗口在每次刷新都移动。
            lines.append(f"scene_display id={0x200000+frame//2} {fields}")
            lines.append(f"scene_motion {fields}")
        metrics = self.analyze(lines)
        self.assertEqual(metrics["drag"]["effective_fps"], 30)
        motion = metrics["drag_motion"]
        self.assertAlmostEqual(motion["effective_fps"], 60, delta=0.02)
        self.assertEqual(motion["refresh_p99_ms"], 16.667)
        self.assertEqual(motion["p99_ms"], 17.667)
        self.assertIsNone(motion["source_ids_skipped"])

    def test_video_wrap_and_legacy_logs(self):
        lines = [f"scene_swap id={0x300000+n%120} us={round(n*1e6/60)} wall_ms=1"
                 for n in range(720)]
        metrics = self.analyze(lines)
        self.assertNotIn("drag_motion", metrics)
        self.assertNotIn("refresh_p99_ms", metrics["video"])
        self.assertEqual(metrics["video"]["source_ids_skipped"], 0)
        self.assertEqual(metrics["video"]["p99_ms"], 16.667)

    def test_tail_freeze_is_time_not_a_picture(self):
        lines = []
        for i in range(721):
            when = round(i * 1e6 / 60)
            fields = f"us={when} wall_ms={when//1000} refresh_us={when+10}"
            name = "display" if i <= 420 else "hold"
            lines.append(f"scene_{name} id={0x200000+min(i,420)} {fields}")
            action = "motion" if i <= 300 else "motion_hold"
            lines.append(f"scene_{action} {fields}")
        report = self.analyze(lines)
        self.assertEqual(report["drag"]["effective_fps"], 20)
        self.assertEqual(report["drag"]["all_effective_fps"], 35)
        self.assertEqual(report["drag"]["longest_unchanged_ms"], 4000)
        self.assertEqual(report["drag"]["observed_holds"], 240)
        self.assertEqual(report["drag"]["refresh_p99_ms"], 16.667)
        self.assertEqual(report["drag_motion"]["effective_fps"], 0)
        self.assertEqual(report["drag_motion"]["longest_unchanged_ms"], 6000)
        self.assertIsNone(report["drag_motion"]["p99_ms"])

    def test_only_holds(self):
        lines = [f"scene_hold id={0x100004} us={i*1000000} wall_ms={i*1000}"
                 for i in range(11)]
        report = self.analyze(lines)["scroll"]
        self.assertEqual(report["unique"], 0)
        self.assertEqual(report["all_effective_fps"], 0)
        self.assertEqual(report["longest_unchanged_ms"], 4000)
        self.assertNotIn("refresh_p99_ms", report)


if __name__ == "__main__":
    unittest.main()
