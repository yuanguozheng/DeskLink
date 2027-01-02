#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Regression checks for effective-frame counting without either test machine."""
from pathlib import Path
import runpy
import tempfile
import unittest

analyze = runpy.run_path(str(Path(__file__).with_name('view-analyze.py')))


def fixture(base, drop):
    feed = ['fixture w=3840 h=2160 frames=12']
    samples = ['window start=0 freq=1000000']
    for i in range(12):
        t = round(i * 1_000_000 / 60)
        feed.append(f'feed id={i+1} qpc_us={t} late_us=0')
        scene, number = divmod(i, 4)
        if drop and i == 1:
            number = 0
        display = t + 30000 + 70000 * int(scene == 2)
        samples.append(f'window valid=1 scene={scene+1} id={number} source_us={display} '
                       f'got={display+3000} textures=1')
    samples.append('test result: ok. 1 passed')
    base.with_suffix('.log').write_text('\n'.join(feed))
    base.with_suffix('.out').write_text('\n'.join(samples))


class Analysis(unittest.TestCase):
    def test_arrival_replay_is_separate_from_fixed_rate(self):
        with tempfile.TemporaryDirectory() as folder:
            files = [Path(folder) / f'case{i}' for i in range(2)]
            for path in files:
                fixture(path, False)
            log = files[0].with_suffix('.log')
            log.write_text('playback_offsets count=12\n' + log.read_text())
            self.assertTrue(analyze['report'](files[0])['arrival_replay'])
            with self.assertRaisesRegex(AssertionError, 'mixed input scenarios'):
                analyze['aggregate'](files)

    def test_last_id_repeated_and_scene_change(self):
        with tempfile.TemporaryDirectory() as folder:
            files = [Path(folder) / f'case{i}' for i in range(2)]
            fixture(files[0], True)
            fixture(files[1], False)
            result = analyze['aggregate'](files)
            scroll = result['pooled']['scroll']
            self.assertEqual((scroll['visible'], scroll['missed'], scroll['repeated']), (7, 1, 1))
            self.assertEqual(scroll['window_p99_ms'], 33.333)
            self.assertAlmostEqual(scroll['fps'], 52.5, places=2)
            self.assertEqual(result['pooled']['video']['max_ms'], 16.667)
            self.assertGreater(result['runs'][0]['continuous']['max_ms'], 86)
            self.assertLess(result['runs'][1]['continuous']['fps'], 45)

    def test_uncalibrated_data_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            base = Path(folder) / 'invalid'
            fixture(base, False)
            path = base.with_suffix('.out')
            path.write_text(path.read_text().replace('valid=1 scene=1', 'valid=0 scene=1'))
            with self.assertRaises(ValueError):
                analyze['report'](base)

    def test_distinguish_ntsc_from_sixty_hz(self):
        with tempfile.TemporaryDirectory() as folder:
            a, b = Path(folder)/'a', Path(folder)/'b'
            fixture(a, False)
            fixture(b, False)
            with b.with_suffix('.log').open('a') as f:
                f.write('\nplayback_period numerator=1001000000 denominator=60\n')
            result = analyze['report'](b)
            self.assertEqual(result['nominal_fps'], 59.94)
            self.assertLessEqual(result['scenes']['drag']['fps'], 59.94)
            with self.assertRaises(AssertionError):
                analyze['aggregate']([a, b])


if __name__ == '__main__':
    unittest.main()
