#!/usr/bin/env python3
"""Measure a TapShift release executable on Linux; results are printed as JSON."""
import argparse
import collections
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import tempfile
import time


def distribution(numbers):
    values = sorted(numbers)
    return {
        "min": round(values[0], 3),
        "p50": round(statistics.median(values), 3),
        "p95": round(values[math.ceil(0.95 * len(values)) - 1], 3),
        "max": round(values[-1], 3),
    }


def cli(binary, action, runs):
    wall_ms = []
    peak_kib = []
    outcomes = collections.Counter()
    for _ in range(runs):
        with tempfile.TemporaryFile() as output:
            actions = [(os.POSIX_SPAWN_DUP2, output.fileno(), fd) for fd in (1, 2)]
            start = time.perf_counter_ns()
            pid = os.posix_spawn(binary, [binary, action], os.environ, file_actions=actions)
            _, status, usage = os.wait4(pid, 0)
            wall_ms.append((time.perf_counter_ns() - start) / 1e6)
            peak_kib.append(usage.ru_maxrss)
            output.seek(0)
            message = output.read().decode("utf-8", "replace").strip()
            outcomes[(os.waitstatus_to_exitcode(status), message)] += 1
    return {
        "runs": runs,
        "wall_ms": distribution(wall_ms),
        # Linux includes the largest RSS of descendants reaped by the command.
        "wait4_maxrss_kib": distribution(peak_kib),
        "outcomes": [{"exit": code, "output": message, "count": n}
                     for (code, message), n in outcomes.items()],
    }


def sample(pid):
    proc = Path("/proc", str(pid))
    # comm (field 2) is parenthesized and may contain spaces.
    fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
    cpu_ticks = int(fields[11]) + int(fields[12])  # utime + stime (fields 14, 15)
    memory = {}
    for line in (proc / "smaps_rollup").read_text().splitlines():
        key, value = line.split(":", 1) if ":" in line else ("", "")
        if key in ("Rss", "Pss"):
            memory[key] = int(value.split()[0])
    return time.perf_counter(), cpu_ticks, memory


def gui(binary, seconds):
    # On a Wayland desktop, require the native Wayland path for this child only.
    env = os.environ.copy()
    if env.get("WAYLAND_DISPLAY"):
        env.pop("DISPLAY", None)
    with tempfile.TemporaryFile() as log:
        proc = subprocess.Popen([binary], stdin=subprocess.DEVNULL, stdout=log,
                                stderr=subprocess.STDOUT, env=env)
        try:
            time.sleep(3)
            samples = []
            for index in range(seconds + 1):
                if proc.poll() is not None:
                    log.seek(0)
                    raise RuntimeError(f"TapShift exited with {proc.returncode}: "
                                       + log.read(2000).decode("utf-8", "replace"))
                samples.append(sample(proc.pid))
                if index < seconds:
                    time.sleep(1)
            render_nodes = set()
            for fd in Path("/proc", str(proc.pid), "fd").iterdir():
                try:
                    path = os.readlink(fd)
                except FileNotFoundError:
                    continue
                if path.startswith("/dev/dri/"):
                    render_nodes.add(path)
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        log.seek(0)
        lines = log.read().decode("utf-8", "replace").splitlines()
    elapsed = samples[-1][0] - samples[0][0]
    ticks = samples[-1][1] - samples[0][1]
    return {
        "warmup_seconds": 3,
        "sample_count": len(samples),
        "elapsed_seconds": round(elapsed, 3),
        "cpu_percent_of_one_core": round(100 * ticks / os.sysconf("SC_CLK_TCK") / elapsed, 3),
        "rss_kib": distribution([memory["Rss"] for _, _, memory in samples]),
        "pss_kib": distribution([memory["Pss"] for _, _, memory in samples]),
        "render_nodes": sorted(render_nodes),
        "wayland_display": env.get("WAYLAND_DISPLAY"),
        "startup_log": [line for line in lines if any(
            term in line.lower() for term in ("vulkan", "adapter", "renderer"))],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="path to the release TapShift executable")
    actions = parser.add_subparsers(dest="action", required=True)
    for action in ("doctor", "probe"):
        actions.add_parser(action).add_argument("--runs", type=int, default=30)
    actions.add_parser("gui").add_argument("--seconds", type=int, default=60)
    args = parser.parse_args()
    if sys.platform != "linux" or min(vars(args).get("runs", 1), vars(args).get("seconds", 1)) < 1:
        parser.error("requires Linux and a positive sample length")
    binary = str(args.binary.resolve(strict=True))
    data = gui(binary, args.seconds) if args.action == "gui" else cli(binary, args.action, args.runs)
    print(json.dumps({"kernel": platform.release(), "architecture": platform.machine(),
                      "action": args.action, **data}, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
