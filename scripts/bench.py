#!/usr/bin/env python3
"""Measure the release watcher. Game mode requires an unpacked, verified Arch root."""
import argparse
import json
import os
from pathlib import Path
import select
import shutil
import signal
import subprocess as sp
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
WATCH = ROOT / "target/release/slactlib-watch"


def sample(pid):
    p = Path(f"/proc/{pid}")
    runtime = int((p / "schedstat").read_text().split()[0])
    fields = dict(line.split(":", 1) for line in (p / "smaps_rollup").read_text().splitlines() if ":" in line)
    return {"cpu_ns": runtime, "rss_kib": int(fields["Rss"].split()[0]), "pss_kib": int(fields["Pss"].split()[0])}


def stop(p):
    if p and p.poll() is None:
        os.killpg(p.pid, signal.SIGTERM)
        try:
            p.wait(timeout=3)
        except sp.TimeoutExpired:
            os.killpg(p.pid, signal.SIGKILL)
            p.wait()


def watcher(args):
    p = sp.Popen([str(WATCH), "--dry-run", *args], stdout=sp.PIPE, bufsize=0, start_new_session=True)
    if not select.select([p.stdout], [], [], 10)[0]:
        stop(p)
        raise RuntimeError("watcher startup timed out")
    line = p.stdout.readline()
    if not line:
        p.wait()
        raise RuntimeError(f"watcher exited {p.returncode}")
    return p, json.loads(line)


def metrics(a, b, wall):
    cpu = b["cpu_ns"] - a["cpu_ns"]
    return {"duration_s": wall / 1e9, "cpu_ms": cpu / 1e6, "cpu_core_percent": 100 * cpu / wall,
            "rss_kib": b["rss_kib"], "pss_kib": b["pss_kib"]}


def idle(seconds, configured=False):
    p, ready = watcher(["--configured"] if configured else [])
    try:
        a = sample(p.pid)
        t = time.monotonic_ns()
        time.sleep(seconds)
        elapsed = time.monotonic_ns() - t
        b = sample(p.pid)
        print(json.dumps({"scenario": "idle_watcher", "ready": ready, "startup_cpu_ms": a["cpu_ns"] / 1e6,
                          **metrics(a, b, elapsed)}, ensure_ascii=False), flush=True)
    finally:
        stop(p)


def observe_events(p, start, seconds, child=None):
    events, pending = [], b""
    end = start + seconds
    exit_at = None
    while time.monotonic() < end:
        if child and child.poll() is not None and exit_at is None:
            exit_at = time.monotonic()
            if exit_at - start < 1 and child.returncode != 0:
                raise RuntimeError(f"child exited early: {child.returncode}")
        if select.select([p.stdout], [], [], min(0.02, max(0, end - time.monotonic())))[0]:
            chunk = os.read(p.stdout.fileno(), 65536)
            if not chunk:
                raise RuntimeError("watcher stopped unexpectedly")
            pending += chunk
            while b"\n" in pending:
                line, pending = pending.split(b"\n", 1)
                event = json.loads(line)
                event["received_after_ms"] = (time.monotonic() - start) * 1000
                if exit_at is not None:
                    event["received_after_observed_exit_ms"] = (time.monotonic() - exit_at) * 1000
                events.append(event)
    return events


def synthetic():
    with tempfile.TemporaryDirectory(prefix="lact-t002-synthetic-") as temp:
        exe = Path(temp) / "t002-game"
        shutil.copy("/usr/bin/sleep", exe)
        for fallback in (False, True):
            args = ["--manual-only", "--game", exe.name] + (["--fallback"] if fallback else [])
            p, ready = watcher(args)
            child = None
            try:
                start = time.monotonic()
                child = sp.Popen([str(exe), "8" if fallback else "2"], start_new_session=True)
                events = observe_events(p, start, 14 if fallback else 8, child)
                print(json.dumps({"scenario": "synthetic_manual_fallback" if fallback else "synthetic_manual_connector",
                                  "ready": ready, "events": events}), flush=True)
            finally:
                stop(child)
                stop(p)


def xauth(path, display, cookie):
    sp.run(["xauth", "-f", str(path), "add", display, ".", cookie], check=True,
           stdout=sp.DEVNULL, stderr=sp.PIPE)


# Query only the private Xvfb root window; no window manager is required.
WINDOWS = r"""
import ctypes as c
x = c.CDLL("libX11.so.6")
x.XOpenDisplay.argtypes = [c.c_char_p]; x.XOpenDisplay.restype = c.c_void_p
x.XDefaultRootWindow.argtypes = [c.c_void_p]; x.XDefaultRootWindow.restype = c.c_ulong
x.XQueryTree.argtypes = [c.c_void_p, c.c_ulong, c.POINTER(c.c_ulong), c.POINTER(c.c_ulong), c.POINTER(c.POINTER(c.c_ulong)), c.POINTER(c.c_uint)]
x.XFetchName.argtypes = [c.c_void_p, c.c_ulong, c.POINTER(c.c_char_p)]
x.XFree.argtypes = [c.c_void_p]; x.XCloseDisplay.argtypes = [c.c_void_p]
d = x.XOpenDisplay(None)
if not d: raise SystemExit("cannot open private display")
root = x.XDefaultRootWindow(d); parent = c.c_ulong(); actual = c.c_ulong(); count = c.c_uint(); children = c.POINTER(c.c_ulong)()
if x.XQueryTree(d, root, c.byref(actual), c.byref(parent), c.byref(children), c.byref(count)):
    for i in range(count.value):
        name = c.c_char_p()
        if x.XFetchName(d, children[i], c.byref(name)) and name.value:
            print(name.value.decode(errors="replace")); x.XFree(name)
    if children: x.XFree(children)
x.XCloseDisplay(d)
"""


def game(root, seconds, logs, configured=False):
    root = Path(root).resolve()
    logs = Path(logs).resolve()
    logs.mkdir(parents=True, exist_ok=True)
    if sp.run(["pgrep", "-u", str(os.getuid()), "-x", "openttd"], stdout=sp.DEVNULL).returncode == 0:
        raise RuntimeError("OpenTTD is already running; refusing to launch another instance")
    with tempfile.TemporaryDirectory(prefix="slactlib-game-") as temp:
        run = Path(temp)
        home = run / "home"
        home.mkdir()
        for name in ("baseset", "lang", "data", "scripts"):
            (home / name).symlink_to(root / "root/usr/share/openttd" / name, target_is_directory=True)
        runtime = run / "runtime"
        runtime.mkdir(mode=0o700)
        cookie = os.urandom(16).hex()
        server_auth = run / "server.auth"
        xauth(server_auth, ":0", cookie)
        r, w = os.pipe()
        xvfb = p = child = None
        with (logs / "xvfb.log").open("wb") as xlog, (logs / "game.log").open("wb") as glog:
            try:
                xvfb = sp.Popen([str(root / "root/usr/bin/Xvfb"), "-displayfd", str(w), "-screen", "0", "1024x768x24",
                                 "-nolisten", "tcp", "-noreset", "-extension", "GLX", "-auth", str(server_auth)],
                                pass_fds=(w,), stdout=xlog, stderr=xlog, start_new_session=True)
                os.close(w)
                if not select.select([r], [], [], 10)[0]:
                    raise RuntimeError("Xvfb did not start")
                display = ":" + os.read(r, 64).decode().strip()
                client_auth = run / "client.auth"
                xauth(client_auth, display, cookie)
                env = {"PATH": "/usr/bin:/bin", "HOME": str(home), "XDG_CONFIG_HOME": str(home / "config"),
                       "XDG_DATA_HOME": str(home / "data"), "XDG_CACHE_HOME": str(home / "cache"),
                       "XDG_RUNTIME_DIR": str(runtime), "DISPLAY": display, "XAUTHORITY": str(client_auth),
                       "LD_LIBRARY_PATH": str(root / "root/usr/lib"), "SDL_VIDEODRIVER": "x11",
                       "SDL_AUDIODRIVER": "dummy", "LIBGL_ALWAYS_SOFTWARE": "1"}
                p, ready = watcher(["--configured"] if configured else ["--manual-only", "--game", "openttd"])
                cmd = ["bwrap", "--die-with-parent", "--unshare-net", "--ro-bind", "/", "/", "--bind", str(run), str(run),
                       "--dev", "/dev", "--proc", "/proc", "--", str(root / "root/usr/bin/openttd"),
                       "-X", "-x", "-QQ", "-c", str(home / "openttd.cfg"), "-v", "sdl", "-s", "null", "-m", "null", "-r", "800x600"]
                a = sample(p.pid)
                start = time.monotonic()
                child = sp.Popen(cmd, cwd=home, env=env, stdout=glog, stderr=glog, start_new_session=True)
                events = observe_events(p, start, seconds, child)
                b = sample(p.pid)
                elapsed = int((time.monotonic() - start) * 1e9)
                windows = sp.run([sys.executable, "-c", WINDOWS], env=env, capture_output=True, text=True, timeout=5)
                (logs / "windows.log").write_text(windows.stdout + windows.stderr)
                sp.run(["import", "-window", "root", str(logs / "menu.png")], env=env,
                       stdout=sp.DEVNULL, stderr=sp.DEVNULL, timeout=10, check=False)
                alive = child.poll() is None
                stop(child)
                exit_start = time.monotonic()
                events += observe_events(p, exit_start, 6.5)
                print(json.dumps({"scenario": "openttd_isolated_manual_rule", "ready": ready, "alive_at_end": alive,
                                  "window_found": "OpenTTD" in windows.stdout, "events": events, **metrics(a, b, elapsed)}, ensure_ascii=False), flush=True)
                modes = [e.get("mode") for e in events if e.get("event") == "transition"]
                if not alive or "OpenTTD" not in windows.stdout or modes != ["GAME", "DESKTOP"]:
                    raise RuntimeError(f"OpenTTD menu or transitions not verified; see {logs}")
            finally:
                os.close(r)
                stop(child)
                stop(p)
                stop(xvfb)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("scenario", choices=["idle", "synthetic", "game"])
    parser.add_argument("--seconds", type=float, default=65)
    parser.add_argument("--game-root")
    parser.add_argument("--logs", default="/tmp/lact-t002-game-logs")
    parser.add_argument("--configured", action="store_true", help="read the temporary configured rules")
    args = parser.parse_args()
    if args.scenario == "idle": idle(args.seconds, args.configured)
    elif args.scenario == "synthetic": synthetic()
    elif args.game_root: game(args.game_root, args.seconds, args.logs, args.configured)
    else: parser.error("game requires --game-root")


if __name__ == "__main__":
    main()
