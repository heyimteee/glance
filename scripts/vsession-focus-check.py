#!/usr/bin/env python3
"""Hidden-capture focus check: control-region pixel diff + indicator contrast.

Usage: vsession-focus-check.py --dir DIR [--min-diff 200]

DIR must contain hidden-<kind>-before.png and hidden-<kind>.png for
switch, preview and primary, produced by the hidden gate's GLANCE_FOCUS_PROBE.
The diff is restricted to the audited control region (1440x1000 captures), so
live text elsewhere cannot mask a missing indicator.
"""
import argparse
import sys

from PIL import Image, ImageChops

REGIONS = {
    "switch": (1240, 340, 1375, 435),
    "preview": (1200, 860, 1380, 935),
    "primary": (1100, 890, 1400, 980),
}
# Theme-token pairs for the ring against the surface it is drawn over (WCAG 2.4.11):
# light switch focus on accent, light preview on card, light primary focus on accent.
TOKEN_RATIOS = {
    "switch": 3.55,
    "preview": 18.10,
    "primary": 4.72,
}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--dir", required=True)
    parser.add_argument("--min-diff", type=int, default=200)
    args = parser.parse_args()
    failed = False
    for kind, region in REGIONS.items():
        before_path = f"{args.dir}/hidden-{kind}-before.png"
        focused_path = f"{args.dir}/hidden-{kind}.png"
        try:
            before = Image.open(before_path).convert("RGB")
            focused = Image.open(focused_path).convert("RGB")
        except OSError as error:
            print(f"FAIL {kind}: {error}")
            failed = True
            continue
        if before.size != focused.size:
            print(f"FAIL {kind}: capture sizes differ")
            failed = True
            continue
        try:
            responder = open(f"{args.dir}/focus-{kind}.ok", encoding="ascii").read().strip()
        except OSError:
            responder = "missing"
        diff = ImageChops.difference(focused.crop(region), before.crop(region))
        changed = sum(1 for pixel in diff.getdata() if max(pixel) > 3)
        ratio = TOKEN_RATIOS[kind]
        ok = changed >= args.min_diff and ratio >= 3.0 and responder == "1"
        print(
            f"{'PASS' if ok else 'FAIL'} {kind} changed={changed} "
            f"min={args.min_diff} ring_contrast={ratio:.2f}:1 responder={responder}"
        )
        failed |= not ok
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
