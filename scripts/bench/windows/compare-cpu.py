"""汇总 Windows 采集子进程的 CPU 去重或 AMF 桌面呈现日志。"""
import argparse
import math
import re
from pathlib import Path

FRAME = re.compile(r"amf unique=(\d+) end_us=(\d+) cost_us=(\d+)")


def percentile(samples, q):
    return sorted(samples)[math.ceil(len(samples) * q) - 1] / 1000


PRESENT = re.compile(r"amf present=(\d+) end_us=(\d+) cost_us=(\d+) queries=(\d+) merged=(\d+)")


def summarize(paths, warmup, present=False, scene=None):
    pattern = PRESENT if present else FRAME
    queries, merged = [], 0
    source_gaps = []
    gaps, costs, conversion = [], [], []
    unmarked = duplicates = mismatches = 0
    for path in paths:
        previous = source = None
        prior_id = last_seen = None
        count = 0
        for line in path.read_text(encoding="utf-8-sig").splitlines():
            match = pattern.search(line)
            if match:
                _, end, cost, *extra = map(int, match.groups())
                if last_seen is not None and end <= last_seen:
                    raise ValueError(f"{path} 的出包时间未递增，请按采集进程拆分日志")
                last_seen = end
                if end <= warmup * 1_000_000:
                    continue
                if scene:
                    mark = re.search(r"scene=(\d+) move=(-?\d+)", line)
                    if not mark:
                        raise ValueError(f"{path} 缺少 DESKLINK_SCENE_TRACE 标记")
                    marker, moved = map(int, mark.groups())
                    if scene == "recon":
                        decoded = re.search(r"\brecon=(\d+)", line)
                        if not decoded:
                            raise ValueError(f"{path} 缺少 x264 重建标记")
                        reconstructed = int(decoded.group(1))
                        if marker and reconstructed != marker:
                            mismatches += 1
                            continue
                    if not marker or (scene == "window" and moved < 0):
                        unmarked += 1
                        continue
                    if prior_id and marker >> 20 != prior_id >> 20:
                        raise ValueError(f"{path} 含多个场景，请按场景分开")
                    if (scene == "window" and not moved) or (scene != "window" and marker == prior_id):
                        duplicates += 1
                        continue
                    prior_id = marker
                if previous is not None:
                    gaps.append(end - previous)
                    source_gaps.append(end - cost - source)
                source = end - cost
                if present:
                    queries.append(extra[0])
                    merged += extra[1]
                previous = end
                costs.append(cost)
                count += 1
            timing = re.search(r"amf read_us=\d+ conv_us=(\d+)", line)
            if timing:
                conversion.append(int(timing.group(1)))
        if count < 2:
            raise ValueError(f"{path} 缺少有效帧")
    # 每次独立启动的时间轴从零开始，不能跨日志计算间隔。
    print(f"intervals={len(gaps)} fps={len(gaps)*1e6/sum(gaps):.3f} "
          f"gap_p99_ms={percentile(gaps,.99):.3f} max_ms={max(gaps)/1000:.3f} "
          f"cost_p50_ms={percentile(costs,.5):.3f} cost_p99_ms={percentile(costs,.99):.3f}")
    print(f"source_gap_p99_ms={percentile(source_gaps,.99):.3f} "
          f"gaps_over_25ms={sum(g > 25000 for g in gaps)}")
    if present:
        print(f"dxgi_updates={len(queries)} queries_per_update={sum(queries)/len(queries):.2f} "
              f"merged={merged}")
    if scene:
        print(f"scene={scene} unmarked={unmarked} duplicates={duplicates} mismatches={mismatches}")
    if conversion:
        print(f"conv_ms={sum(conversion)/len(conversion)/1000:.3f} blocks={len(conversion)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", nargs="+", type=Path)
    parser.add_argument("--warmup", default=1.0, type=float)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--present", action="store_true", help="统计 AMF 的桌面更新，不做像素去重")
    mode.add_argument("--scene", choices=("marker", "recon", "window"),
                      help="按源帧号、源与重建帧号一致的画面或拖动窗口轮廓去重")
    args = parser.parse_args()
    summarize(args.logs, args.warmup, args.present, args.scene)
