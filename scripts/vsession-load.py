#!/usr/bin/env python3
"""Sample other-process CPU and load average while a hidden measurement runs.

The user may be working at the Mac during hidden runs. Each sample is written to the load log
with an epoch timestamp; the summary marks the run busy instead of silently treating a
contended measurement as a product pass or fail.
"""
import argparse
import os
import subprocess
import sys
import time


def sample_other_cpu(exclude_pid: int) -> float:
    try:
        out = subprocess.run(
            ["/bin/ps", "-Ao", "pcpu=,pid="],
            capture_output=True,
            text=True,
            timeout=5,
            check=False,
        ).stdout
    except (OSError, subprocess.SubprocessError):
        return 0.0
    total = 0.0
    for line in out.splitlines():
        parts = line.split()
        if len(parts) != 2:
            continue
        try:
            cpu = float(parts[0])
            pid = int(parts[1])
        except ValueError:
            continue
        if pid == exclude_pid or pid == os.getpid():
            continue
        total += max(0.0, cpu)
    return total


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--pid", type=int, required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--interval", type=float, default=1.0)
    parser.add_argument("--stop-file", default=None)
    parser.add_argument("--busy-cpu", type=float, default=15.0)
    parser.add_argument("--busy-load", type=float, default=None)
    args = parser.parse_args()

    ncpu = os.cpu_count() or 1
    busy_load = args.busy_load if args.busy_load is not None else max(1.0, ncpu * 0.35)
    samples = 0
    busy_samples = 0
    max_cpu = 0.0
    sum_cpu = 0.0
    max_load = 0.0
    stop_file = args.stop_file

    with open(args.out, "w", encoding="utf-8") as handle:
        while True:
            if stop_file and os.path.exists(stop_file):
                break
            if not _alive(args.pid):
                break
            other = sample_other_cpu(args.pid)
            try:
                load1 = os.getloadavg()[0]
            except OSError:
                load1 = 0.0
            busy = other > args.busy_cpu or load1 > busy_load
            samples += 1
            sum_cpu += other
            max_cpu = max(max_cpu, other)
            max_load = max(max_load, load1)
            if busy:
                busy_samples += 1
            handle.write(
                f"GATE_LOAD at={int(time.time() * 1000)} other_cpu_pct={other:.2f} "
                f"load1={load1:.2f} busy={str(busy).lower()}\n"
            )
            handle.flush()
            time.sleep(args.interval)

        mean_cpu = sum_cpu / samples if samples else 0.0
        busy = busy_samples > 0
        sustained = samples > 0 and busy_samples / samples >= 0.5
        handle.write(
            f"GATE_LOAD_SUMMARY samples={samples} busy_samples={busy_samples} "
            f"sustained_busy={str(sustained).lower()} "
            f"max_other_cpu_pct={max_cpu:.2f} mean_other_cpu_pct={mean_cpu:.2f} "
            f"max_load1={max_load:.2f} busy={str(busy).lower()} "
            f"cpu_threshold={args.busy_cpu:.1f} load_threshold={busy_load:.2f}\n"
        )
        handle.flush()
    return 0


def _alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


if __name__ == "__main__":
    sys.exit(main())
