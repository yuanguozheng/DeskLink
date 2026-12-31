#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Bundle the pinned signed driver; installation remains an administrator action."""
from pathlib import Path
from zipfile import ZipFile
import hashlib
import shutil
import sys
import urllib.request

root = Path(__file__).resolve().parent.parent
version = '26.12.3'
digest = '9238068c6288e05445381e7bfb111d71e1a554d44f5f9293d5156d181c83c066'
cache = root / 'dist' / 'vendor' / 'VirtualDisplayDriver-26.12.3-x64.zip'
if not cache.exists():
    cache.parent.mkdir(parents=True, exist_ok=True)
    url = f'https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/{version}/VirtualDisplayDriver-x64.Driver.Only.zip'
    req = urllib.request.Request(url, headers={'User-Agent': 'DeskLink-build'})
    with urllib.request.urlopen(req, timeout=60) as response:
        data = response.read(2 * 1024 * 1024)
    if hashlib.sha256(data).hexdigest() != digest:
        raise RuntimeError('Virtual display driver archive hash mismatch')
    cache.write_bytes(data)
if hashlib.sha256(cache.read_bytes()).hexdigest() != digest:
    raise RuntimeError('Cached virtual display driver archive hash mismatch')
with ZipFile(cache) as archive:
    if set(archive.namelist()) != {'MttVDD.cat', 'MttVDD.dll', 'MttVDD.inf', 'vdd_settings.xml'}:
        raise RuntimeError('Unexpected driver archive contents')
dest = Path(sys.argv[1]) / 'display-driver'
dest.mkdir(parents=True, exist_ok=True)
shutil.copyfile(cache, dest / 'driver.zip')
for name in ('LICENSE', 'README.md', 'vdd_settings.xml'):
    shutil.copyfile(root / 'third_party' / 'virtual-display-driver' / name, dest / name)
