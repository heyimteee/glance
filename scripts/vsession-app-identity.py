#!/usr/bin/env python3
"""Prove the certified .dev app is the production app's code.

The final gate never launches the production bundle. It compares the two executables after
`codesign --remove-signature` (sha256) and requires Info.plist to differ only in bundle
id/name keys. A mismatch refuses certification. `--pair dev-dev` compares the fixed test app
with the measured release build, which both carry a `.dev` bundle id; the default still
requires the second app to be the production bundle.
"""
import argparse
import hashlib
import json
import plistlib
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ALLOWED_PLIST_DIFF = {
    "CFBundleIdentifier",
    "CFBundleName",
    "CFBundleDisplayName",
    "CFBundleExecutable",
    "CFBundleIconFile",
}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def app_info(path: Path):
    plist = plistlib.loads((path / "Contents/Info.plist").read_bytes())
    executable = path / "Contents/MacOS" / plist["CFBundleExecutable"]
    return plist, executable


def unsigned_hash(executable: Path, work: Path) -> str:
    copy = work / executable.name
    shutil.copy2(executable, copy)
    try:
        subprocess.run(
            ["/usr/bin/codesign", "--remove-signature", str(copy)],
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError:
        pass
    return sha256(copy)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--dev-app", required=True)
    parser.add_argument("--prod-app", required=True)
    parser.add_argument("--pair", choices=("dev-production", "dev-dev"), default="dev-production")
    parser.add_argument("--out", default=None)
    args = parser.parse_args()
    dev = Path(args.dev_app).resolve()
    prod = Path(args.prod_app).resolve()
    if not (dev / "Contents/Info.plist").is_file():
        return _fail(f"missing dev app: {dev}", args.out)
    if not (prod / "Contents/Info.plist").is_file():
        return _fail(f"missing production app: {prod}", args.out)
    dev_plist, dev_exe = app_info(dev)
    prod_plist, prod_exe = app_info(prod)
    if not str(dev_plist.get("CFBundleIdentifier", "")).startswith("com.heyimteee.glance.dev"):
        return _fail("dev app bundle id is not a .dev id", args.out)
    if args.pair == "dev-production":
        if prod_plist.get("CFBundleIdentifier") != "com.heyimteee.glance":
            return _fail("production app bundle id is not the production id", args.out)
    elif not str(prod_plist.get("CFBundleIdentifier", "")).startswith(
        "com.heyimteee.glance.dev"
    ):
        return _fail("second app bundle id is not a .dev id", args.out)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        (work / "dev").mkdir()
        (work / "prod").mkdir()
        dev_hash = unsigned_hash(dev_exe, work / "dev")
        prod_hash = unsigned_hash(prod_exe, work / "prod")
    plist_diff = sorted(
        key
        for key in set(dev_plist) | set(prod_plist)
        if dev_plist.get(key) != prod_plist.get(key)
    )
    unexpected = [key for key in plist_diff if key not in ALLOWED_PLIST_DIFF]
    passed = dev_hash == prod_hash and not unexpected
    payload = {
        "passed": passed,
        "pair": args.pair,
        "dev": {"app": str(dev), "bundle": dev_plist.get("CFBundleIdentifier"),
                "executable_sha256": dev_hash},
        "production": {"app": str(prod), "bundle": prod_plist.get("CFBundleIdentifier"),
                       "executable_sha256": prod_hash},
        "plist_diff": plist_diff,
        "unexpected_plist_diff": unexpected,
    }
    _write(args.out, payload)
    if passed:
        print(
            f"APP IDENTITY PASS dev={dev_hash[:16]} production={prod_hash[:16]} "
            f"plist_diff={plist_diff}"
        )
        return 0
    print(
        f"APP IDENTITY FAIL code_equal={dev_hash == prod_hash} "
        f"unexpected_plist={unexpected}",
        file=sys.stderr,
    )
    return 1


def _fail(reason, out):
    _write(out, {"passed": False, "reason": reason})
    print(f"APP IDENTITY FAIL {reason}", file=sys.stderr)
    return 1


def _write(path, payload):
    if not path:
        return
    try:
        Path(path).write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    except OSError:
        pass


if __name__ == "__main__":
    sys.exit(main())
