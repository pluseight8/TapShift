#!/usr/bin/env python3
"""Read guest GPU information and optionally run the independent TapShift GLES workload."""

import argparse
import json
import math
import secrets
import shlex
import socket
import statistics
import struct
import sys
import time


PACKAGE = "io.github.pluseight8.tapshiftprobe"
ACTIVITY = PACKAGE + "/.ProbeActivity"
MAX_REPLY = 16 * 1024 * 1024
ANDROID_PENDING_PRESENT = 2**63 - 1


class ProbeError(Exception):
    pass


def remaining(deadline):
    seconds = deadline - time.monotonic()
    if seconds <= 0:
        raise ProbeError("ADB operation timed out")
    return seconds


def read_exact(connection, length, deadline):
    data = bytearray()
    while len(data) < length:
        connection.settimeout(remaining(deadline))
        chunk = connection.recv(length - len(data))
        if not chunk:
            raise ProbeError("ADB closed the connection before completing its reply")
        data.extend(chunk)
    return data


def sized_response(connection, deadline):
    try:
        length = int(read_exact(connection, 4, deadline), 16)
    except ValueError as error:
        raise ProbeError("ADB sent an invalid reply length") from error
    if not 0 <= length <= 65535:
        raise ProbeError("ADB sent an invalid reply length")
    return read_exact(connection, length, deadline).decode("utf-8", "replace")


def request(connection, service, deadline):
    encoded = service.encode("utf-8")
    connection.settimeout(remaining(deadline))
    connection.sendall(f"{len(encoded):04x}".encode("ascii") + encoded)
    status = read_exact(connection, 4, deadline)
    if status == b"FAIL":
        raise ProbeError(sized_response(connection, deadline))
    if status != b"OKAY":
        raise ProbeError("ADB sent an invalid reply status")


class Guest:
    """Use the existing local ADB server and one already authorized transport."""

    @staticmethod
    def connect(deadline):
        try:
            return socket.create_connection(("127.0.0.1", 5037), min(remaining(deadline), 2))
        except ConnectionRefusedError as error:
            raise ProbeError("No ADB server is listening on 127.0.0.1:5037") from error

    def __init__(self, serial):
        deadline = time.monotonic() + 3
        with self.connect(deadline) as connection:
            request(connection, "host:devices-l", deadline)
            for line in sized_response(connection, deadline).splitlines():
                fields = line.split()
                if len(fields) < 2 or fields[0] != serial:
                    continue
                if fields[1] != "device":
                    raise ProbeError(f"ADB device {serial!r} is {fields[1]}; authorize it first")
                for field in fields[2:]:
                    transport = field.removeprefix("transport_id:")
                    if field.startswith("transport_id:") and transport.isascii() and transport.isdigit():
                        self.transport = transport
                        return
                raise ProbeError("ADB did not report a transport id for the selected device")
        raise ProbeError(f"ADB does not list the requested device {serial!r}")

    def shell(self, *args, timeout=15):
        deadline = time.monotonic() + timeout
        with self.connect(deadline) as connection:
            request(connection, f"host:transport-id:{self.transport}", deadline)
            request(connection, "shell,v2,raw:" + shlex.join(args), deadline)
            stdout = bytearray()
            stderr = bytearray()
            while True:
                stream, size = struct.unpack("<BI", read_exact(connection, 5, deadline))
                if size > MAX_REPLY - len(stdout) - len(stderr):
                    raise ProbeError(f"{args[0]} returned more than {MAX_REPLY} bytes")
                packet = read_exact(connection, size, deadline)
                if stream == 1:
                    stdout.extend(packet)
                elif stream == 2:
                    stderr.extend(packet)
                elif stream == 3 and size == 1:
                    if packet[0]:
                        detail = stderr.decode("utf-8", "replace").strip()
                        raise ProbeError(f"{args[0]} exited with code {packet[0]}: {detail}")
                    return stdout.decode("utf-8", "replace")
                else:
                    raise ProbeError("ADB sent an unexpected shell packet")


def vk_version(version):
    if not isinstance(version, (int, float)) or not 0 <= version <= 2**32 - 1:
        return None
    if int(version) != version:
        return None
    version = int(version)
    return f"{(version >> 22) & 127}.{(version >> 12) & 1023}.{version & 4095}"


def vulkan_devices(raw):
    report = json.loads(raw)
    if not isinstance(report, dict) or not isinstance(report.get("devices"), list):
        raise ProbeError("cmd gpu vkjson did not report a Vulkan device list")
    labels = ["other", "integrated", "discrete", "virtual", "cpu"]
    result = []
    for device in report["devices"]:
        properties = device.get("properties", {}) if isinstance(device, dict) else {}
        if not isinstance(properties, dict):
            continue
        if not properties.get("deviceName"):
            continue
        kind = properties.get("deviceType")
        if isinstance(kind, (int, float)) and 0 <= kind < len(labels) and int(kind) == kind:
            kind = labels[int(kind)]
        result.append({
            "name": properties["deviceName"],
            "type": kind,
            "vendor_id": properties.get("vendorID"),
            "device_id": properties.get("deviceID"),
            "api_version": vk_version(properties.get("apiVersion")),
            "driver_version_raw": properties.get("driverVersion"),
        })
    return {
        "loader_api_version": vk_version(report.get("apiVersion")),
        "devices": result,
        "incomplete_device_entries": len(report["devices"]) - len(result),
    }


def software_markers(texts):
    names = ("swiftshader", "llvmpipe", "lavapipe", "softpipe", "software rasterizer")
    lower = "".join(texts).lower()
    return [name for name in names if name in lower]


def inventory(guest):
    report = {
        "android_release": guest.shell("getprop", "ro.build.version.release").strip(),
        "android_api": guest.shell("getprop", "ro.build.version.sdk").strip(),
        "abi": guest.shell("getprop", "ro.product.cpu.abilist").strip(),
    }
    try:
        composer = guest.shell("dumpsys", "SurfaceFlinger")
        gles = next((line.strip() for line in composer.splitlines() if line.strip().startswith("GLES:")), None)
        report["surfaceflinger_gles"] = gles
        report["surfaceflinger_software_markers"] = software_markers([gles or ""])
    except (OSError, ProbeError) as error:
        report["surfaceflinger_error"] = str(error)
    try:
        report["guest_vulkan"] = vulkan_devices(guest.shell("cmd", "gpu", "vkjson"))
    except (OSError, ProbeError, ValueError) as error:
        report["guest_vulkan_error"] = str(error)
    return report


def distribution(values):
    if not values:
        return None
    values = sorted(values)
    return {
        "count": len(values),
        "min": round(values[0], 3),
        "p50": round(statistics.median(values), 3),
        "p95": round(values[math.ceil(0.95 * len(values)) - 1], 3),
        "max": round(values[-1], 3),
    }


def present_timestamps(raw):
    rows = raw.splitlines()
    first = rows[0] if rows else ""
    period = int(first) if first.isdigit() else 0
    actual = set()
    for row in rows[1:]:
        fields = row.split()
        if len(fields) != 3 or not all(field.isdigit() for field in fields):
            continue
        timestamp = int(fields[1])
        if 0 < timestamp < ANDROID_PENDING_PRESENT:
            actual.add(timestamp)
    return period, actual


def choose_layer(raw):
    prefix = f"SurfaceView[{PACKAGE}/"
    for line in raw.splitlines():
        name = line.strip()
        task, _, target = name.partition("#")
        # Waydroid names the same BLAST-backed surface by its Android task ID.
        waydroid = task.startswith("TID:") and target.startswith(PACKAGE + "/")
        if "(BLAST)" in name and (name.startswith(prefix) or waydroid):
            return name
    return None


def app_metrics(log, run):
    gles, frames, inputs = {}, None, {}
    for line in log.splitlines():
        if not line.startswith(run + " "):
            continue
        kind, _, payload = line[len(run) + 1:].partition(" ")
        if kind in ("vendor", "renderer", "version", "size", "display"):
            gles[kind] = payload
        if kind == "frames":
            count, elapsed, intervals, p50, p95, maximum = map(int, payload.split())
            frames = {
                "count": count,
                "elapsed_seconds": round(elapsed / 1e9, 3),
                "callbacks_per_second": round((count - 1) * 1e9 / elapsed, 3),
                "retained_intervals": intervals,
                "interval_ms": {"p50": round(p50 / 1e6, 3), "p95": round(p95 / 1e6, 3),
                                "max": round(maximum / 1e6, 3)},
            }
        if kind == "input":
            source, dispatch, submit = payload.split()
            dispatch, submit = int(dispatch), int(submit)
            if 0 <= dispatch <= submit:
                inputs.setdefault(source, []).append((dispatch, submit))
    return {
        "app_gles": gles,
        "app_software_markers": software_markers([gles.get("renderer", "")]),
        "draw_callbacks": frames,
        "input_ms": {
            source: {
                "guest_event_to_activity_dispatch": distribution([d for d, _ in timings]),
                "guest_event_to_gl_commands_issued": distribution([s for _, s in timings]),
            }
            for source, timings in inputs.items()
        },
    }


def workload(guest, seconds):
    if not guest.shell("pm", "path", PACKAGE).startswith("package:"):
        raise ProbeError(f"Install the open {PACKAGE} diagnostic fixture on this test device first")
    run = secrets.token_hex(8)
    launch = guest.shell("am", "start", "-S", "-W", "-n", ACTIVITY,
                         "--es", "run", run, "--ei", "seconds", str(seconds), timeout=30)
    if "Status: ok" not in launch or f"Activity: {PACKAGE}/" not in launch:
        raise ProbeError("Android did not confirm opening the diagnostic fixture: " + launch.strip())
    print(f"Touch, click, press keys or move a gamepad stick in the probe window for {seconds}s.",
          file=sys.stderr)
    name = None
    period = None
    timestamps = set()
    issue = None
    until = time.monotonic() + seconds + 2
    while time.monotonic() < until:
        try:
            name = name or choose_layer(guest.shell("dumpsys", "SurfaceFlinger", "--list"))
            if name:
                current, actual = present_timestamps(
                    guest.shell("dumpsys", "SurfaceFlinger", "--latency", name, timeout=3).strip()
                )
                period = current or period
                timestamps.update(actual)
        except (OSError, ProbeError, ValueError) as error:
            issue = str(error)
            break
        time.sleep(0.25)
    log = guest.shell("logcat", "-d", "-v", "raw", "-s", "TapShiftProbe:I")
    result = app_metrics(log, run)
    frames = sorted(timestamps)
    result["surfaceflinger"] = {
        "layer": name,
        "refresh_period_ms": round(period / 1e6, 3) if period else None,
        "present_interval_ms": distribution([
            (later - earlier) / 1e6 for earlier, later in zip(frames, frames[1:])
        ]),
        "error": issue or (None if len(frames) >= 2 else "No valid actual-present intervals"),
    }
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True, help="exact device serial from an existing ADB server")
    parser.add_argument("--workload", action="store_true", help=f"launch the installed {PACKAGE} fixture")
    parser.add_argument("--seconds", type=int, default=15, help="duration of the fixture run (3–60)")
    args = parser.parse_args()
    if not 3 <= args.seconds <= 60:
        parser.error("--seconds must be between 3 and 60")
    try:
        guest = Guest(args.serial)
        report = inventory(guest)
        if args.workload:
            report["workload"] = workload(guest, args.seconds)
        print(json.dumps(report, indent=2, ensure_ascii=False))
        if args.workload and not report["workload"]["draw_callbacks"]:
            print("TapShift probe did not report a complete workload run", file=sys.stderr)
            return 1
    except (OSError, ProbeError, ValueError) as error:
        print(f"TapShift Android probe: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
