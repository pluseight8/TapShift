"""Private ADB smart-socket fixture, invoked by the Linux CLI integration test."""

import os
from pathlib import Path
import shlex
import socketserver
import subprocess
import sys
import threading

STORE = "com.android.vending"
GAME = "com.supercell.brawlstars"
CURRENT = "am get-current-user"
PACKAGES = "pm list packages -e -i --user 10 "
LAUNCHER = "-a android.intent.action.MAIN -c android.intent.category.LAUNCHER"
RESOLVE = f"cmd package resolve-activity --brief --user 10 {LAUNCHER} -p "
LISTING = f"am start -W --user 10 -a android.intent.action.VIEW -d 'market://details?id={GAME}' -p {STORE}"
ACTIVITIES = "dumpsys activity activities"
ADDRESS = "192.0.2.50"


def start_main(package):
    return f"am start -W --user 10 {LAUNCHER} -n '{package}/.Main'"


class Case:
    def __init__(self, mode, home):
        self.mode = mode
        self.owner = home / "manager.owner"
        self.shell = []
        self.on_transport = {17: [], 18: []}
        self.errors = []
        self.transport_lost = False

    def transport(self):
        return 18 if self.owner.exists() and self.owner.read_text().strip() == ":1.43" else 17

    def respond(self, command, transport):
        self.shell.append(command)
        self.on_transport[transport].append(command)
        if command == CURRENT:
            if ((self.mode == "switch" and PACKAGES + GAME in self.shell)
                    or (self.mode == "window-switch" and transport == 18)):
                return "11\n"
            return "10\n"
        if command == PACKAGES + STORE:
            return f"package:{STORE} installer=null\n"
        if command == PACKAGES + GAME:
            if self.mode == "disabled-game":
                return ""
            other = self.mode == "other-installer" or (transport == 18 and self.mode == "window-installer")
            installer = "com.android.shell" if other else STORE
            return f"package:{GAME} installer={installer}\n"
        if command in (RESOLVE + GAME, RESOLVE + STORE):
            package = command.rsplit(" ", 1)[1]
            component = "android/.ResolverActivity" if self.mode == "resolver" else f"{package}/.Main"
            return f"priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false\n{component}\n"
        if command in (LISTING, start_main(GAME), start_main(STORE)):
            if self.mode == "listing-fallback" and command == LISTING:
                return "Error: Activity not started, unable to resolve Intent\n"
            package = GAME if command == start_main(GAME) else STORE
            return f"Status: ok\nActivity: {package}/.Main\nComplete\n"
        if command == ACTIVITIES or command.startswith(ACTIVITIES + " | "):
            return self.activities(command)
        raise ValueError(f"Unexpected shell command: {command}")

    def activities(self, command):
        if self.mode == "long-history":
            dump = "".join(f"      Hist #{i}: ActivityRecord{{b0 u10 {GAME}/.Main t23}}\n"
                           for i in range(6000))
            dump += (f"    mLastPausedActivity: ActivityRecord{{c1 u10 {GAME}/.Main t23}}\n"
                     f"    mResumedActivity: ActivityRecord{{d2 u0 {GAME}/.Main t24}}\n"
                     f"    mResumedActivity: ActivityRecord{{e3 u10 {GAME}.extra/.Main t25}}\n")
            if self.shell.count(command) >= 2:
                dump += f"    mResumedActivity: ActivityRecord{{f4 u10 {GAME}/.Main t23}}\n"
            assert len(dump) > 262_144
        else:
            package = GAME if start_main(GAME) in self.shell else STORE
            dump = f"    topResumedActivity=ActivityRecord{{a1 u10 {package}/.Main t12}}\n"
        if command == ACTIVITIES:
            return dump
        # Execute the guest-side filter from the actual CLI against the full dump.
        args = shlex.split(command.removeprefix(ACTIVITIES + " | "))
        if len(args) != 3 or args[:2] != ["grep", "-E"]:
            raise ValueError(f"Unexpected activity filter: {args}")
        return subprocess.run(args, input=dump, text=True, capture_output=True,
                              check=True).stdout


class AdbRequest(socketserver.StreamRequestHandler):
    def service(self):
        length = int(self.rfile.read(4), 16)
        request = self.rfile.read(length)
        if len(request) != length:
            raise ValueError("Incomplete ADB request")
        return request.decode()

    def handle(self):
        self.connection.settimeout(3)
        case = self.server.case
        try:
            request = self.service()
            transport = case.transport()
            if request == "host:devices-l":
                devices = f"phone device transport_id:5\n{ADDRESS}:5555 device transport_id:{transport}\n".encode()
                self.wfile.write(b"OKAY" + f"{len(devices):04x}".encode() + devices)
                return
            if request != f"host:transport-id:{transport}":
                raise ValueError(f"Unexpected ADB transport: {request}")
            if case.mode == "disconnect" and PACKAGES + GAME in case.shell:
                case.transport_lost = True
                reason = b"transport no longer available"
                self.wfile.write(b"FAIL" + f"{len(reason):04x}".encode() + reason)
                return
            self.wfile.write(b"OKAY")
            request = self.service()
            if not request.startswith("shell:"):
                raise ValueError(f"Unexpected ADB service: {request}")
            self.wfile.write(b"OKAY" + case.respond(request[6:], transport).encode())
        except (ValueError, OSError, subprocess.SubprocessError) as exc:
            case.errors.append(str(exc))


def run_case(server, binary, root, mode, action, expected):
    home = root / mode
    home.mkdir(mode=0o700)
    case = Case(mode, home)
    server.case = case
    cold = mode in ("window-owned", "window-installer", "window-switch", "other-installer")
    (home / "prepared").touch()
    (home / "booting").touch()
    if not cold and mode != "window-external":
        (home / "multi_windows").touch()
    env = dict(os.environ, HOME=str(home), XDG_DATA_HOME=str(home),
               XDG_RUNTIME_DIR=str(home), TEST_WAYDROID_IP=ADDRESS,
               WAYLAND_DISPLAY=str(root / "wayland-test"),
               TEST_LAUNCHABLE_PACKAGE="com.android.deskclock",
               TEST_SESSION="stopped" if cold else "running")
    result = subprocess.run([binary, action], env=env, capture_output=True,
                            text=True, timeout=24)
    calls = [line.removeprefix("waydroid ") for line in (home / "calls").read_text().splitlines()]
    evidence = f"{mode}: {result.stdout}{result.stderr}\nWaydroid: {calls}\nADB: {case.shell}"
    assert not case.errors, (case.errors, evidence)
    assert (result.returncode == 0) == bool(expected), evidence
    assert "app list" in calls, evidence
    assert not any(c.startswith(("app intent ", "app launch ")) for c in calls), evidence
    changes = [c for c in calls if c.startswith(("session ", "prop set persist.")) or "Manager.Stop" in c]
    if mode == "other-installer":
        assert changes == ["session start"] and not case.on_transport[18], evidence
        assert "другого установщика" in result.stderr, evidence
    elif cold:
        assert changes == ["session start", "prop set persist.waydroid.multi_windows true",
                           "gdbus call --session --dest :1.42 --object-path /SessionManager --method id.waydro.SessionManager.Stop",
                           "session start"], evidence
        inventory = [CURRENT, PACKAGES + STORE, PACKAGES + GAME]
        assert case.on_transport[17] == inventory + [CURRENT], evidence
        if mode == "window-switch":
            assert case.on_transport[18] == [CURRENT], evidence
        else:
            assert case.on_transport[18][:3] == inventory, evidence
        if mode == "window-installer":
            assert "другого установщика" in result.stderr, evidence
    else:
        assert not changes, evidence
    if mode == "window-external":
        assert "Настройте окно Waydroid" in result.stderr, evidence
    if not expected and (cold or mode == "window-external"):
        assert not any(c.startswith("prop set waydroid.active_apps ") for c in calls), evidence
    assert PACKAGES + STORE in case.shell, evidence
    if action == "launch":
        assert PACKAGES + GAME in case.shell, evidence
    starts = [c for c in case.shell if c.startswith("am start ")]
    assert starts == expected, evidence
    package = GAME if action == "launch" else STORE
    resolutions = [c for c in case.shell if c.startswith("cmd package resolve-activity ")]
    if start_main(package) in expected or mode == "resolver":
        assert resolutions == [RESOLVE + package], evidence
        if start_main(package) in expected:
            assert case.shell.index(RESOLVE + package) < case.shell.index(start_main(package)), evidence
    elif mode == "switch":
        # A client can resolve within u10 before checking for a profile switch.
        assert all(c == RESOLVE + package for c in resolutions), evidence
    else:
        assert not resolutions, evidence
    if expected:
        # A profile recheck must follow inventory and precede every dispatch.
        start_at = case.shell.index(PACKAGES + (GAME if action == "launch" else STORE))
        for command in starts:
            index = case.shell.index(command)
            assert CURRENT in case.shell[start_at + 1:index], evidence
            start_at = index
        index = calls.index("prop set waydroid.active_apps " + package)
        assert "prop get waydroid.active_apps" in calls[index + 1:], evidence
        if action == "launch":
            after_start = case.shell[case.shell.index(start_main(GAME)) + 1:]
            queries = [c for c in after_start if c.startswith(ACTIVITIES)]
            assert len(queries) == (2 if mode == "long-history" else 1), evidence
    elif mode == "switch":
        assert CURRENT in case.shell[case.shell.index(PACKAGES + GAME) + 1:], evidence
    elif mode == "disconnect":
        assert case.transport_lost, evidence


def main():
    binary, root, host_namespace = sys.argv[1:]
    if os.readlink("/proc/self/ns/net") == host_namespace:
        raise RuntimeError("The ADB fixture requires a separate network namespace")
    with socketserver.TCPServer(("127.0.0.1", 5037), AdbRequest) as server:
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            for mode, action, expected in [
                ("game", "launch", [start_main(GAME)]),
                ("long-history", "launch", [start_main(GAME)]),
                ("listing", "store", [LISTING]),
                ("listing-fallback", "store", [LISTING, start_main(STORE)]),
                ("switch", "launch", []),
                ("other-installer", "launch", []),
                ("disabled-game", "launch", []),
                ("resolver", "launch", []),
                ("disconnect", "launch", []),
                ("window-owned", "launch", [start_main(GAME)]),
                ("window-external", "launch", []),
                ("window-installer", "launch", []),
                ("window-switch", "launch", []),
            ]:
                run_case(server, binary, Path(root), mode, action, expected)
        finally:
            server.shutdown()
            worker.join()


if __name__ == "__main__":
    main()
