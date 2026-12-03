#!/usr/bin/env python3
"""Turn the raw pictures written by `cargo test -p pos-admin-ui --test shots` into PNG files.
    python3 scripts/shots.py /tmp/shots
"""
import os
import sys
from PIL import Image

folder = sys.argv[1] if len(sys.argv) > 1 else "/tmp/shots"
for name in sorted(os.listdir(folder)):
    if name.endswith(".rgb"):
        raw = open(os.path.join(folder, name), "rb").read()
        header, _, pixels = raw.partition(b"\n")
        w, h = map(int, header.split())
        Image.frombytes("RGB", (w, h), pixels).save(os.path.join(folder, name[:-4] + ".png"))
        print(name[:-4] + ".png")
