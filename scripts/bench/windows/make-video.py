#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Create a 12-second 4K60 clip with a frame identifier inside each picture."""
import argparse
from fractions import Fraction
import json
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--input', help='Optional existing 3840x2160, 60fps, 720-frame clip')
parser.add_argument('--output', default='DLScene-video.mp4')
args = parser.parse_args()
if args.input:
    info = json.loads(subprocess.check_output([
        'ffprobe', '-v', 'error', '-select_streams', 'v:0', '-show_entries',
        'stream=width,height,avg_frame_rate,nb_frames', '-of', 'json', args.input]))['streams'][0]
    if (info['width'], info['height']) != (3840, 2160) or Fraction(info['avg_frame_rate']) != 60 or int(info.get('nb_frames', 0)) != 720:
        raise SystemExit('Input must be native 3840x2160, 60fps and 720 frames; no upscaling or frame duplication is used.')
    source = ['-i', args.input]
else:
    source = ['-f', 'lavfi', '-i', 'testsrc2=size=3840x2160:rate=60', '-t', '12']
filters = ['drawbox=x=0:y=0:w=768:h=32:color=black:t=fill']
for bit in range(48):
    expr = None
    if bit < 16:
        if not (0xd35a >> bit) & 1:
            continue
    elif bit < 40:
        expr = f'mod(floor((n+3145728)/{1 << (bit-16)}),2)'
    else:
        k = bit-40
        expr = f'mod(floor((n+3145728)/{1 << k})+floor((n+3145728)/{1 << (k+8)})+floor((n+3145728)/{1 << (k+16)})+{(0xa5 >> k) & 1},2)'
    filters.append(f'drawbox=x={bit*16}:y=0:w=16:h=32:color=white:t=fill' +
                   (f":enable='{expr}'" if expr else ''))
subprocess.run(['ffmpeg', '-nostdin', '-hide_banner', '-y', *source,
                '-vf', ','.join(filters), '-an', '-c:v', 'libx264', '-preset', 'veryfast',
                '-crf', '18', '-g', '60', '-pix_fmt', 'yuv420p', '-fps_mode', 'passthrough',
                args.output], check=True)
