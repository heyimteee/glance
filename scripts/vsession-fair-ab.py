#!/usr/bin/env python3
"""External-stopwatch Settings-open A/B for hidden RC vs preview2.

t0 is the driver click process start; t1 is the first `vsessionctl state` sample with a visible
GlanceSettingsWindow. Both builds go through the identical driver and sampler.
"""
import argparse
import json
import subprocess
import time

CTL = "tools/vsession/build/vsessionctl"


def ctl(*args):
    return subprocess.run([CTL, *args], capture_output=True, text=True, check=True)


def start(app, ident):
    out = subprocess.run(
        [CTL, "start", "--app", app, "--id", ident],
        capture_output=True, text=True, check=True,
    ).stdout
    return json.loads(out)["session"]


def stop():
    subprocess.run([CTL, "stop"], capture_output=True, text=True, check=False)


def settings_visible():
    try:
        out = subprocess.run([CTL, "state"], capture_output=True, text=True, timeout=2).stdout
        state = json.loads(out)
    except (subprocess.SubprocessError, ValueError):
        return False
    return any(
        window.get("class") == "GlanceSettingsWindow" and window.get("visible")
        for window in state.get("windows", [])
    )


def run_once(app, ident):
    session = start(app, ident)
    try:
        ctl("move", "900", "8", "20", )
        time.sleep(2.6)
        t0 = time.perf_counter()
        click = subprocess.Popen([CTL, "click", "1146", "26", "10", ],
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        t1 = None
        while time.perf_counter() - t0 < 5:
            if settings_visible():
                t1 = time.perf_counter()
                break
            time.sleep(0.005)
        click.wait(timeout=5)
        if t1 is None:
            t1 = time.perf_counter()
        return (t1 - t0) * 1000.0
    finally:
        stop()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--rc", required=True)
    parser.add_argument("--pv", required=True)
    parser.add_argument("--pairs", type=int, default=10)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    rows = []
    for index in range(args.pairs):
        order = [("rc", args.rc), ("pv", args.pv)]
        if index % 2:
            order.reverse()
        pair = {}
        for name, app in order:
            pair[name] = run_once(app, f"fair-{name}-{index}")
        rows.append(pair)
        print(f"pair {index} rc={pair['rc']:.2f} pv={pair['pv']:.2f}")
    rc = [row["rc"] for row in rows]
    pv = [row["pv"] for row in rows]
    with open(args.out, "w", encoding="utf-8") as handle:
        json.dump({"rc": rc, "pv": pv, "pairs": rows}, handle, indent=2)
        handle.write("\n")
    print(f"FAIR_AB pairs={len(rows)} rc_median={sorted(rc)[len(rc)//2]:.2f} "
          f"pv_median={sorted(pv)[len(pv)//2]:.2f}")


if __name__ == "__main__":
    main()
