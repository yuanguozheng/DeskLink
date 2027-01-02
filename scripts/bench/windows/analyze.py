"""Count changes in decoded scene markers, including observed holds in elapsed time."""
import argparse
import json
import re
from pathlib import Path
from typing import NamedTuple, Optional


class Sample(NamedTuple):
    phase: int
    counter: Optional[int]
    us: int
    wall: int
    age: Optional[int]
    tick: int
    changed: bool


def parse(lines):
    rows, motion = [], []
    for line in lines:
        refresh = re.search(r"\brefresh_us=(\d+)", line)
        tick = int(refresh[1]) if refresh else 0
        moved = re.search(r"scene_motion(_hold)? us=(\d+) wall_ms=(\d+)", line)
        if moved:
            motion.append(Sample(2, None, int(moved[2]), int(moved[3]), None, tick, not moved[1]))
            continue
        m = re.search(r"scene_(swap|display|hold) id=(\d+) us=(\d+) wall_ms=(\d+)", line)
        if m:
            value, at, wall = map(int, m.groups()[1:])
            age = re.search(r"\bdisplay_us=(\d+)", line)
            rows.append(Sample(value >> 20, value & 0xfffff, at, wall,
                               int(age[1]) if age else None, tick, m[1] != "hold"))
    # GPU completion can be out of order. Use the original observation clock.
    rows.sort(key=lambda v: v.us)
    motion.sort(key=lambda v: v.us)
    for i in range(1, len(rows)):
        if rows[i][:2] == rows[i-1][:2]:
            rows[i] = rows[i]._replace(changed=False)
    return rows, motion


def q(values, p):
    values = sorted(values)
    return round(values[(len(values)*p+99)//100-1]/1000, 3) if values else None


def duration(samples):
    return samples[-1].us - samples[0].us if samples else 0


def fps(samples):
    # The first sample is the baseline. A frozen suffix contributes time, no frames.
    dt = duration(samples)
    return round(sum(v.changed for v in samples[1:])*1e6/dt, 3) if dt else 0


def report(samples, modulus):
    if not samples:
        return {"unique": 0}
    a, b = samples[0].us + 5_000_000, samples[-1].us - 1_000_000
    window = [v for v in samples if a <= v.us <= b]
    stable = [v for v in window if v.changed]
    changes = [v for v in samples if v.changed]
    pairs = list(zip(stable, stable[1:]))
    gaps = [t.us-s.us for s, t in pairs]
    full = [t.us-s.us for s, t in zip(changes, changes[1:])]
    gaps_to_edges = [window[0].us, *(x.us for x in stable), window[-1].us] if window else []
    observed = [t-s for s, t in zip(gaps_to_edges, gaps_to_edges[1:])]
    missing = (sum(max(0, (t.counter-s.counter) % modulus - 1) for s, t in pairs)
               if modulus else None)
    result = dict(
        unique=len(stable), duration_s=round(duration(window)/1e6, 3),
        effective_fps=fps(window), p50_ms=q(gaps, 50), p95_ms=q(gaps, 95),
        p99_ms=q(gaps, 99), max_ms=q(gaps, 100), over25ms=sum(v > 25000 for v in gaps),
        source_ids_skipped=missing, all_unique=len(changes), first_wall_ms=samples[0].wall,
        last_wall_ms=samples[-1].wall, all_effective_fps=fps(samples),
        all_p99_ms=q(full, 99), all_max_ms=q(full, 100),
        observed_holds=len(window)-len(stable), longest_unchanged_ms=q(observed, 100),
    )
    # Only count intervals between two observed changes. A trailing hold is
    # right-censored and cannot be turned into a fictitious new frame.
    periods = [t.tick-s.tick for s, t in pairs]
    if periods and stable[0].tick > 0 and min(periods) > 0:
        result.update(refresh_p99_ms=q(periods, 99), refresh_max_ms=q(periods, 100),
                      refresh_over25ms=sum(v > 25000 for v in periods))
    ages = [v.age for v in stable if v.age is not None]
    if ages:
        result.update(display_p50_ms=q(ages, 50), display_p99_ms=q(ages, 99),
                      display_max_ms=q(ages, 100))
    return result


def main():
    parser = argparse.ArgumentParser(description="Summarize unique DeskLink display markers")
    parser.add_argument("log", type=Path)
    parser.add_argument("--video-seconds", type=int, default=12,
                        help="Match the length passed to make-video.py (default 12)")
    args = parser.parse_args()
    video_frames = args.video_seconds * 60
    if not 0 < video_frames <= 1 << 20:
        parser.error("Video duration is outside the 20-bit frame counter")
    rows, motion = parse(args.log.read_text(errors="replace").splitlines())
    out = {}
    for phase, name in enumerate(("scroll", "drag", "video", "browser"), 1):
        out[name] = report([v for v in rows if v.phase == phase],
                           video_frames if phase == 3 else 1 << 20)
    if motion:
        out["drag_motion"] = report(motion, None)
    print(json.dumps(out, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
