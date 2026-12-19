#!/usr/bin/env python3
"""用 Android 15 SurfaceFlinger 的实际呈现时间戳测量桌面显示间隔。只读，不采集画面。"""
import argparse
import re
from statistics import median
import subprocess
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("-s", "--serial", help="adb 设备序列号")
    parser.add_argument("--seconds", type=int, default=20)
    args = parser.parse_args()
    adb = ["adb"] + (["-s", args.serial] if args.serial else [])

    def shell(command):
        return subprocess.check_output(adb + ["shell", command], text=True, timeout=8)

    layers = re.findall(r"(SurfaceView\[org\.desklink/org\.desklink\.Main\]\(BLAST\)#\d+)",
                        shell("dumpsys SurfaceFlinger --list"))
    if len(layers) != 1:
        raise SystemExit("找不到唯一的 DeskLink 视频图层，请先连接并保持窗口可见")

    def read():
        output = shell(f"dumpsys SurfaceFlinger --latency '{layers[0]}'")
        stamps = {}
        for line in output.splitlines()[1:]:
            fields = line.split()
            if len(fields) == 3 and fields[1].isdigit():
                present = int(fields[1])
                if 0 < present < 2**63 - 1:
                    desired = int(fields[0]) if fields[0].isdigit() else 0
                    stamps[present] = desired
        return stamps

    # 先排除历史帧，然后轮询环形缓冲区。同一次屏幕刷新只计一次。
    past = read()
    samples = {}
    end = time.monotonic() + args.seconds
    while time.monotonic() < end:
        time.sleep(0.75)
        samples.update((at, target) for at, target in read().items() if at not in past)
    stamps = sorted(samples)
    if len(stamps) < 2:
        raise SystemExit("没有足够的帧，设备可能不提供呈现时间戳或图层已切换")
    delta = sorted((b - a) / 1e6 for a, b in zip(stamps, stamps[1:]))
    # 部分设备不会上报期望时间。不可用时不要将它误报成低延迟。
    delays = [(at - target) / 1e6 for at, target in samples.items() if 0 < target <= at]
    delay = f"{median(delays):.2f}ms" if delays else "n/a"
    print(f"frames={len(stamps)} duration={sum(delta)/1000:.2f}s "
          f"fps={len(delta)*1000/sum(delta):.2f} "
          f"p50={delta[len(delta)//2]:.2f}ms p95={delta[int(len(delta)*.95)]:.2f}ms "
          f"p99={delta[int(len(delta)*.99)]:.2f}ms gaps_over_33.5ms={sum(x>33.5 for x in delta)} "
          f"desired_to_present_p50={delay}")


if __name__ == "__main__":
    main()
