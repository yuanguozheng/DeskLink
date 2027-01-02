#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""汇总真实桌面链路的编号帧。仅 WGC 采到的新画面算作有效帧。"""
import argparse
import collections
import json
import math
from pathlib import Path
import re


SCENES = {1: "scroll", 2: "drag", 3: "video"}
PERIOD_US = 1_000_000 / 60


def records(data, name):
    for row in data.splitlines():
        if row.startswith(name + " "):
            yield {k: int(v, 0) for k, v in re.findall(r'(\w+)=(-?0x[0-9a-f]+|-?\d+)\b', row)}


def gaps(times):
    return [b-a for a, b in zip(times, times[1:])]


def intervals(values):
    ordered = sorted(values)
    result = {"count": len(ordered), "over25": sum(t > 25_000 for t in ordered),
              "over100": sum(t > 100_000 for t in ordered)}
    for key, p in [("p50_ms", .5), ("p95_ms", .95), ("p99_ms", .99), ("p999_ms", .999), ("max_ms", 1)]:
        result[key] = round(ordered[math.ceil(len(ordered)*p)-1]/1000, 3) if ordered else None
    return result


def summarize(source, visible, elapsed, nominal, duplicates, invalid_order):
    return {
        "generated": nominal, "visible": visible, "missing": nominal-visible,
        "repeated": duplicates, "out_of_order": invalid_order,
        "duration_s": round(elapsed/1e6, 4), "fps": round(visible*1e6/elapsed, 3),
        "display": intervals(source)
    }


def transport(frames):
    # 连接仍处于 UDP 模式时，大关键帧可能单独走可靠流。两者要分开统计。
    udp = [row for row in frames if row["udp"]]
    return dict(frames=len(frames), udp=len(udp), reliable=len(frames)-len(udp),
                reliable_keys=sum(f["key"] for f in frames if not f["udp"]),
                min_budget=min((f["budget"] for f in frames), default=None))


def fallback_spans(modes):
    # 初始 TCP 建链和 TCP 期间的码率变化不能重复计作回退。
    # 输出两次状态通知时接收端最新的帧号，时长不能按帧数假定 60 fps。
    spans = []
    for before, after in zip(modes, modes[1:]):
        if before["udp"] and not after["udp"]:
            spans.append({"at_id": after["id"], "resumed_at_id": None})
        if not before["udp"] and after["udp"] and spans:
            spans[-1]["resumed_at_id"] = after["id"]
    return spans


def fallback_timing(spans, submissions, origin, first, last):
    """模式通知附近的到帧时刻。通知与视频异步，不把它当成精确断网时长。"""
    # 通知给出接收端最新帧号。跳帧可能没有对应的提交，重连可能重用帧号。
    # 不插值，不把前后台空档假定成匀速的 60 帧。
    events = [s for s in submissions if "arrival" in s]
    if any(b["id"] <= a["id"] for a, b in zip(events, events[1:])):
        return None
    arrived = {s["id"]: origin+s["arrival"] for s in events}
    timing = []
    for span in spans:
        start = arrived.get(span["at_id"])
        end = arrived.get(span["resumed_at_id"])
        timing.append(dict(
            **span,
            from_first_ms=None if start is None else round((start-first)/1000, 3),
            from_last_ms=None if start is None else round((start-last)/1000, 3),
            arrival_delta_ms=(round((end-start)/1000, 3)
                              if start is not None and end is not None and end >= start else None)))
    return timing


def window_records(source, window, positions=None):
    """按实际采样的位置展开轨迹。换页对照只输出页号和位置均正确的画面。"""
    src = list(records(source, "source"))
    formats = {(r.get("cycle", 0), r.get("page_steps", 0)) for r in src}
    if formats == {(0, 0)}:
        yield from records(window, "window")
        return
    pages = formats == {(120, 60)}
    if (not pages and formats != {(120, 0)}) or any(r["scene"] != 2 for r in src):
        raise ValueError("窗口移动的轨迹和换页编码不一致")
    last = first = None
    for row in records(window, "window"):
        if not row.get("valid") or row.get("scene") != 2:
            continue
        if pages:
            page, row["id"] = divmod(row["id"], 120)
            if page < 0 or page*60 >= len(src) or (last is None and page != 0):
                raise ValueError("换页对照的页号越界或缺少首轮锚点")
        if not 0 <= row["id"] < 120:
            raise ValueError("固定窗口位置编号无效")
        if last is None:
            first = row
        else:
            step = (row["id"] - last["id"]) % 120
            if step >= 60 or not 0 < row["source_us"] - last["source_us"] < 1e6:
                raise ValueError("窗口跨周期或逆序，无法确认实际轨迹")
            row["id"] = last["id"] + step
            if abs((row["source_us"]-first["source_us"]) -
                   (row["id"]-first["id"])*PERIOD_US) >= 1e6:
                raise ValueError("轨迹时间偏差过大，拒绝推算编号")
        last = row
        if pages:
            # 位置前进而页号落后时，仍用这个位置判定轨迹连续性。
            # 本轮不计入有效帧，后续同一位置读到正确页号时才算一次。
            if row["id"] >= len(src):
                raise ValueError("窗口位置超出预定轨迹")
            if positions is not None:
                positions.append((row["id"], page, row["source_us"]))
            if page != row["id"] // 60:
                continue
        yield row


def page_stats(positions, matched, expected, elapsed):
    """把移动位置与换页分开看。合成时间只取每个位置第一次被读到的时刻。"""
    first, behind, ahead = {}, set(), set()
    for location, page, stamp in positions:
        first.setdefault(location, stamp)
        if page < location // 60:
            behind.add(location)
        if page > location // 60:
            ahead.add(location)
    shown = list(first.values())
    if shown:
        elapsed = max(elapsed, shown[-1]-shown[0]+PERIOD_US)
    unmatched = first.keys() - matched
    return dict(positions=len(first), position_gaps=expected-len(first),
                position_fps=round(len(first)*1e6/elapsed, 3),
                position_intervals=intervals(gaps(shown)), matched=len(matched),
                unmatched=len(unmatched), behind_without_match=len(behind & unmatched),
                ahead_without_match=len(ahead & unmatched),
                mismatch_at_boundary=sum(i % 60 < 4 for i in unmatched),
                mixed_at_same_position=len((behind | ahead) & matched))


def compare_markers(markers, shown_ids, expected):
    """比较提交前与合成后各自读到的编号，不用提交记录补齐窗口缺帧。"""
    before = {r["id"] for r in markers}
    after = set(shown_ids)
    # 非阻塞读取也会漏采。网络帧号不连续仅表示两个标记之间存在缺口，
    # 不能据此断定是传输丢包、显示丢帧，或判断某个编号曾在源屏幕出现。
    return {
        "before": len(before), "repeated_before": len(markers)-len(before),
        "wire_discontinuities": sum(d != 1 for d in gaps([r["wire"] for r in markers])),
        "before_only": len(before-after), "after_only": len(after-before),
        "both": len(before & after), "neither": expected-len(before | after),
    }


def window_latency(markers, frames, submissions, epoch, frequency):
    """只校验同一 Windows 会话内能唯一对应到网络帧的画面。"""
    if frequency <= 0 or not markers or not frames:
        return None
    counts = collections.Counter(m["id"] for m in markers)
    wire = {m["id"]: m["wire"] for m in markers if counts[m["id"]] == 1}
    sent = {s["id"]: s for s in submissions}
    if len(sent) != len(submissions):
        return None
    receive, present = [], []
    for row in frames:
        s = sent.get(wire.get(row["id"]))
        if not s or s.get("status") != 0 or "got" not in row:
            continue
        # 虚拟屏的 SystemRelativeTime 可能指向下一次刷新。间隔仍用刷新
        # 时间，客户端耗时使用实际取得画面的 QPC，排除 GPU 回读和日志。
        at = row["got"]*1_000_000//frequency - epoch
        if not 0 <= s["arrival"] <= s["present"] <= at:
            continue
        receive.append(at - s["arrival"])
        present.append(at - s["present"])
    if not receive:
        return None
    return dict(matched=len(receive), excluded=len(frames)-len(receive),
                arrival_to_acquire=intervals(receive), present_to_acquire=intervals(present))


def run(source, window, log, seconds, pool=None):
    if seconds < 1 or "live_end result=Ok(0)" not in log:
        raise ValueError("需要完整的窗口采样及正数源片长")
    session = list(records(log, "live_window"))
    if len(session) != 1:
        raise ValueError("窗口日志须来自一次会话")
    submissions = list(records(log, "win_video"))
    ticks = collections.Counter(g["tick"] for g in submissions if g.get("tick", 0) > 0)
    tick = ticks.most_common(1)[0][0] if ticks else None
    modes = list(records(log, "rx_mode"))
    fallbacks = fallback_spans(modes)
    packets = list(records(log, "rx_frame"))
    epochs = list(records(log, "gpu_clock"))
    clocks = [r["freq"] for r in records(window, "window") if r.get("start") == 0 and "freq" in r]
    result = {
        "window": [session[0]["w"], session[0]["h"]], "dominant_tick_us": tick,
        "udp": any(m["udp"] for m in modes),
        "fallbacks": len(fallbacks), "fallback_spans": fallbacks,
        "loss": sum(1 for _ in records(log, "rx_loss")),
        "repair": sum(1 for _ in records(log, "rx_repair")),
        "min_budget": min((m["budget"] for m in modes), default=None),
        "scenes": {}
    }
    if packets:
        result["transport"] = transport(packets)
        result["restarts"] = sum(a["id"] >= b["id"] for a, b in zip(packets, packets[1:]))
    generated = collections.defaultdict(dict)
    expected = seconds * 60
    for row in records(source, "source"):
        group = generated[row["scene"]]
        if row["id"] in group:
            raise ValueError("源帧编号重复，请给各轮使用独立的日志")
        group[row["id"]] = row
    if not generated or not generated.keys() <= SCENES.keys():
        raise ValueError("缺少测试源或场景无效")
    playback = list(records(source, "playback"))
    source_types = {row.get("media_pts", 0) for group in generated.values() for row in group.values()}
    if source_types == {1}:
        if (set(generated) != {3} or len(playback) != 1 or playback[0].get("scene") != 3
                or playback[0].get("elapsed_us", 0) <= 0):
            raise ValueError("必须单独测量完整的本机播放器会话")
    elif source_types != {0} or playback:
        raise ValueError("不能混合媒体时间和绘制回调时间")
    frames = collections.defaultdict(list)
    markers = collections.defaultdict(list)
    if "render_marker " in window or "marker_busy " in window:
        result["marker_busy"] = sum(1 for _ in records(window, "marker_busy"))
        for row in records(window, "render_marker"):
            if (set(row) == {"wire", "scene", "id"} and row["scene"] in generated
                    and row["id"] in generated[row["scene"]]):
                markers[row["scene"]].append(row)
    repeats, reversed_ids = collections.Counter(), collections.Counter()
    previous = 0
    positions = []
    for row in window_records(source, window, positions):
        scene = row.get("scene")
        if not row.get("valid") or scene not in generated or row.get("id") not in generated[scene]:
            continue
        group = frames[scene]
        if scene < previous or (group and row["id"] < group[-1]["id"]):
            reversed_ids[scene] += 1
            continue
        if group and row["id"] == group[-1]["id"]:
            repeats[scene] += 1
            continue
        group.append(row)
        previous = scene

    continuous = []
    total_us = 0
    first_start = last_start = None
    for scene in sorted(generated):
        label = SCENES[scene]
        group = generated[scene]
        if set(group) != set(range(expected)):
            raise ValueError(f"{label} 的源片不完整，预期 {expected} 帧，收到 {len(group)} 帧")
        starts = [group[i]["start_us"] for i in range(expected)]
        if any(dt <= 0 for dt in gaps(starts)) or (last_start is not None and starts[0] <= last_start):
            raise ValueError("源场景时钟没有递增，不能合并")
        if first_start is None:
            first_start = starts[0]
        last_start = starts[-1]
        shown = [r["source_us"] for r in frames[scene]]
        # 某些屏幕不报告有效的 Metal presentedTime。绘制回调仅用于
        # 校验源场景持续时间，不能拿它替代 Windows 合成后的时间戳。
        elapsed = max(seconds*1e6, starts[-1]-starts[0]+PERIOD_US)
        if playback:
            elapsed = max(elapsed, playback[0]["elapsed_us"])
        if shown:
            elapsed = max(elapsed, shown[-1]-shown[0]+PERIOD_US)
        total_us += elapsed
        continuous.extend(shown)
        dt = gaps(shown)
        summary = summarize(dt, len(shown), elapsed, expected, repeats[scene], reversed_ids[scene])
        # 首尾漏掉的帧也算在内，区分连续缺图与分散的单帧损失。
        ids = [-1] + [r["id"] for r in frames[scene]] + [expected]
        summary["longest_missing_run"] = max(gaps(ids))-1
        if group[0].get("page_steps"):
            summary["pages"] = page_stats(positions, set(ids[1:-1]), expected, elapsed)
        # 两个采样点可能从不同的往返周期开始，固定文档的位置编号不能做集合差。
        if markers[scene] and not group[0].get("cycle"):
            summary["markers"] = compare_markers(markers[scene], ids[1:-1], expected)
        if playback:
            summary["media_pts"] = intervals(gaps(starts))
            summary["player_s"] = round(playback[0]["elapsed_us"]/1e6, 4)
        else:
            summary["generator"] = intervals(gaps(starts))
        # 提交与 WGC 合成可能相差几帧。只作同一时间段的辅助诊断，
        # 绝不以网络帧号代替水印，重连后不跨越不同纪元关联。
        if shown and len(epochs) == 1 and result.get("restarts", 0) == 0:
            origin = epochs[0]["epoch_us"]
            if "markers" in summary and len(clocks) == 1:
                latency = window_latency(markers[scene], frames[scene], submissions, origin, clocks[0])
                if latency:
                    summary["window_latency"] = latency
            section = [s for s in submissions if shown[0] <= origin+s["present"] <= shown[-1]]
            if section:
                summary["arrival"] = intervals(gaps([s["arrival"] for s in section]))
                summary["present"] = intervals(gaps([s["present"] for s in section]))
                summary["arrival_to_present"] = intervals([s["present"]-s["arrival"] for s in section])
                summary["hardware"] = sum(s["hw"] for s in section)
                if packets:
                    summary["transport"] = transport([
                        f for f in packets if section[0]["id"] <= f["id"] <= section[-1]["id"]])
        result["scenes"][label] = summary
        if pool is not None:
            stats = pool[label]
            stats["dt"].extend(dt)
            for key, value in [("visible", len(shown)), ("nominal", expected), ("elapsed", elapsed),
                               ("duplicates", repeats[scene]), ("invalid_order", reversed_ids[scene])]:
                stats[key] += value
    dt = gaps(continuous)
    if any(x <= 0 for x in dt):
        raise ValueError("WGC 时钟没有递增，不能作为显示端数据")
    result["including_transitions"] = intervals(dt)
    # 不能平均不同片长的帧率，跨场景的空挡也包含在分母中。
    span = max(total_us, last_start-first_start+PERIOD_US)
    if continuous:
        span = max(span, continuous[-1]-continuous[0]+PERIOD_US)
        if fallbacks and len(epochs) == 1 and result.get("restarts", 0) == 0:
            result["fallback_timing"] = fallback_timing(
                fallbacks, submissions, epochs[0]["epoch_us"], continuous[0], continuous[-1])
    result["overall"] = dict(generated=expected*len(generated), visible=len(continuous),
                             duration_s=round(span/1e6, 4), fps=round(len(continuous)*1e6/span, 3))
    return result


def analyze(bases, seconds):
    pool = collections.defaultdict(lambda: dict(dt=[], visible=0, nominal=0, elapsed=0,
                                                 duplicates=0, invalid_order=0))
    samples = []
    for base in bases:
        data = [base.with_suffix(ext).read_text(errors="replace") for ext in (".src", ".out", ".log")]
        samples.append(dict(tag=base.name, **run(*data, seconds, pool)))
    if len({(*x["window"], x["dominant_tick_us"]) for x in samples}) > 1:
        raise ValueError("不能合并不同的窗口尺寸或刷新周期")
    # 只合并同场景的原始间隔，不平均各轮 P99，不把两次独立连接之间的空档计入。
    return dict(runs=samples, pooled={k: summarize(source=v.pop("dt"), **v) for k, v in pool.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bases", nargs="+", type=Path, help="同名的 .src .log .out 前缀")
    parser.add_argument("--seconds", type=int, required=True, help="每个场景各自的秒数")
    args = parser.parse_args()
    print(json.dumps(analyze(args.bases, args.seconds), ensure_ascii=False, indent=2))
