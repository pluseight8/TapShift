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
STORE_SIGNATURE = f"pm get-app-links {STORE}"
GAME_SIGNATURE = f"pm get-app-links {GAME}"
PLAY_SHA256 = "F0:FD:6C:5B:41:0F:25:CB:25:C3:B5:33:46:C8:97:2F:AE:30:F8:EE:74:11:DF:91:04:80:AD:6B:2D:60:DB:83"
GAME_SHA256 = "73:1A:29:E8:0B:7C:A8:9C:7E:9B:39:D3:81:82:1E:E8:DC:CD:1B:04:56:78:2F:78:86:50:94:5E:7D:60:D8:D3"
LAUNCHER = "-a android.intent.action.MAIN -c android.intent.category.LAUNCHER"
RESOLVE = f"cmd package resolve-activity --brief --user 10 {LAUNCHER} -p "
MARKET = f"-d 'market://details?id={GAME}' -p {STORE}"
RESOLVE_MARKET = ("cmd package resolve-activity --brief --user 10 "
                  f"-a android.intent.action.VIEW -c android.intent.category.DEFAULT {MARKET}")
LISTING = f"am start -W --user 10 -a android.intent.action.VIEW {MARKET}"
ACTIVITIES = "dumpsys activity activities"
ADDRESS = "192.0.2.50"
REJECTED_STORES = ("wrong-signature", "missing-signature", "unlaunchable-store", "verify-unsigned")
REJECTED_GAMES = ("wrong-game-signature", "missing-game-signature", "other-installer")
PROBE = "io.github.pluseight8.tapshiftarm64"
PROBE_DUMP = f"dumpsys package {PROBE}"
ROUNDS = 200_000
PROBE_COMMANDS = {
    f"am instrument -w --user 10 -e seed {seed} -e rounds {ROUNDS} "
    f"-e jni registered {PROBE}/.Arm64Probe": seed
    for seed in (734_126_251, 7_019_232_145_678_901_234)
}


def probe_output(mode, seed):
    if mode == "arm64-crash":
        return "INSTRUMENTATION_RESULT: shortMsg=Process crashed.\nINSTRUMENTATION_CODE: 0\n"

    # Reproduce the Java probe's overflow and unsigned rotate in Python.
    mask = (1 << 64) - 1
    step = 0x9e3779b97f4a7c15
    multiplier = 0xd6e8feb86659fd93

    def mix(state, i):
        state = (state + step + i) & mask
        return ((state >> 17 | state << 47) * multiplier) & mask

    folded = seed
    for i in range(ROUNDS):
        folded = mix(folded, i)
    fields = {
        "abis": "x86_64,arm64-v8a,x86", "seed": seed, "rounds": ROUNDS,
        "actual": f"{folded:x}", "expected": f"{folded:x}",
        "native_elapsed_ns": 2106767, "tapshift_arm64": "pass",
    }
    if mode != "arm64-legacy":
        fields.update(registered=f"{mix(seed, ROUNDS):x}",
                      critical=f"{mix(seed ^ multiplier, ROUNDS):x}", tapshift_jni="pass")
        if mode not in ("arm64-api32", "arm64-missing-named"):
            fields["critical_by_name"] = f"{mix(seed ^ step, ROUNDS):x}"
            if mode == "arm64-wrong-named" and seed == 7_019_232_145_678_901_234:
                fields["critical_by_name"] = fields["critical"]
    return "".join(f"INSTRUMENTATION_RESULT: {k}={v}\n" for k, v in fields.items()) + "INSTRUMENTATION_CODE: -1\n"


def start_main(package):
    return f"am start -W --user 10 {LAUNCHER} -n '{package}/.Main'"


def app_links(package, digest, domain):
    return (f"  {package}:\n    ID: 12345678-1234-1234-1234-123456789abc\n"
            f"    Signatures: [{digest}]\n    Domain verification state:\n"
            f"      {domain}: verified\n")


class Case:
    def __init__(self, mode, home):
        self.mode = mode
        self.owner = home / "manager.owner"
        self.shell = []
        self.on_transport = {17: [], 18: []}
        self.errors = []
        self.transport_lost = False
        self.reconnect_polls = 0

    def transport(self):
        return 18 if self.owner.exists() and self.owner.read_text().strip() == ":1.43" else 17

    def respond(self, command, transport):
        self.shell.append(command)
        self.on_transport[transport].append(command)
        if command == CURRENT:
            if ((self.mode == "switch" and PACKAGES + GAME in self.shell)
                    or (self.mode == "arm64-switch" and PROBE_DUMP in self.shell)
                    or (self.mode == "arm64-switch-after" and any(c in PROBE_COMMANDS for c in self.shell))
                    or (self.mode == "window-switch" and transport == 18)):
                return "11\n"
            return "10\n"
        if command == PROBE_DUMP:
            abi = "x86_64" if self.mode == "arm64-wrong-abi" else "arm64-v8a"
            return (f"Packages:\n  Package [{PROBE}] (badca11):\n    primaryCpuAbi={abi}\n"
                    "    User 0: installed=false\n    User 10: ceDataInode=4 installed=true hidden=false\n")
        if command in PROBE_COMMANDS:
            return probe_output(self.mode, PROBE_COMMANDS[command])
        if command == PACKAGES + STORE:
            return f"package:{STORE} installer=null\n"
        if command == STORE_SIGNATURE:
            if self.mode in ("missing-signature", "verify-unsigned"):
                return ""
            changed = self.mode == "wrong-signature" or (transport == 18 and self.mode == "window-signature")
            digest = PLAY_SHA256[:-2] + "84" if changed else PLAY_SHA256
            return app_links(STORE, digest, "play.google.com")
        if command == PACKAGES + GAME:
            if self.mode == "disabled-game":
                return ""
            other = self.mode == "other-installer" or (transport == 18 and self.mode == "window-installer")
            installer = "com.android.shell" if other else STORE
            return f"package:{GAME} installer={installer}\n"
        if command == GAME_SIGNATURE:
            if self.mode == "missing-game-signature":
                return ""
            changed = self.mode == "wrong-game-signature" or (
                transport == 18 and self.mode == "window-game-signature"
            )
            # The store's own certificate must never be accepted for the game.
            return app_links(GAME, PLAY_SHA256 if changed else GAME_SHA256, "link.brawlstars.com")
        if command == RESOLVE_MARKET:
            if self.mode == "missing-market":
                return "No activity found\n"
            if self.mode == "foreign-market":
                return "android/.ResolverActivity\n"
            return f"priority=0 preferredOrder=0 match=0x208000 specificIndex=-1 isDefault=true\n{STORE}/.Details\n"
        if command in (RESOLVE + GAME, RESOLVE + STORE):
            package = command.rsplit(" ", 1)[1]
            if package == STORE and self.mode == "unlaunchable-store":
                return "No activity found\n"
            resolver = package == GAME and self.mode == "resolver"
            component = "android/.ResolverActivity" if resolver else f"{package}/.Main"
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
        if self.mode == "sign-in":
            # Observed in the offline Android 13 GAPPS profile, even though
            # ActivityManager had already reported Status: ok.
            stages = ["activities.MarketDeepLinkHandlerActivity", "activities.MainActivity",
                      "unauthenticated.activity.UnauthenticatedMainActivity"]
            activity = stages[min(self.shell.count(command) - 1, 2)]
            dump = (f"    topResumedActivity=ActivityRecord{{a1 u10 {STORE}/com.google.android.finsky.{activity}}} t8}}\n"
                    "      topResumedActivity=ActivityRecord{123 u10 com.android.launcher3/.QuickstepLauncher} t6}\n")
        elif self.mode == "long-history":
            dump = "".join(f"      Hist #{i}: ActivityRecord{{b0 u10 {GAME}/.Main t23}}\n"
                           for i in range(6000))
            dump += (f"    mLastPausedActivity: ActivityRecord{{c1 u10 {GAME}/.Main t23}}\n"
                     f"    mResumedActivity: ActivityRecord{{d2 u0 {GAME}/.Main t24}}\n"
                     f"    mResumedActivity: ActivityRecord{{e3 u10 {GAME}.extra/.Main t25}}\n")
            if self.shell.count(command) >= 2:
                dump += f"    mResumedActivity: ActivityRecord{{f4 u10 {GAME}/.Main t23}}\n"
            assert len(dump) > 262_144
        elif self.mode in ("game-exit", "game-splash"):
            component = f"{GAME}/.Splash"
            if self.shell.count(command) > 1:
                component = f"{GAME}/.Main" if self.mode == "game-splash" else f"{STORE}/.Details"
            # A different task can remain resumed in Waydroid. Its first
            # record must neither hide a launch nor mask an early exit.
            background = STORE if self.mode == "game-splash" else GAME
            dump = (f"    topResumedActivity=ActivityRecord{{b0 u10 {background}/.Main t11}}\n"
                    f"    topResumedActivity=ActivityRecord{{a1 u10 {component} t12}}\n"
                    f"  ResumedActivity: ActivityRecord{{a1 u10 {component} t12}}\n")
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
                if transport == 18 and case.mode == "window-replaced":
                    case.owner.write_text(":1.99\n")
                    transport = case.transport()
                state = case.mode.removeprefix("verify-")
                if state not in ("unauthorized", "offline"):
                    state = "device"
                devices = f"phone device transport_id:5\n{ADDRESS}:5555 {state} transport_id:{transport}\n".encode()
                if transport == 18 and case.mode in ("window-reconnect", "window-disconnected"):
                    case.reconnect_polls += 1
                    if case.reconnect_polls == 1 or case.mode == "window-disconnected":
                        devices = b"phone device transport_id:5\n"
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
    cold = mode in REJECTED_STORES or mode in REJECTED_GAMES or mode in (
        "window-owned", "window-installer", "window-switch", "window-signature", "window-game-signature",
        "window-reconnect", "window-disconnected", "window-replaced"
    )
    (home / "prepared").touch()
    (home / "booting").touch()
    if not cold and mode not in ("window-external", "verify-after-start"):
        (home / "multi_windows").touch()
    env = dict(os.environ, HOME=str(home), XDG_DATA_HOME=str(home),
               XDG_RUNTIME_DIR=str(home), TEST_WAYDROID_IP=ADDRESS,
               WAYLAND_DISPLAY=str(root / "wayland-test"),
               TEST_LAUNCHABLE_PACKAGE=STORE if mode.removeprefix("verify-") in ("unauthorized", "offline") else "com.android.deskclock",
               TEST_SESSION="stopped" if cold else "running")
    if mode == "verify-after-start":
        # The next CLI process must find an already prepared running session
        # without inheriting the right to stop the previous process's manager.
        started = subprocess.run([binary, "pc", "start"], env=dict(
            env, TEST_SESSION="stopped", TEST_LAUNCHABLE_PACKAGE=STORE, TEST_WAYDROID_IP="UNKNOWN"
        ), capture_output=True, text=True, timeout=15)
        startup = (home / "calls").read_text()
        assert started.returncode == 0 and startup.count("Manager.Stop") == 1, (started, startup)
        assert not case.shell and (home / "multi_windows").exists(), startup
        (home / "calls").unlink()
    if action == "check-arm64":
        env["TEST_ANDROID_SDK"] = {"arm64-api32": "32", "arm64-invalid-sdk": "unknown"}.get(mode, "33")
    if mode in ("late-lease", "replaced-lease", "window-reconnect", "verify-late"):
        env["TEST_LEASE"] = "replaced" if mode == "replaced-lease" else "late"
        if not cold:
            case.owner.write_text(":1.42\n")
    args = ["pc", action] if action == "check-arm64" else [action]
    if mode.startswith("verify-"):
        args.append("--verify")
    result = subprocess.run([binary, *args], env=env, capture_output=True,
                            text=True, timeout=24)
    calls = [line.removeprefix("waydroid ") for line in (home / "calls").read_text().splitlines()]
    evidence = f"{mode}: {result.stdout}{result.stderr}\nWaydroid: {calls}\nADB: {case.shell}"
    assert not case.errors, (case.errors, evidence)
    if action == "check-arm64":
        assert result.returncode == (0 if mode in ("arm64-pass", "arm64-api32") else 1), evidence
        assert case.shell == expected, evidence
        assert all(c == "status" or c.startswith("prop get ") for c in calls), evidence
        if mode == "arm64-missing-named":
            assert "@CriticalNative по имени" in result.stderr, evidence
        return
    assert (result.returncode == 0) == (bool(expected) and mode != "game-exit"), evidence
    assert "app list" in calls, evidence
    assert not any(c.startswith(("app intent ", "app launch ")) for c in calls), evidence
    changes = [c for c in calls if c.startswith(("session ", "prop set persist.")) or "Manager.Stop" in c]
    starts = [c for c in case.shell if c.startswith("am start ")]
    assert starts == expected, evidence
    if not expected:
        assert not any(c.startswith("prop set waydroid.active_apps ") for c in calls), evidence
    if "TEST_LEASE" in env:
        assert (home / "lease").exists() and calls.count("app list") == (2 if cold else 1), evidence
    if mode == "replaced-lease":
        assert not case.shell and not changes and "Сессия Waydroid изменилась" in result.stderr, evidence
        return
    if mode.removeprefix("verify-") in ("unauthorized", "offline"):
        assert not case.shell and not changes and "ADB" in result.stderr, evidence
        assert "prop get ro.adb.secure" not in calls, evidence
        return
    signature_check = [CURRENT, PACKAGES + STORE, STORE_SIGNATURE]
    if mode in REJECTED_STORES:
        # A cold start must not change any window setting or inspect the game
        # before the store passes both signature and launcher checks.
        attempted = [RESOLVE + STORE] if mode == "unlaunchable-store" else []
        assert case.shell == signature_check + attempted, evidence
        assert changes == ["session start"] and not case.on_transport[18], evidence
        return
    inventory = signature_check + [RESOLVE + STORE]
    if action == "launch":
        inventory.append(PACKAGES + GAME)
        if mode not in ("other-installer", "disabled-game", "disconnect"):
            inventory.append(GAME_SIGNATURE)
    initial_transport = 18 if mode == "verify-after-start" else 17
    assert case.on_transport[initial_transport][:len(inventory)] == inventory, evidence
    if mode in REJECTED_GAMES:
        assert changes == ["session start"] and not case.on_transport[18], evidence
        assert case.shell == inventory, evidence
        if mode == "other-installer":
            assert "другого установщика" in result.stderr, evidence
        return
    elif cold:
        assert changes == ["session start", "prop set persist.waydroid.multi_windows true",
                           "gdbus call --session --dest :1.42 --object-path /SessionManager --method id.waydro.SessionManager.Stop",
                           "session start"], evidence
        assert case.on_transport[17] == inventory + [CURRENT], evidence
        if mode == "window-replaced":
            assert "Сессия Waydroid изменилась" in result.stderr, evidence
            assert not case.on_transport[18], evidence
            return
        if mode == "window-disconnected":
            assert case.reconnect_polls >= 2 and not case.on_transport[18], evidence
            assert "подключение ADB не восстановилось" in result.stderr, evidence
            return
        if mode == "window-reconnect":
            assert case.reconnect_polls == 2, evidence
        if mode == "window-switch":
            assert case.on_transport[18] == [CURRENT], evidence
            return
        if mode == "window-signature":
            assert case.on_transport[18] == signature_check, evidence
            return
        if mode == "window-installer":
            assert case.on_transport[18] == inventory[:-1], evidence
            assert "другого установщика" in result.stderr, evidence
            return
        if mode == "window-game-signature":
            assert case.on_transport[18] == inventory, evidence
            return
        assert case.on_transport[18][:len(inventory)] == inventory, evidence
    else:
        assert not changes, evidence
    if mode == "window-external":
        assert "Настройте окно Waydroid" in result.stderr, evidence
    package = GAME if action == "launch" else STORE
    dispatch = (case.on_transport[18] or case.on_transport[17])[len(inventory):]
    assert GAME_SIGNATURE not in dispatch, evidence
    resolutions = [c for c in dispatch if c.startswith("cmd package resolve-activity ")]
    if action == "store":
        if mode == "verify-late":
            assert dispatch[0] == CURRENT and "карточки Brawl Stars" in result.stdout, evidence
            assert "prop get ro.adb.secure" not in calls, evidence
        queries = [c for c in dispatch if c.startswith(ACTIVITIES)]
        assert len(queries) == (3 if mode == "sign-in" else 2), evidence
        assert ("экран входа" in result.stdout) == (mode == "sign-in"), evidence
        fallback = [RESOLVE + STORE] if start_main(STORE) in expected else []
        assert resolutions == [RESOLVE_MARKET] + fallback, evidence
        assert dispatch.index(RESOLVE_MARKET) < dispatch.index(starts[0]), evidence
        if fallback:
            assert dispatch.index(RESOLVE + STORE) < dispatch.index(start_main(STORE)), evidence
            if LISTING in starts:
                assert dispatch.index(LISTING) < dispatch.index(RESOLVE + STORE), evidence
    elif start_main(GAME) in expected or mode == "resolver":
        assert resolutions == [RESOLVE + GAME], evidence
        if start_main(GAME) in expected:
            assert dispatch.index(RESOLVE + GAME) < dispatch.index(start_main(GAME)), evidence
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
            if mode == "game-exit":
                assert len(queries) >= 2 and "повторно подтвердить" in result.stderr, evidence
            else:
                assert len(queries) == (3 if mode == "long-history" else 2), evidence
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
            first, second = PROBE_COMMANDS
            before = [CURRENT, PROBE_DUMP, CURRENT]
            once = before + [first, CURRENT]
            twice = once + [PROBE_DUMP, CURRENT, second, CURRENT]
            for mode, commands in [
                ("arm64-pass", twice),
                ("arm64-api32", twice),
                ("arm64-invalid-sdk", []),
                ("arm64-missing-named", once),
                ("arm64-wrong-named", twice),
                ("arm64-legacy", once),
                ("arm64-crash", once),
                ("arm64-wrong-abi", [CURRENT, PROBE_DUMP]),
                ("arm64-switch", before),
                ("arm64-switch-after", once),
            ]:
                run_case(server, binary, Path(root), mode, "check-arm64", commands)
            for mode, action, expected in [
                ("game", "launch", [start_main(GAME)]),
                ("late-lease", "launch", [start_main(GAME)]),
                ("replaced-lease", "launch", []),
                ("game-exit", "launch", [start_main(GAME)]),
                ("game-splash", "launch", [start_main(GAME)]),
                ("long-history", "launch", [start_main(GAME)]),
                ("listing", "store", [LISTING]),
                ("verify-late", "store", [LISTING]),
                ("verify-after-start", "store", [LISTING]),
                ("verify-unsigned", "store", []),
                ("verify-unauthorized", "store", []),
                ("verify-offline", "store", []),
                ("sign-in", "store", [LISTING]),
                ("listing-fallback", "store", [LISTING, start_main(STORE)]),
                ("missing-market", "store", [start_main(STORE)]),
                ("foreign-market", "store", [start_main(STORE)]),
                ("wrong-signature", "launch", []),
                ("unauthorized", "store", []),
                ("offline", "store", []),
                ("missing-signature", "store", []),
                ("unlaunchable-store", "store", []),
                ("wrong-game-signature", "launch", []),
                ("missing-game-signature", "launch", []),
                ("switch", "launch", []),
                ("other-installer", "launch", []),
                ("disabled-game", "launch", []),
                ("resolver", "launch", []),
                ("disconnect", "launch", []),
                ("window-owned", "launch", [start_main(GAME)]),
                ("window-reconnect", "launch", [start_main(GAME)]),
                ("window-disconnected", "launch", []),
                ("window-replaced", "launch", []),
                ("window-external", "launch", []),
                ("window-installer", "launch", []),
                ("window-signature", "launch", []),
                ("window-game-signature", "launch", []),
                ("window-switch", "launch", []),
            ]:
                run_case(server, binary, Path(root), mode, action, expected)
        finally:
            server.shutdown()
            worker.join()


if __name__ == "__main__":
    main()
