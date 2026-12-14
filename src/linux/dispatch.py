"""One request to the distribution's Waydroid IPlatform binding.

The parent passes an already validated session, its system entry point and
one of two destinations. No intents, shell commands or app lists cross here.
"""
import logging
import os
import re
import select
import sys
import time
from types import SimpleNamespace

# Reserve a clean receipt channel before loading Waydroid. Its native
# libraries can print diagnostics to stdout while waiting for Binder.
receipt = os.dup(1)
with open(os.devnull, "wb") as silent:
    os.dup2(silent.fileno(), 1)

import dbus

sys.path.insert(0, "/usr/lib/waydroid")
from tools.interfaces import IPlatform

PLAY = "com.android.vending"
GAME = "com.supercell.brawlstars"


def finish(code):
    os.write(receipt, (code + "\n").encode("ascii"))
    raise SystemExit


def require_launcher():
    # No commands on stdin. EOF means the launcher exited during cold boot.
    if select.select([0], [], [], 0)[0]:
        raise SystemExit


def check_session(container, session_pid):
    system = dbus.SystemBus()
    if system.get_name_owner("id.waydro.Container") != container:
        finish("changed")
    manager = dbus.Interface(
        system.get_object(container, "/ContainerManager", introspect=False),
        "id.waydro.ContainerManager",
    )
    fields = manager.GetSession(timeout=4)
    if (fields.get("pid") != session_pid or fields.get("state") != "RUNNING"
            or fields.get("user_id") != str(os.getuid())
            or fields.get("xdg_data_home") != os.environ["XDG_DATA_HOME"]
            or fields.get("waydroid_data") != os.environ["XDG_DATA_HOME"] + "/waydroid/data"):
        finish("changed")
    desktop = dbus.Interface(
        dbus.SessionBus().get_object("org.freedesktop.DBus", "/org/freedesktop/DBus", introspect=False),
        "org.freedesktop.DBus",
    )
    if str(desktop.GetConnectionUnixProcessID("id.waydro.Session", timeout=4)) != session_pid:
        finish("changed")


def available(platform, package):
    app = platform.getAppInfo(package)
    return (app is not None and app["packageName"] == package
            and "android.intent.category.LAUNCHER" in app["categories"])


def ready_apps(platform, entry, container, session_pid):
    # sys.boot_completed can precede the per-user list of launchable
    # activities. Retry only the read-only lookups, never the launch.
    deadline = time.monotonic() + 7
    while True:
        require_launcher()
        if not available(platform, PLAY):
            problem = "store"
        elif not available(platform, entry):
            problem = "entry"
        else:
            break
        if time.monotonic() >= deadline:
            finish(problem)
        time.sleep(0.25)
        check_session(container, session_pid)

    if entry.startswith("io.tapshift.game.") and not available(platform, GAME):
        finish("absent")


def dispatch(container, session_pid, entry):
    require_launcher()
    if entry != "query" and not re.fullmatch(r"io\.tapshift\.(play|game)\.c[0-9a-f]{64}", entry):
        finish("invalid")
    check_session(container, session_pid)
    platform = IPlatform.get_service(SimpleNamespace(config="/var/lib/waydroid/waydroid.cfg"))
    if not platform:
        finish("binder")
    read = platform.getprop
    if entry == "query":
        # A one-shot lookup when returning from Play. Never start, wake,
        # enumerate packages, change immersive mode or open an activity.
        if read("sys.boot_completed", "") != "1":
            finish("booting")
        found = available(platform, GAME)
        check_session(container, session_pid)
        finish("found" if found else "absent")
    until = time.monotonic() + 55
    while read("sys.boot_completed", "") != "1":
        require_launcher()
        if time.monotonic() >= until:
            finish("timeout")
        time.sleep(0.2)

    if (read("ro.dalvik.vm.native.bridge", "") != "libberberis_arm64.so"
            or "arm64-v8a" not in read("ro.product.cpu.abilist64", "").split(",")):
        finish("bridge")
    ready_apps(platform, entry, container, session_pid)

    check_session(container, session_pid)
    multiple = read("persist.waydroid.multi_windows", "false") in ("true", "1")
    if "gnome" in os.environ.get("XDG_CURRENT_DESKTOP", "").lower() and (
            multiple or read("persist.waydroid.use_subsurface", "") not in ("false", "0")):
        finish("window")
    require_launcher()
    platform.setprop("waydroid.active_apps", entry)
    if read("waydroid.active_apps", "") != entry:
        finish("binder")
    require_launcher()
    platform.launchApp(entry)
    platform.settingsPutString(2, "policy_control", "immersive.full=*" if multiple else "immersive.status=*")
    finish("sent")


if __name__ == "__main__":
    # Waydroid reports some Binder exceptions only through logging. Fail closed.
    class TransportError(logging.Handler):
        def emit(self, record):
            finish("binder")

    try:
        logging.basicConfig(level=logging.ERROR, handlers=[TransportError()], force=True)
        dispatch(*sys.argv[1:])
    except Exception:
        finish("service")
