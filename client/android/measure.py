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

    def layer():
        listing = shell("dumpsys SurfaceFlinger --list")
        roots = re.findall(
            r"(?<!Background for )SurfaceView\[org\.desklink/org\.desklink\.Main\]#(\d+) ",
            listing,
        )
        if len(roots) == 1:
            # Android 15 Surface(SurfaceControl) 可能另建一个实际持有缓冲区的子图层。
            child = re.search(r"(DeskLinkPreview#(\d+)) parentId=" + roots[0] + r"\b", listing)
            if child:
                leaf = re.search(r"(bbq-wrapper#\d+) parentId=" + child[2] + r"\b", listing)
                return leaf[1] if leaf else child[1]
        layers = re.findall(
            r"(SurfaceView\[org\.desklink/org\.desklink\.Main\]\(BLAST\)#\d+)", listing
        )
        if len(layers) != 1:
            raise SystemExit("找不到唯一的 DeskLink 视频图层，请先连接并保持窗口可见")
        return layers[0]

    name = layer()

    def read():
        output = shell(f"dumpsys SurfaceFlinger --latency '{name}'")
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
        count = len(samples)
        samples.update((at, target) for at, target in read().items() if at not in past)
        # 硬解切到软件预览再回退时，首尾图层可能相同。
        if len(samples) == count and layer() != name:
            raise SystemExit("测量期间图层变化，请在解码器稳定后重新采样")
    if layer() != name:
        raise SystemExit("测量期间图层变化，请在解码器稳定后重新采样")
    stamps = sorted(samples)
    if len(stamps) < 2:
        raise SystemExit("没有足够的帧，设备可能不提供呈现时间戳或图层已切换")
    delta = sorted((b - a) / 1e6 for a, b in zip(stamps, stamps[1:]))
    # 部分设备不会上报期望时间。不可用时不要将它误报成低延迟。
    delays = sorted((at - target) / 1e6 for at, target in samples.items() if 0 < target <= at)
    delay = f"{median(delays):.2f}ms" if delays else "n/a"
    tail = f"{delays[int(len(delays)*.99)]:.2f}ms" if delays else "n/a"
    print(f"layer={name} frames={len(stamps)} duration={sum(delta)/1000:.2f}s "
          f"fps={len(delta)*1000/sum(delta):.2f} "
          f"p50={delta[len(delta)//2]:.2f}ms p95={delta[int(len(delta)*.95)]:.2f}ms "
          f"p99={delta[int(len(delta)*.99)]:.2f}ms max={delta[-1]:.2f}ms "
          f"gaps_over_25ms={sum(x>25 for x in delta)} gaps_over_33.5ms={sum(x>33.5 for x in delta)} "
          f"desired_to_present_p50={delay} desired_to_present_p99={tail}")


if __name__ == "__main__":
    main()
