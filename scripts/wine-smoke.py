#!/usr/bin/env python3
"""Run a harmless Wine command and the dry-run watcher in private namespaces."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
WATCH = ROOT / "target/release/slactlib-watch"


def inside():
    result = sp.run(["wine", "cmd.exe", "/c", "echo", "slactlib-wine-ok"],
                    capture_output=True, text=True, timeout=90, check=True)
    if "slactlib-wine-ok" not in result.stdout:
        raise RuntimeError("Wine did not return the expected output")
    print("Wine cmd.exe: echo OK", flush=True)
    child = sp.Popen(["wine", "cmd.exe", "/c", "pause"], stdin=sp.PIPE,
                     stdout=sp.PIPE, stderr=sp.PIPE)
    try:
        time.sleep(2)
        if child.poll() is not None:
            raise RuntimeError("Wine exited before the observation")
        probe = sp.run([str(WATCH), "--dry-run", "--seconds", "0"],
                       capture_output=True, text=True, timeout=15, check=True)
        ready = json.loads(probe.stdout)
        print("Watcher:", json.dumps(ready), flush=True)
        if ready["mode"] != "DESKTOP":
            raise RuntimeError("Ordinary Wine command was classified as a game")
    finally:
        try:
            child.communicate(b"\n", timeout=5)
        except sp.TimeoutExpired:
            child.kill()
            child.communicate()


def main():
    if len(sys.argv) > 1 and sys.argv[1] == "--inside":
        inside()
        return
    if not WATCH.is_file():
        raise SystemExit("Build target/release/slactlib-watch first")
    # Keep the writable area outside /tmp, which is private inside the sandbox.
    with tempfile.TemporaryDirectory(prefix="wine-smoke-", dir=ROOT / "target") as tmp:
        d = Path(tmp)
        for name in ("home", "runtime", "config", "cache", "data"):
            (d / name).mkdir(mode=0o700)
        env = {"PATH": "/usr/bin:/bin", "HOME": str(d / "home"),
               "WINEPREFIX": str(d / "prefix"), "WINEDEBUG": "-all",
               "XDG_RUNTIME_DIR": str(d / "runtime"),
               "XDG_CONFIG_HOME": str(d / "config"),
               "XDG_CACHE_HOME": str(d / "cache"), "XDG_DATA_HOME": str(d / "data")}
        cmd = ["bwrap", "--die-with-parent", "--unshare-pid", "--unshare-net",
               "--ro-bind", "/", "/", "--bind", tmp, tmp, "--tmpfs", "/tmp",
               "--dev", "/dev", "--proc", "/proc", "--", sys.executable,
               str(Path(__file__).resolve()), "--inside"]
        sp.run(cmd, env=env, check=True, timeout=120)


if __name__ == "__main__":
    main()
