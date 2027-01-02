#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""真实桌面测量的离线计数回归。"""
from pathlib import Path
import runpy
import tempfile
import unittest


module = runpy.run_path(str(Path(__file__).with_name("live-analyze.py")))
run = module["run"]
analyze = module["analyze"]
LOG = """live_window w=3840 h=2160 seconds=10
rx_mode id=1 udp=0 budget=75
rx_mode id=4 udp=1 budget=75
rx_mode id=6 udp=1 budget=84
rx_loss id=7 missing=1
rx_mode id=8 udp=0 budget=63
rx_mode id=9 udp=0 budget=56
rx_mode id=10 udp=1 budget=56
win_video id=1 tick=16667
live_end result=Ok(0)"""


def source(scene=1, scale=1, base=0):
    return "\n".join(f"source scene={scene} id={i} start_us={base+round(i*scale*1e6/60)} shown_us=0"
                     for i in range(60))


def samples(ids, scene=1, base=0):
    return "\n".join(f"window valid=1 scene={scene} id={i} source_us={base+round(j*1e6/60)}"
                     for j, i in enumerate(ids))


class LiveStats(unittest.TestCase):
    def test_client_latency_uses_acquisition_qpc_and_unique_markers(self):
        win = """window start=0 freq=10000000
render_marker wire=5 scene=1 id=0
render_marker wire=6 scene=1 id=1
render_marker wire=7 scene=1 id=1
render_marker wire=8 scene=1 id=2
window valid=1 scene=1 id=0 got=1200000 source_us=132000
window valid=1 scene=1 id=1 got=1366667 source_us=148667
window valid=1 scene=1 id=2 got=1533333 source_us=165333
"""
        log = LOG.replace("win_video id=1 tick=16667", """gpu_clock epoch_us=100000
win_video id=5 tick=16667 arrival=2000 present=9000 status=0x0 hw=1
win_video id=6 tick=16667 arrival=17000 present=24000 status=0x0 hw=1
win_video id=7 tick=16667 arrival=25000 present=33000 status=0x0 hw=1
win_video id=8 tick=16667 arrival=51000 present=54000 status=0x0 hw=1""")
        data = run(source(), win, log, 1)["scenes"]["scroll"]
        latency = data["window_latency"]
        self.assertEqual((latency["matched"],latency["excluded"]), (1, 2))
        self.assertEqual(latency["arrival_to_acquire"]["p99_ms"], 18)
        self.assertEqual(latency["present_to_acquire"]["p99_ms"], 11)
        self.assertEqual((data["visible"], data["display"]["p99_ms"]), (3,16.667))
        for w,l in [(win, log+"\ngpu_clock epoch_us=200000"), (win.replace("freq=10000000","freq=0"), log),
                    (win, log.replace("status=0x0","status=0x1"))]:
            self.assertNotIn("window_latency", run(source(), w, l, 1)["scenes"]["scroll"])

    def test_pre_present_markers_never_pad_the_display_count(self):
        rows = """render_marker wire=30 scene=1 id=0
render_marker wire=31 scene=1 id=0
marker_busy wire=32
render_marker wire=33 scene=1 id=2
render_marker wire=34 scene=1 id=60
render_marker wire=35 scene=2 id=4
render_marker wire=36 scene=1
"""
        win = samples([0, 0, 1])
        result = run(source(), rows+win, LOG, 1)
        self.assertEqual(result["overall"], run(source(), win, LOG, 1)["overall"])
        self.assertEqual(result["marker_busy"], 1)
        self.assertEqual(result["scenes"]["scroll"]["markers"], {
            "before": 2, "repeated_before": 1, "wire_discontinuities": 1,
            "before_only": 1, "after_only": 1, "both": 1, "neither": 57,
        })

    def test_fixed_window_wrap_does_not_fill_unseen_positions(self):
        src = "\n".join(f"source scene=2 id={i} start_us={round(i*1e6/60)} cycle=120"
                        for i in range(180))
        ids = [i%120 for i in range(180)]
        ids[119] = 118
        stats = run(src, samples(ids,2), LOG, 3)["scenes"]["drag"]
        self.assertEqual((stats["visible"],stats["repeated"],stats["missing"]),(179,1,1))
        self.assertEqual(stats["display"]["over25"],1)
        probe = "render_marker wire=2 scene=2 id=0\n" + samples(ids, 2)
        self.assertNotIn("markers", run(src, probe, LOG, 3)["scenes"]["drag"])
        with self.assertRaises(ValueError):
            run(src,samples([115,116,115],2),LOG,3)
        with self.assertRaises(ValueError):
            run(src,samples([118],2)+"\n"+samples([2],2,1500000),LOG,3)

    def test_page_change_does_not_pad_movement_with_previous_content(self):
        src = "\n".join(f"source scene=2 id={i} start_us={round(i*1e6/60)} cycle=120 page_steps=60"
                        for i in range(180))
        ids = [120*(i//60)+i%120 for i in range(180)]
        ids[60] -= 120         # 移动到第 60 个位置，仍显示上一页
        ids[119] += 120       # 提前换页
        ids[120] -= 120       # 轨迹回绕，页号未跟上
        ids.insert(121, 240)  # 位置不变，下一次采样读到了正确内容
        del ids[45]
        stats = run(src, samples(ids, 2), LOG, 3)["scenes"]["drag"]
        pages = stats["pages"]
        self.assertEqual((stats["visible"], stats["missing"]), (177, 3))
        self.assertEqual((pages["positions"], pages["position_gaps"]), (179, 1))
        self.assertEqual((pages["matched"], pages["unmatched"]), (177, 2))
        self.assertEqual((pages["behind_without_match"], pages["ahead_without_match"]), (1, 1))
        self.assertEqual((pages["mismatch_at_boundary"], pages["mixed_at_same_position"]), (1, 1))
        self.assertEqual((pages["position_intervals"]["count"], stats["display"]["count"]), (178, 176))
        # 缺少首页、混用格式或页号超出片长时不能猜一个周期。
        for stream in ([180, 181], [0, 361]):
            with self.assertRaises(ValueError):
                run(src, samples(stream, 2), LOG, 3)
        with self.assertRaises(ValueError):
            run(src.replace(" page_steps=60", "", 1), samples(ids, 2), LOG, 3)
        empty = run(src, "", LOG, 3)["scenes"]["drag"]
        self.assertEqual(empty["pages"]["position_gaps"], 180)
        self.assertEqual(empty["visible"], 0)

    def test_missing_edges_and_invalid_or_reordered_pixels(self):
        win = samples([1, 2, 2, 1, 58, 61]) + "\nwindow valid=0 scene=1 id=59 source_us=101000"
        data = run(source(), win, LOG, 1)
        r = data["scenes"]["scroll"]
        self.assertEqual((r["fps"], r["visible"], r["missing"]), (3, 3, 57))
        self.assertEqual((r["repeated"], r["out_of_order"]), (1, 1))
        self.assertEqual((r["display"]["count"], r["display"]["over25"]), (2, 1))
        self.assertEqual((data["fallbacks"], data["loss"], data["min_budget"]), (1, 1, 56))
        self.assertEqual(r["longest_missing_run"], 55)
        self.assertEqual(data["fallback_spans"], [{"at_id": 8, "resumed_at_id": 10}])

    def test_ending_on_tcp_is_not_a_recovery(self):
        log = LOG.replace("id=10 udp=1", "id=10 udp=0")
        data = run(source(), samples(range(60)), log, 1)
        self.assertEqual(data["fallback_spans"], [{"at_id": 8, "resumed_at_id": None}])
        self.assertEqual(data["scenes"]["scroll"]["longest_missing_run"], 0)

    def test_return_delay_uses_actual_arrival_times_even_after_last_marker(self):
        log = LOG.replace("win_video id=1 tick=16667", """gpu_clock epoch_us=100000
win_video id=8 tick=16667 arrival=1100000 present=1103400 hw=1
win_video id=10 tick=16667 arrival=1345000 present=1347000 hw=1""")
        data = run(source(), samples(range(60)), log, 1)
        event = data["fallback_timing"][0]
        self.assertEqual(data["fallbacks"], 1)
        self.assertEqual(event["arrival_delta_ms"], 245)
        self.assertEqual(event["from_last_ms"], 216.667)
        self.assertEqual(data["overall"]["fps"], 60)
        missing = log.replace("win_video id=10 ", "win_video id=11 ")
        sample = run(source(), samples(range(60)), missing, 1)
        self.assertIsNone(sample["fallback_timing"][0]["arrival_delta_ms"])
        restarted = log + "\nrx_frame id=10 udp=1 budget=60 key=0\nrx_frame id=1 udp=0 budget=60 key=1"
        self.assertNotIn("fallback_timing", run(source(), samples(range(60)), restarted, 1))
        reused = log + "\nwin_video id=8 tick=16667 arrival=1455200 present=1455500 hw=1"
        self.assertIsNone(run(source(), samples(range(60)), reused, 1)["fallback_timing"])

    def test_slow_source_and_missing_entire_scene(self):
        src = source(scale=2) + "\n" + source(2, base=2_000_000)
        data = run(src, samples(range(60)), LOG, 1)
        self.assertAlmostEqual(data["scenes"]["scroll"]["fps"], 30.25, places=2)
        self.assertEqual(data["scenes"]["drag"]["fps"], 0)
        self.assertEqual(data["scenes"]["drag"]["longest_missing_run"], 60)
        self.assertEqual(data["overall"]["fps"], 20)
        self.assertIsNone(data["scenes"]["drag"]["display"]["p99_ms"])

    def test_zero_elapsed_or_incomplete_run_is_rejected(self):
        win = samples(range(60))
        with self.assertRaises(ValueError):
            run(source(), win, LOG, 2)
        with self.assertRaises(ValueError):
            run(source(), win, LOG.split("live_end")[0], 1)
        with self.assertRaises(ValueError):
            run(source(), win + "\n" + samples([0], 2), LOG, 0)
        with self.assertRaises(ValueError):
            run(source(), samples([1]) + "\n" + samples([2]), LOG, 1)
        with self.assertRaises(ValueError):
            run(source() + "\n" + source(2), win, LOG, 1)

    def test_input_pts_do_not_count_as_visible_or_hide_a_player_stall(self):
        clip = source(3).replace("shown_us=0", "shown_us=0 media_pts=1")
        win = samples(range(55), scene=3)
        elapsed = "\nplayback scene=3 elapsed_us=1250000"
        data = run(clip+elapsed, win, LOG, 1)
        self.assertEqual(data["overall"]["fps"], 44)
        self.assertEqual(data["scenes"]["video"]["missing"], 5)
        self.assertEqual(data["scenes"]["video"]["player_s"], 1.25)
        self.assertNotIn("generator", data["scenes"]["video"])
        for bad in [clip, source()+elapsed, clip+elapsed+elapsed]:
            with self.assertRaises(ValueError):
                run(bad, win, LOG, 1)

    def test_transitions_and_independent_runs(self):
        with tempfile.TemporaryDirectory() as folder:
            bases = [Path(folder, "a"), Path(folder, "b")]
            for base in bases:
                base.with_suffix(".src").write_text(source() + "\n" + source(2, base=1_000_000))
                base.with_suffix(".out").write_text(samples(range(60)) + "\n"
                                                     + samples(range(60), 2, 1_500_000))
                base.with_suffix(".log").write_text(LOG)
            data = analyze(bases, 1)
            self.assertEqual(data["runs"][0]["including_transitions"]["over25"], 1)
            self.assertEqual(data["runs"][0]["including_transitions"]["over100"], 1)
            self.assertEqual(data["runs"][0]["overall"]["fps"], 48)
            self.assertEqual(data["pooled"]["scroll"]["display"]["count"], 118)
            self.assertEqual(data["pooled"]["drag"]["display"]["p99_ms"], 16.667)
            bases[1].with_suffix(".log").write_text(LOG.replace("16667", "31250"))
            with self.assertRaises(ValueError):
                analyze(bases, 1)


if __name__ == "__main__":
    unittest.main()
