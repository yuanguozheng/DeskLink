#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Compare aligned 4K60 YUV planes after decoding a quality.c Annex B stream."""
import argparse
import csv
from fractions import Fraction
import json
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory


def metric(path, name, frames):
    values = []
    for line in path.read_text().splitlines():
        item = re.match(r"^n:\s*(\d+)\s", line)
        if not item:
            continue
        value = re.search(r"(?:^|\s)" + re.escape(name) + r":\s*([\d.+-]+|inf)(?:\s|$)", line)
        if int(item[1]) != len(values) + 1 or value is None:
            raise ValueError(f"Incorrect frame number or missing {name} in {line}")
        values.append(float(value[1]))
    if len(values) != frames:
        raise ValueError(f"Expected {frames} values for {name}, got {len(values)}")
    return values


def probe(path, *options):
    args = ["ffprobe", "-v", "error", "-select_streams", "v:0", *options, "-of", "json", str(path)]
    return json.loads(subprocess.check_output(args))


def compare(reference, encoded, out):
    stream = probe(reference, "-show_entries",
                   "stream=width,height,pix_fmt,avg_frame_rate,nb_frames")["streams"][0]
    if ((stream["width"], stream["height"]) != (3840, 2160)
            or stream["pix_fmt"] != "yuv420p" or Fraction(stream["avg_frame_rate"]) != 60):
        raise ValueError("Expected 3840x2160, 60 fps, 8-bit yuv420p")
    count = int(stream["nb_frames"])
    packets = probe(encoded, "-show_packets", "-show_entries", "packet=size")["packets"]
    if not count or len(packets) != count:
        raise ValueError(f"Reference has {count} pictures, encoded stream has {len(packets)} packets")
    # The raw input to x264 has no colour tags. Relabel both decoded planes
    # identically and reject any implicit conversion that would change samples.
    prepare = "setparams=colorspace=bt709:range=tv,settb=1/60,setpts=N,split=3"
    filters = (f"[0:v]{prepare}[a][b][c];[1:v]{prepare}[d][e][f];"
               "[d][a]psnr=stats_file=p:shortest=1[o1];"
               "[e][b]ssim=stats_file=s:shortest=1[o2];"
               "[f][c]xpsnr=stats_file=x:shortest=1[o3]")
    with TemporaryDirectory() as tmp:
        subprocess.run([
            "ffmpeg", "-nostdin", "-v", "error", "-xerror", "-noauto_conversion_filters",
            "-i", str(reference.resolve()), "-framerate", "60", "-i", str(encoded.resolve()),
            "-filter_complex", filters, "-map", "[o1]", "-map", "[o2]", "-map", "[o3]",
            "-f", "null", "-"
        ], cwd=tmp, check=True)
        psnr = metric(Path(tmp) / "p", "psnr_y", count)
        ssim = metric(Path(tmp) / "s", "Y", count)
        xpsnr = metric(Path(tmp) / "x", "XPSNR y", count)
    writer = csv.writer(out)
    writer.writerow(["frame", "bytes", "psnr_y_db", "ssim_y", "xpsnr_y_db"])
    for i, packet in enumerate(packets):
        writer.writerow([i, int(packet["size"]), psnr[i], ssim[i], xpsnr[i]])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path, help="original 4K60 MP4 with frame count")
    parser.add_argument("encoded", type=Path, help="Annex B output of quality.c")
    args = parser.parse_args()
    compare(args.reference, args.encoded, sys.stdout)
