#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Count checksummed, strictly increasing source IDs from our own WGC window."""
import argparse
from collections import defaultdict
import json
import math
from pathlib import Path
import re


def quantile(values, percentile):
    if values:
        return round(sorted(values)[math.ceil(len(values)*percentile/100)-1] / 1000, 3)


def gaps(times):
    return [b-a for a, b in zip(times, times[1:])]


def rows(text, prefix):
    for line in text.splitlines():
        if line.startswith(prefix):
            yield {k: int(v, 0) for k, v in re.findall(r'(\w+)=(-?0x[0-9a-f]+|-?\d+)\b', line)}


def report(base, pooled=None):
    output = base.with_suffix('.out').read_text(errors='replace')
    # 即便开启 --nocapture，libtest 仍会输出这条诊断。
    # 它可能在 C 标准输出缓冲区换页时插到一条采样记录中间。
    output = output.replace('test windows::view_test::replay has been running for over 60 seconds\n', '')
    timing = base.with_suffix('.log').read_text(errors='replace')
    timing = re.sub(r'media_rx_mbps peak_1ms=[\d.]+ peak_10ms=[\d.]+ peak_100ms=[\d.]+ peak_1s=[\d.]+\n','',timing)
    timing = re.sub(r'video_key_retry id=\d+\n','',timing)
    fixture = next(rows(timing, 'fixture '))
    assert fixture['w'] == 3840 and fixture['h'] == 2160
    renderer = re.search(r'^fixture .*renderer=(\w+)', timing, re.M)
    period = next(rows(timing, 'playback_period '), {'numerator': 1_000_000_000, 'denominator': 60})
    assert period['denominator'] == 60 and period['numerator'] in (1_000_000_000, 1_001_000_000)
    source_dt = period['numerator'] / (period['denominator'] * 1e9)
    assert 'test result: ok. 1 passed' in output
    freq = next(rows(output, 'window start='))['freq']
    network = next(rows(timing, 'origin '), None)
    feed = timing
    if network:
        feed = base.with_suffix('.mac').read_text(errors='replace')
        assert 'test result: ok. 1 passed' in feed
        # 早期记录将生成器的标准错误输出与 libtest 的输出合并。
        # 完整标记行可能夹在 Rust 分次写入的格式化结果中间。
        marker = r'source id=\d+ ticks=\d+\n'
        feed = re.sub(marker, '', feed) + '\n' + ''.join(re.findall(marker, feed))
        fixture['frames'] = network['frames']
    assert fixture['frames'] % 3 == 0
    n = fixture['frames']//3
    arrivals = {f['id']-1: f for f in rows(feed, 'feed ')}
    injected = {}
    if network:
        for frame in arrivals.values():
            frame['qpc_us'] += network['qpc_us']
        clock = next(rows(feed, 'clock '), None)
        for frame in rows(feed, 'source '):
            ticks = frame['ticks'] - clock['ticks']
            injected[frame['id']-1] = (network['qpc_us'] + clock['origin_us']
                + ticks * clock['numer'] / clock['denom'] / 1000)
        if injected:
            assert set(injected) == set(arrivals), 'missing encoder frames'
    assert len(arrivals) == max(arrivals)+1 and min(arrivals) == 0
    if network:
        assert len(arrivals) == fixture['frames'], 'incomplete sender trace'
    gpu = {f['id']-1: f for f in rows(timing, 'win_video id=')}
    sample = list(rows(output, 'window valid='))
    result = dict(file=base.stem, sent=len(arrivals), submissions=len(gpu),
                  renderer=renderer.group(1) if renderer else 'unknown',
                  arrival_replay='playback_offsets count=' in timing,
                  nominal_fps=round(1/source_dt, 3), partial=len(arrivals) != fixture['frames'],
                  hardware=sum(r['hw'] for r in gpu.values()),
                  invalid=sum(not s['valid'] for s in sample),
                  coalesced=sum(s['textures']-1 for s in sample),
                  scenes={})
    if network:
        paced = next(rows(feed, 'fixture_clock '), {})
        # 汇总所有接口在应用层写出的数据量。
        # 结束时最后一个不足五秒的统计周期可能尚未输出。
        peaks = re.findall(r'media_tx_mbps [^\n]*?peak_1s=([0-9.]+)', feed)
        media_paths = re.findall(r'media_path udp=(\w+)', timing + '\n' + feed)
        result.update(rtt_us=network['rtt_us'], udp=sum(s['udp'] for s in arrivals.values()),
                      paced=paced.get('paced'),
                      failovers=media_paths.count('ipv4'), reunions=media_paths.count('dual'),
                      max_reported_tx_1s_mbps=max(map(float, peaks), default=None),
                      encoded_bytes=sum(s['bytes'] for s in arrivals.values()),
                      fast=sum(s.get('fast',0) for s in arrivals.values()),
                      send_p99_ms=quantile([s['sent_us'] for s in arrivals.values()],99),
                      feedback=next(rows(feed, 'feedback ')))
    continuous = []
    for scene, label in enumerate(('scroll', 'drag', 'video'), start=1):
        start = n*(scene-1)
        end = min(n*scene, len(arrivals))
        if start >= end:
            continue
        selected, repeated = [], 0
        for row in sample:
            if row['valid'] and row['scene'] == scene:
                assert 0 <= row['id'] < end-start
                if selected and row['id'] <= selected[-1]['id']:
                    repeated += 1
                else:
                    selected.append(row)
        if len(selected) < 2:
            raise ValueError(f'{label}: missing picture identifiers')
        sources = [r['source_us'] for r in selected]
        acquired = [r['got']*1e6/freq for r in selected]
        assert min(gaps(sources)) > 0 and min(gaps(acquired)) > 0
        stream = [arrivals[j] for j in range(start, end)]
        present = [gpu[j] for j in range(start, end) if j in gpu and gpu[j]['status'] == 0]
        delay = [s['source_us'] - arrivals[start+s['id']]['qpc_us'] for s in selected]
        # 包括首尾漏掉的编号，供帧阻塞也计入有效帧率的分母。
        span = max((end-start)*source_dt, (sources[-1]-sources[0])/1e6 + source_dt,
                   (stream[-1]['qpc_us']-stream[0]['qpc_us'])/1e6+source_dt)
        continuous.extend(sources)
        buckets = dict(window=gaps(sources), callback=gaps(acquired), send_to_window=delay)
        # 仅统计成功提交且通过独立采样确认的画面。
        # QPC 记录 CPU 上 Present 返回的时刻，GPU 可能仍在处理。
        observed_flips = [(r, gpu[start+r['id']]) for r in selected
                          if gpu.get(start+r['id'], {}).get('flip_us', 0) > 0
                          and gpu[start+r['id']]['status'] == 0]
        if observed_flips:
            buckets['flip_to_window'] = [r['source_us'] - g['flip_us'] for r, g in observed_flips]
        if network:
            buckets['bytes'] = [s['bytes'] for s in stream]
        result['scenes'][label] = dict(
            sent=end-start, visible=len(selected), repeated=repeated,
            missed=end-start-len(selected), fps=round(len(selected)/span, 3),
            source_p99_ms=quantile(gaps(sources),99),
            source_p999_ms=quantile(gaps(sources),99.9),
            acquired_p99_ms=quantile(gaps(acquired),99),
            max_ms=quantile(gaps(sources),100),
            over25=sum(dt>25000 for dt in gaps(sources)),
            feed_late_p99_ms=quantile([s['late_us'] for s in stream],99),
            feed_to_window_p50_ms=quantile(delay,50),
            feed_to_window_p99_ms=quantile(delay,99),
            feed_to_sample_p50_ms=quantile([t-arrivals[start+s['id']]['qpc_us']
                                             for t, s in zip(acquired,selected)],50),
            decode_submit_p99_ms=quantile([s['decoded']-s['start'] for s in present],99),
            arrival_to_present_p99_ms=quantile([s['present']-s['arrival'] for s in present],99))
        if observed_flips:
            result['scenes'][label].update(
                flip_to_window_p50_ms=quantile(buckets['flip_to_window'],50),
                flip_to_window_p99_ms=quantile(buckets['flip_to_window'],99))
        if injected:
            encode = [arrivals[j]['qpc_us'] - injected[j] for j in range(start, end)]
            total = [t-injected[start+s['id']] for t,s in zip(acquired,selected)]
            buckets.update(encoder=encode, submit_to_sample=total,
                           submit_to_window=[t-injected[start+s['id']] for t,s in zip(sources,selected)])
            assert min(encode) >= 0 and min(total) > 0
            result['scenes'][label].update(
                source_period_p99_ms=quantile(gaps([injected[j] for j in range(start,end)]),99),
                encode_pipe_p50_ms=quantile(encode,50),
                encode_pipe_p99_ms=quantile(encode,99),
                submit_to_sample_p50_ms=quantile(total,50),
                submit_to_sample_p99_ms=quantile(total,99))
        if pooled is not None:
            bucket = pooled[label]
            for key, values in buckets.items():
                bucket[key].extend(values)
            bucket['seconds'].append(span)
            bucket['sent'].append(end-start)
            bucket['visible'].append(len(selected))
            bucket['repeated'].append(repeated)
    # 连续统计保留场景切换及视频读取器的启动成本。
    # 不同轮次之间不构造虚假的间隔。
    times = gaps(continuous)
    assert min(times) > 0
    seconds = max(len(arrivals)*source_dt, (continuous[-1]-continuous[0])/1e6+source_dt,
                  (arrivals[len(arrivals)-1]['qpc_us']-arrivals[0]['qpc_us'])/1e6+source_dt)
    result['continuous'] = dict(visible=len(continuous), fps=round(len(continuous)/seconds, 3),
                                source_p99_ms=quantile(times,99), max_ms=quantile(times,100),
                                source_p999_ms=quantile(times,99.9),
                                over25=sum(dt>25000 for dt in times))
    return result


def aggregate(bases):
    # 合并原始样本再算 P99。直接平均各轮的 P99 会掩盖偶发卡顿，
    # 还会给提前结束的测试和完整测试相同的权重。
    pooled = defaultdict(lambda: defaultdict(list))
    runs = [report(base, pooled) for base in bases]
    assert len({(r.get('paced'), 'udp' in r, r['nominal_fps'], r['renderer'], r['partial'], r['arrival_replay'])
                for r in runs}) == 1, 'mixed input scenarios'
    scenes = {}
    for label, series in pooled.items():
        sent = sum(series['sent'])
        visible = sum(series['visible'])
        seconds = sum(series['seconds'])
        item = dict(sent=sent, visible=visible, missed=sent-visible,
                    repeated=sum(series['repeated']), fps=round(visible/seconds,3),
                    over25=sum(dt>25000 for dt in series['window']),
                    max_ms=quantile(series['window'],100))
        if series['bytes']:
            item['encoded_mbps'] = round(sum(series['bytes'])*8/seconds/1e6, 2)
        item['window_p999_ms'] = quantile(series['window'],99.9)
        for k in ('window', 'callback', 'encoder', 'submit_to_window', 'submit_to_sample', 'flip_to_window'):
            if series[k]:
                for p in (50, 99):
                    item[f'{k}_p{p}_ms'] = quantile(series[k],p)
        scenes[label] = item
    return {'pooled': scenes, 'runs': runs}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('base', type=Path, nargs='+', help='Common prefix of .out and .log')
    parser.add_argument('--aggregate', action='store_true', help='Pool runs with the same input and settings')
    args = parser.parse_args()
    print(json.dumps(aggregate(args.base) if args.aggregate else [report(base) for base in args.base], indent=2))
