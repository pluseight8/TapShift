"""Assert real keyboard, pointer and window behaviour on a private Mutter."""
import os
from pathlib import Path
import socket
import subprocess
import sys
import time

import dbus


def start_input():
    # Fail before creating any input if invoked outside run.sh.
    if (not __debug__ or socket.gethostname() != "tapshift-input-fixture"
            or Path("/dev/input").exists() or not Path("/worker").is_file()
            or os.environ.get("HOME") != "/tmp/tester"):
        raise SystemExit("Use tools/wayland-input/run.sh")
    bus = dbus.SessionBus()
    dest = "org.gnome.Mutter.RemoteDesktop"
    owner = bus.get_name_owner(dest)
    daemon = bus.get_object("org.freedesktop.DBus", "/org/freedesktop/DBus")
    pid = dbus.Interface(daemon, "org.freedesktop.DBus").GetConnectionUnixProcessID(owner)
    if (pid != int(os.environ["COMPOSITOR_PID"])
            or os.readlink(f"/proc/{pid}/exe") != "/usr/bin/mutter"
            or Path(f"/proc/{pid}/stat").read_text().split()[3] != str(os.getppid())):
        raise SystemExit("Not the test compositor")
    desktop = bus.get_object(owner, "/org/gnome/Mutter/RemoteDesktop")
    session = dbus.Interface(desktop, dest).CreateSession()
    device = dbus.Interface(bus.get_object(owner, session), dest + ".Session")
    device.Start()
    return device


def launch(name):
    with open(name, "wb") as stream:
        return subprocess.Popen(
            [sys.executable, "-I", "-B", "/suite/receiver.py", name], stdout=stream,
            env=dict(os.environ, WAYLAND_DISPLAY=display + "/w"))


def current():
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(1)
        conn.connect(f"{os.environ['XDG_RUNTIME_DIR']}/{display}/focus")
        packet = conn.recv(5, socket.MSG_WAITALL)
    assert int.from_bytes(packet[:4], "little") == os.getpid()
    return packet[4:]


def events(name="qatouch"):
    return [line.split()[1:] for line in Path(name).read_text().splitlines()]


def until(condition):
    end = time.monotonic() + 4
    while not condition():
        if time.monotonic() > end or worker.poll() is not None or app.poll() is not None:
            raise AssertionError(events()[-15:])
        time.sleep(0.01)


def expect(record):
    until(lambda: record.split() in events()[mark:])


def drag(kind, x, y):
    def matches(ev):
        return (ev[0] == "drag-" + kind and abs(float(ev[1]) - x) < 1
                and abs(float(ev[2]) - y) < 1)
    until(lambda: any(matches(e) for e in events()[mark:]))


def press(code):
    key(code, True)
    key(code, False)


def move_to(x, y):
    # The monitor is 1280x800. Reset relative motion to its known corner.
    motion(-4096.0, -4096.0)
    time.sleep(0.07)
    motion(float(x), float(y))
    time.sleep(0.07)


def stop(process):
    process.terminate()
    process.wait(timeout=2)


remote = start_input()
key = remote.NotifyKeyboardKeycode
button = remote.NotifyPointerButton
motion = remote.NotifyPointerMotionRelative
# Ensure wl_seat has both devices before the first surface arrives.
press(30)
motion(2.0, 3.0)
worker = subprocess.Popen(["/worker", "--waydroid-input-worker"], stdout=subprocess.PIPE)
display = worker.stdout.readline().strip().decode()
assert display.startswith("tapshift-input-")
app = launch("qatouch")
try:
    mark = 0
    until(lambda: current() == b"G")
    expect("size 720 460 False")
    expect("focus True")
    press(125)
    press(126)
    press(30)
    expect("release 38")
    assert [ev for ev in events() if ev[0] in ("key", "release")] == [
        ["key", "38"], ["release", "38"]]

    mark = len(events())
    press(66)  # enable with F8
    key(17, True)
    drag("begin", 115.2, 349.6)
    drag("update", 0, -46)
    press(87)  # F11 while W is still held
    expect("size 1280 800 True")
    drag("end", 0, -46)
    key(17, False)
    press(32)
    drag("begin", 204.8, 608)
    drag("end", 80, 0)
    assert sum(ev[0] == "drag-end" for ev in events()[mark:]) == 2

    mark = len(events())
    # Mutter's animated transform outlives the xdg_toplevel configure.
    time.sleep(0.45)
    move_to(830, 412)
    button(272, True)
    drag("begin", 830, 412)
    motion(-10.0, -38.0)
    drag("update", -10, -38)
    button(272, False)
    drag("end", -10, -38)
    move_to(900, 400)
    button(273, True)
    drag("begin", 1100.8, 592)
    drag("update", 80, 0)
    button(273, False)
    drag("end", 80, 0)

    mark = len(events())
    press(87)
    expect("size 720 460 False")
    time.sleep(0.45)
    move_to(520, 330)
    key(57, True)
    drag("begin", 518.4, 372.6)
    motion(1280.0, 800.0)
    until(lambda: any(e[0] == "drag-end" for e in events()[mark:]))
    move_to(640, 400)
    key(57, False)
    press(31)
    drag("end", 0, 46)
    assert sum(ev[0] == "drag-begin" for ev in events()[mark:]) == 2

    mark = len(events())
    key(17, True)
    drag("update", 0, -46)
    other = launch("ordinary")
    try:
        until(lambda: current() == b"-")
        expect("focus False")
        drag("end", 0, -46)
        key(17, False)
        press(66)
        press(32)
        until(lambda: ["release", "40"] in events("ordinary"))
        assert ["key", "74"] in events("ordinary")
        assert not any(e[0].startswith("drag-") for e in events("ordinary"))
    finally:
        stop(other)
    until(lambda: current() == b"G")
    expect("focus True")
    press(17)
    expect("release 25")
    assert sum(e[0] == "drag-begin" for e in events()[mark:]) == 1
    print("Mutter passed: Super, F8, resize, F11, click, drag, pointer leave, focus loss")
finally:
    remote.Stop()
    stop(app)
    stop(worker)
