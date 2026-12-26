#!/usr/bin/env python3
"""Isolated CLI end-to-end check for `slactlib gaming`.

Run against already-built binaries, for example:
  ./scripts/gaming-smoke.py --bin target/release/slactlib --watch-bin target/release/slactlib-watch
  ./scripts/gaming-smoke.py --bin target/release/slactlib --watch-bin target/release/slactlib-watch --delay-only
The test runs only inside bubblewrap with networking and PID namespaces disabled.
"""
from __future__ import annotations

import argparse
import fcntl
import hashlib
import json
import os
import pathlib
import pty
import select
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

RULE = {
    "type": "and",
    "filter": [
        {"type": "gamemode", "filter": None},
        {"type": "or", "filter": [
            {"type": "process", "filter": {"name": "example-game", "args": "--private-token nested args"}},
            {"type": "process", "filter": {"name": "launcher", "args": "--launch \"two words\""}},
        ]},
    ],
}
PROFILE = {"gpus": {"fake-gpu": {"power_cap": 123, "private_token": "gpu-secret"}}, "rule": RULE}


def canonical(value: object) -> bytes:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()


def fingerprint(value: object) -> str:
    return hashlib.sha256(canonical(value)).hexdigest()


def fail(message: str) -> None:
    raise RuntimeError(message)


def pty_run(argv: list[str], answer: str | None = None) -> tuple[int, str]:
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(argv[0], argv)
    chunks: list[bytes] = []
    sent = False
    deadline = time.monotonic() + 20
    try:
        while time.monotonic() < deadline:
            ready, _, _ = select.select([fd], [], [], 0.2)
            if ready:
                try:
                    data = os.read(fd, 65536)
                except OSError:
                    data = b""
                if not data:
                    _, status = os.waitpid(pid, 0)
                    return os.waitstatus_to_exitcode(status), b"".join(chunks).decode(errors="replace")
                chunks.append(data)
                text = b"".join(chunks).decode(errors="replace")
                if answer is not None and not sent and (" to confirm:" in text or "[y/N]" in text):
                    os.write(fd, answer.encode() + b"\n")
                    sent = True
        os.kill(pid, 9)
        os.waitpid(pid, 0)
        fail("CLI timed out")
    finally:
        os.close(fd)


def tui_approval(binary: str, key: bytes, demo: bool = False, save_demo: bool = False) -> None:
    """Drive Home and the GAME review in a real terminal, with a bounded wait."""
    pid, fd = pty.fork()
    if pid == 0:
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        os.execv(binary, [binary, "--demo" if demo else "setup"])
    output = bytearray()
    deadline = time.monotonic() + 20

    def screen_text() -> bytes:
        # Reconstruct the terminal because Ratatui updates only changed cells.
        rows = [bytearray(b" " * 120) for _ in range(40)]
        row = col = i = 0
        while i < len(output):
            byte = output[i]
            if byte == 0x1B:
                i += 1
                if i < len(output) and output[i] == ord("["):
                    i += 1
                    begin = i
                    while i < len(output) and not 0x40 <= output[i] <= 0x7E:
                        i += 1
                    if i == len(output):
                        break
                    params = output[begin:i].decode("ascii", errors="ignore").lstrip("?")
                    command = chr(output[i])
                    values = [int(value) if value else 0 for value in params.split(";")] if params else []
                    if command in ("H", "f"):
                        row = max(0, (values[0] if values else 1) - 1)
                        col = max(0, (values[1] if len(values) > 1 else 1) - 1)
                    elif command == "J" and values and values[0] == 2:
                        rows = [bytearray(b" " * 120) for _ in range(40)]
                        row = col = 0
                    elif command == "K":
                        rows[min(row, 39)][min(col, 120):] = b" " * (120 - min(col, 120))
                    elif command in ("A", "B", "C", "D"):
                        amount = values[0] if values and values[0] else 1
                        row = max(0, row - amount) if command == "A" else min(39, row + amount) if command == "B" else row
                        col = max(0, col - amount) if command == "D" else min(119, col + amount) if command == "C" else col
                    i += 1
                    continue
                # Ignore non-CSI escape sequences.
                while i < len(output) and not 0x40 <= output[i] <= 0x7E:
                    i += 1
                i += 1
                continue
            if byte == 13:
                col = 0
            elif byte == 10:
                row = min(39, row + 1)
            elif byte == 8:
                col = max(0, col - 1)
            elif byte >= 32 and row < 40 and col < 120:
                rows[row][col] = byte
                col += 1
            i += 1
        return b"\n".join(rows)

    def read_until(word: bytes) -> None:
        while word not in screen_text() and time.monotonic() < deadline:
            if select.select([fd], [], [], 0.2)[0]:
                try:
                    data = os.read(fd, 65536)
                except OSError:
                    data = b""
                if not data:
                    fail(f"TUI exited before {word!r}")
                output.extend(data)
        if word not in screen_text():
            fail(f"TUI did not display {word!r}; screen={screen_text()!r}")

    reaped = False
    try:
        read_until(b"Profile setup")
        if save_demo:
            os.write(fd, b"s")
            read_until(b"Save this configuration?")
            read_until(b"Yes saves this plan")
            os.write(fd, b"\r")  # Default No cancels.
            read_until(b"Profile setup")
            os.write(fd, b"s")
            read_until(b"Save this configuration?")
            os.write(fd, b"y")
            read_until(b"Demo save simulated")
        else:
            os.write(fd, b"a")
            read_until(b"Review")
            read_until(b"GAME")
            if demo:
                os.write(fd, b"y")
            else:
                read_until(b"145")
                read_until(b"Exclusive")
                review = screen_text()
                if any(secret in review for secret in (b"--private-token", b"two words", b"gpu-secret")):
                    fail("private data leaked into GAME review")
                if b"145" not in review or b"Exclusive" not in review:
                    fail("GAME review lacks saved GPU settings or Exclusive state")
                os.write(fd, key)
                if key == b"\r":
                    os.write(fd, b"n")  # Enter leaves the review open.
            read_until(b"Profile setup")
        os.write(fd, b"q")
        while time.monotonic() < deadline:
            if select.select([fd], [], [], 0.2)[0]:
                try:
                    data = os.read(fd, 65536)
                except OSError:
                    data = b""
                if not data:
                    _, status = os.waitpid(pid, 0)
                    reaped = True
                    if os.waitstatus_to_exitcode(status) != 0:
                        fail("TUI exited unsuccessfully")
                    return
        fail("TUI did not quit")
    finally:
        if not reaped:
            os.kill(pid, 9)
            os.waitpid(pid, 0)
        os.close(fd)


class FakeLact:
    def __init__(self) -> None:
        self.profile = json.loads(json.dumps(PROFILE))
        self.lock = threading.Lock()
        self.stop = threading.Event()
        self.path = "/run/lactd.sock"
        self.auto = True
        self.current = "Desktop"
        self.held = threading.Event()
        self.released = threading.Event()
        self.ready = threading.Event()
        self.start_error: Exception | None = None
        self.release_ns: int | None = None
        self.hold_ns: int | None = None
        self.cookie = 0
        self.errors: list[str] = []
        self.commands: list[str] = []

    def handle(self, conn: socket.socket) -> None:
        stream = conn.makefile("rwb", buffering=0)
        while line := stream.readline():
            req = json.loads(line)
            with self.lock:
                cmd = req["command"]
                self.commands.append(cmd)
                if cmd == "system_info":
                    data = {"version": "0.10.2"}
                elif cmd == "list_profiles":
                    data = {"profiles": {"Gaming": self.profile.get("rule")},
                            "profile_hooks": {"Gaming": {}}, "auto_switch": self.auto,
                            "current_profile": self.current}
                elif cmd == "get_profile":
                    data = self.profile
                elif cmd == "hold_profile":
                    if not self.auto or req["args"].get("name") != "Gaming":
                        self.errors.append("unexpected hold")
                        stream.write(b'{"status":"error"}\n')
                        continue
                    self.cookie += 1
                    self.auto = False
                    self.current = "Gaming"
                    self.hold_ns = time.monotonic_ns()
                    self.held.set()
                    data = self.cookie
                elif cmd == "release_profile":
                    if self.auto or req["args"].get("cookie") != self.cookie:
                        self.errors.append("unexpected release")
                        stream.write(b'{"status":"error"}\n')
                        continue
                    self.auto = True
                    self.current = "Desktop"
                    self.release_ns = time.monotonic_ns()
                    self.released.set()
                    data = None
                elif cmd == "set_profile_rule":
                    rule = req["args"].get("rule")
                    if rule is None:
                        self.profile.pop("rule", None)
                    else:
                        self.profile["rule"] = rule
                    data = None
                else:
                    stream.write(b'{"status":"error"}\n')
                    continue
                stream.write(json.dumps({"status": "ok", "data": data}, separators=(",", ":")).encode() + b"\n")

    def serve(self) -> None:
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as server:
                server.bind(self.path)
                server.listen(8)
                server.settimeout(0.2)
                self.ready.set()  # bind and listen have both succeeded
                while not self.stop.is_set():
                    try:
                        conn, _ = server.accept()
                    except TimeoutError:
                        continue
                    threading.Thread(target=self.handle, args=(conn,), daemon=True).start()
        except Exception as exc:
            self.start_error = exc
            self.ready.set()

    def wait_ready(self) -> None:
        if not self.ready.wait(5):
            fail("fake LACT socket did not become ready")
        if self.start_error is not None:
            fail(f"fake LACT socket failed: {self.start_error}")


def watcher_metrics(pid: int) -> tuple[int, int, int]:
    """Return scheduled CPU nanoseconds, RSS KiB and PSS KiB."""
    proc = pathlib.Path(f"/proc/{pid}")
    cpu_ns = int((proc / "schedstat").read_text().split()[0])
    fields = {}
    for line in (proc / "smaps_rollup").read_text().splitlines():
        key, _, value = line.partition(":")
        if key in ("Rss", "Pss"):
            fields[key] = int(value.split()[0])
    if "Rss" not in fields or "Pss" not in fields:
        fail("watcher smaps_rollup lacks RSS or PSS")
    return cpu_ns, fields["Rss"], fields["Pss"]


def has_game_pidfd(watcher_pid: int, game_pid: int) -> bool:
    """Check the watcher's actual backend for this process, before it exits."""
    info = pathlib.Path(f"/proc/{watcher_pid}/fdinfo")
    for fd in info.iterdir():
        try:
            fields = dict(line.split(":", 1) for line in fd.read_text().splitlines() if ":" in line)
        except FileNotFoundError:  # descriptor closed while enumerating
            continue
        if fields.get("Pid", "").strip() == str(game_pid):
            return True
    return False


def check_exit_delay(elapsed: float, delay: int, pidfd: bool) -> None:
    # Scan fallback can take one extra 5-second polling interval.
    upper = delay + (1 if pidfd else 6)
    if not max(0, delay - 0.15) <= elapsed <= upper:
        fail(f"IPC/transition delay {elapsed:.3f}s outside expected "
             f"{max(0, delay - 0.15):.2f}..{upper}s (pidfd={pidfd})")


def inside(binary: str, watch: str | None, delay_only: bool) -> int:
    xdg = pathlib.Path("/xdg")
    config = xdg / "config" / "lact-profile-wizard"
    state = xdg / "state"
    config.mkdir(parents=True, mode=0o700)
    state.mkdir(mode=0o700)
    settings = {"games": ["gameprobe"], "work": [], "work_enabled": False, "steam": True,
                "fingerprints": {"Gaming": fingerprint(PROFILE)},
                "mappings": {"desktop": "follow", "game": "Gaming", "work": None}}
    (config / "config.json").write_text(json.dumps(settings, separators=(",", ":")))
    os.chmod(config / "config.json", 0o600)
    env = {**os.environ, "HOME": "/absent-home", "XDG_CONFIG_HOME": str(xdg / "config"),
           "XDG_STATE_HOME": str(state), "LC_ALL": "C"}

    os.environ.update(env)

    probe = xdg / "gameprobe"
    shutil.copyfile("/usr/bin/sleep", probe)
    probe.chmod(0o700)
    if delay_only:
        if not watch:
            fail("--delay-only requires --watch-bin")
        settings["games"] = ["gameprobe"]
        (config / "config.json").write_text(json.dumps(settings))
        for delay in (0, 2, 10):
            subprocess.run([binary, "delay", str(delay)], check=True, stdout=subprocess.DEVNULL)
            game = subprocess.Popen([str(probe), "60"])
            watcher = None
            try:
                watcher = subprocess.Popen([watch, "--dry-run", "--configured"],
                                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
                def event(timeout: float) -> dict:
                    if not select.select([watcher.stdout], [], [], timeout)[0]:
                        fail(f"watcher timed out at delay {delay}")
                    line = watcher.stdout.readline()
                    if not line:
                        fail(f"watcher exited at delay {delay}")
                    return json.loads(line)
                ready = event(15)
                if ready.get("event") != "ready" or ready.get("mode") != "GAME":
                    fail(f"watcher did not detect manual game: {ready}")
                pidfd = has_game_pidfd(watcher.pid, game.pid)
                start = time.monotonic()
                game.terminate()
                game.wait(timeout=5)
                transition = event(delay + 8)
                elapsed = time.monotonic() - start
                if transition.get("mode") != "DESKTOP":
                    fail(f"unexpected transition at delay {delay}: {transition}")
                check_exit_delay(elapsed, delay, pidfd)
                print(f"watcher GAME exit delay {delay}s: {elapsed:.3f}s", flush=True)
            finally:
                if game.poll() is None:
                    game.kill()
                    game.wait()
                if watcher is not None:
                    watcher.terminate()
                    watcher.wait(timeout=5)
        return 0

    daemon = FakeLact()
    thread = threading.Thread(target=daemon.serve, daemon=True)
    thread.start()
    try:
        daemon.wait_ready()
        def run(args: list[str], answer: str | None = None, ok: bool = True) -> str:
            code, out = pty_run([binary, *args], answer)
            if any(secret in out for secret in ("--private-token", "two words", "gpu-secret")):
                fail("private data leaked to terminal")
            if (code == 0) != ok:
                fail(f"{args}: exit {code}; output={out!r}")
            return out

        preview = run(["gaming", "exclusive"])
        if "Preview only" not in preview or "[redacted]" not in preview:
            fail("exclusive preview missing review or redaction")
        if (state / "slactlib" / "exclusive" / "pending.json").exists():
            fail("preview wrote pending state")
        refused = run(["gaming", "exclusive", "--apply"], "NO", ok=False)
        if "cancelled" not in refused.lower() or daemon.profile != PROFILE:
            fail("confirmation refusal changed fake LACT")
        run(["gaming", "exclusive", "--apply"], "EXCLUSIVE")
        # The CLI owns the config update. Start the real watcher immediately;
        # never synthesize or repair its fingerprint between apply and startup.
        if not watch:
            fail("CLI integration requires --watch-bin")
        watcher = subprocess.Popen([watch], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        game = None
        try:
            game_start_ns = time.monotonic_ns()
            game = subprocess.Popen([str(probe), "60"])
            deadline = time.monotonic() + 15
            while not daemon.held.wait(0.1):
                if watcher.poll() is not None or time.monotonic() >= deadline:
                    fail("watcher did not hold Gaming using the live post-exclusive config")
            if daemon.hold_ns is None or daemon.hold_ns < game_start_ns:
                fail("invalid game start to IPC hold timing")
            print(f"game start to IPC hold: {(daemon.hold_ns - game_start_ns) / 1e6:.3f} ms", flush=True)
            if daemon.released.is_set():
                fail("watcher released Gaming before the game exited")
            cpu_start, rss, pss = watcher_metrics(watcher.pid)
            time.sleep(0.25)
            cpu_end, _, _ = watcher_metrics(watcher.pid)
            if daemon.released.is_set() or game.poll() is not None:
                fail("Gaming hold ended before the measurement")
            print(f"watcher active hold: CPU {(cpu_end - cpu_start) / 1e6:.3f} ms / 250 ms, "
                  f"RSS {rss} KiB, PSS {pss} KiB", flush=True)
            pidfd = has_game_pidfd(watcher.pid, game.pid)
            game.terminate()
            game.wait(timeout=5)
            game_exit_ns = time.monotonic_ns()
            deadline = time.monotonic() + 15
            while not daemon.released.wait(0.1):
                if watcher.poll() is not None or time.monotonic() >= deadline:
                    fail("watcher did not release Gaming after process exit")
            if daemon.release_ns is None or daemon.release_ns < game_exit_ns:
                fail("invalid game exit to IPC release timing")
            elapsed = (daemon.release_ns - game_exit_ns) / 1e9
            print(f"game exit to IPC release: {elapsed:.3f} s (pidfd={pidfd})", flush=True)
            check_exit_delay(elapsed, 2, pidfd)
            if daemon.errors:
                fail("fake IPC rejected watcher request")
        finally:
            if game is not None and game.poll() is None:
                game.kill()
                game.wait()
            if watcher.poll() is None:
                watcher.terminate()
            watcher.wait(timeout=5)
            watcher.stderr.close()
        pending = state / "slactlib" / "exclusive" / "pending.json"
        record = json.loads(pending.read_text())["record"]
        if record["rule"] != RULE or record["profile"] != "Gaming":
            fail("nested rule did not round-trip exactly")
        disabled = dict(PROFILE)
        disabled.pop("rule")
        saved_disabled = json.loads((config / "config.json").read_text())["fingerprints"]["Gaming"]
        if saved_disabled != fingerprint(disabled):
            fail("local disabled fingerprint is incorrect")
        if record["disabled_hash"] != fingerprint(disabled):
            fail("saved disabled fingerprint does not match live profile")
        with daemon.lock:
            daemon.profile["gpus"]["fake-gpu"]["power_cap"] = 145
        expected = json.loads(json.dumps(PROFILE))
        expected["gpus"]["fake-gpu"]["power_cap"] = 145
        previous = (config / "config.json").read_bytes()
        saved_pending = pending.read_bytes()
        if "145" not in run(["gaming", "approve"]):
            fail("approval preview missed changed power limit")
        run(["gaming", "approve", "--apply"], "", ok=False)
        if (config / "config.json").read_bytes() != previous:
            fail("empty answer updated approval")
        def local_files() -> dict[str, bytes]:
            return {str(p.relative_to(xdg)): p.read_bytes()
                    for root in (config, state) for p in root.rglob("*") if p.is_file()}

        # Demo must remain offline even with a reachable fake daemon and real
        # configuration present in its environment.
        before = local_files()
        with daemon.lock:
            command_start = len(daemon.commands)
        tui_approval(binary, b"", demo=True)
        tui_approval(binary, b"", demo=True, save_demo=True)
        with daemon.lock:
            if daemon.commands[command_start:]:
                fail("demo connected to fake LACT")
        if local_files() != before:
            fail("demo wrote local state")

        # Each key gets a fresh review. Enter must never approve; only y may
        # change the local fingerprint. No approval may mutate LACT.
        for key in (b"\x1b", b"n", b"\r", b"y"):
            with daemon.lock:
                command_start = len(daemon.commands)
                profile_before = json.loads(json.dumps(daemon.profile))
            tui_approval(binary, key)
            with daemon.lock:
                commands = daemon.commands[command_start:]
                if any(c not in {"system_info", "list_profiles", "get_profile"} for c in commands):
                    fail(f"GAME review issued a LACT write: {commands}")
                if daemon.profile != profile_before:
                    fail("GAME review changed fake LACT")
            if pending.read_bytes() != saved_pending:
                fail("GAME review changed pending rule")
            current = (config / "config.json").read_bytes()
            if key != b"y" and current != previous:
                fail(f"{key!r} approved GAME settings")
            if key == b"y":
                approved = json.loads(current)
                disabled = dict(profile_before)
                disabled.pop("rule", None)
                original = {**disabled, "rule": RULE}
                if (approved["fingerprints"]["Gaming"] != fingerprint(disabled)
                        or approved["exclusive_approval"]["original_hash"] != fingerprint(original)):
                    fail("GAME approval did not bind the reviewed settings")
        # Restore the unapproved baseline before separately exercising the CLI
        # approval path; its `y` must still be responsible for this change.
        (config / "config.json").write_bytes(previous)
        os.chmod(config / "config.json", 0o600)
        run(["gaming", "approve", "--apply"], "y")
        if pending.read_bytes() != saved_pending:
            fail("approval modified the pending rule")
        run(["gaming", "restore"])
        run(["gaming", "restore", "--apply"], "RESTORE")
        if daemon.profile != expected or pending.exists():
            fail("restore failed to round-trip or clear pending state")
        saved = json.loads((config / "config.json").read_text())
        if saved["fingerprints"]["Gaming"] != fingerprint(expected):
            fail("restored fingerprint is incorrect")
        print("gaming CLI e2e: preview, refusal, apply, redaction, fingerprint, reapproval, restore: PASS")
        return 0
    finally:
        daemon.stop.set()
        thread.join(timeout=1)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", required=True, help="already-built slactlib binary")
    parser.add_argument("--watch-bin", help="already-built slactlib-watch binary")
    parser.add_argument("--delay-only", action="store_true", help="measure watcher exit delays 0, 2, 10; requires --watch-bin")
    args = parser.parse_args()
    binary = pathlib.Path(args.bin).resolve()
    if not binary.is_file():
        parser.error(f"binary not found: {binary}")
    bwrap = shutil.which("bwrap")
    if not bwrap:
        parser.error("bubblewrap (bwrap) is required")
    with tempfile.TemporaryDirectory(prefix="lact-gaming-smoke-") as tmp:
        os.chmod(tmp, 0o700)
        command = [bwrap, "--die-with-parent", "--new-session", "--unshare-net", "--unshare-pid",
                   "--ro-bind", "/usr", "/usr"]
        for path in ("/lib", "/lib64"):
            if os.path.exists(path):
                command += ["--ro-bind", path, path]
        command += ["--tmpfs", "/run", "--dir", "/run/user", "--dir", "/app",
                    "--ro-bind", str(binary), "/app/slactlib"]
        if args.watch_bin:
            watcher = pathlib.Path(args.watch_bin).resolve()
            if not watcher.is_file():
                parser.error(f"watch binary not found: {watcher}")
            command += ["--ro-bind", str(watcher), "/app/slactlib-watch"]
        command += ["--ro-bind", str(pathlib.Path(__file__).resolve()), "/app/smoke.py",
                    "--bind", tmp, "/xdg", "--proc", "/proc", "--dev", "/dev",
                    "--clearenv", "--setenv", "PATH", "/usr/bin:/bin", "--setenv", "HOME", "/no-home"]
        for ns in ("mnt", "pid", "net"):
            command += ["--setenv", f"SMOKE_PARENT_{ns}", os.readlink(f"/proc/self/ns/{ns}")]
        command += ["--", "/usr/bin/python3", "/app/smoke.py", "--inside",
                    "/app/slactlib"]
        if not args.watch_bin:
            parser.error("--watch-bin is required for the live watcher check")
        command += ["--watch-bin", "/app/slactlib-watch"]
        if args.delay_only:
            command += ["--delay-only"]
        result = subprocess.run(command)
        return result.returncode


if __name__ == "__main__":
    # The internal entry runs after bwrap has hidden /run and HOME.
    if len(sys.argv) > 1 and sys.argv[1] == "--inside":
        internal = argparse.ArgumentParser()
        internal.add_argument("binary")
        internal.add_argument("--watch-bin")
        internal.add_argument("--delay-only", action="store_true")
        args = internal.parse_args(sys.argv[2:])
        try:
            # Refuse direct invocation before touching /xdg or /run. All three
            # namespaces must differ from those recorded by the launcher.
            for ns in ("mnt", "pid", "net"):
                parent = os.environ.get(f"SMOKE_PARENT_{ns}")
                if not parent or parent == os.readlink(f"/proc/self/ns/{ns}"):
                    fail("--inside requires the isolated bwrap launcher")
            raise SystemExit(inside(args.binary, args.watch_bin, args.delay_only))
        except Exception as exc:
            print(f"gaming-smoke: {exc}", file=sys.stderr)
            raise SystemExit(1)
    try:
        raise SystemExit(main())
    except Exception as exc:
        print(f"gaming-smoke: {exc}", file=sys.stderr)
        raise SystemExit(1)
