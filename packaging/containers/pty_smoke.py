#!/usr/bin/env python3
"""Exercise the installed demo through a controlling PTY."""
import fcntl
import os
import pty
import re
import select
import signal
import struct
import sys
import termios
import time

binary = sys.argv[1] if len(sys.argv) > 1 else "/usr/bin/slactlib"
pid, master = pty.fork()
if pid == 0:
    os.execve(binary, ["slactlib", "--demo"],
              dict(os.environ, TERM="xterm-256color"))


def resize(rows, cols):
    fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


history = bytearray()


def screen_text():
    # Ratatui writes incremental cursor moves, so search the reconstructed
    # screen rather than looking for contiguous bytes in the PTY stream.
    cells = [[" "] * 120 for _ in range(40)]
    row = col = 0
    text = history.decode(errors="replace")
    for token in re.findall(r"\x1b\[[0-?]*[ -/]*[@-~]|[^\x1b]", text):
        if token.startswith("\x1b["):
            code, args = token[-1], token[2:-1]
            if code in "Hf" and not args.startswith("?"):
                parts = args.split(";")
                row = int(parts[0] or 1) - 1
                col = int(parts[1] or 1) - 1 if len(parts) > 1 else 0
            elif code == "J" and args in ("2", "3"):
                cells = [[" "] * 120 for _ in range(40)]
            elif code == "K" and args in ("", "0") and 0 <= row < 40:
                cells[row][max(0, col):] = [" "] * (120 - max(0, col))
        elif token == "\r":
            col = 0
        elif token == "\n":
            row += 1
        elif 0 <= row < 40 and 0 <= col < 120 and token >= " ":
            cells[row][col] = token
            col += 1
    return "\n".join("".join(line).rstrip() for line in cells)


def wait_for(needle):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if select.select([master], [], [], 0.2)[0]:
            try:
                history.extend(os.read(master, 65536))
            except OSError:
                break
            if needle.decode() in screen_text():
                return
    raise RuntimeError(f"Missing {needle!r}; screen:\n{screen_text()}")


try:
    resize(24, 80)
    wait_for(b"Profile setup")
    wait_for(b"Save settings")
    os.write(master, b"j\r")
    wait_for(b"Mapping rules")
    os.write(master, b"\r")
    wait_for(b"Available targets")
    os.write(master, b"\x1b")
    time.sleep(0.3)
    os.write(master, b"\x1b")
    time.sleep(0.3)
    os.write(master, b"jjjj\r")
    wait_for(b"Local findings")
    os.write(master, b"\x1b")
    time.sleep(0.3)
    os.write(master, b"s")
    wait_for(b"Save this configuration?")
    os.write(master, b"\r")  # No is the default.
    wait_for(b"Profile setup")
    os.write(master, b"s")
    wait_for(b"Save this configuration?")
    os.write(master, b"y")
    wait_for(b"Demo save simulated")
    os.write(master, b"\r")
    wait_for(b"Profile setup")
    os.write(master, b"?")
    wait_for(b"Navigation")
    resize(30, 100)
    wait_for(b"Navigation")
    os.write(master, b"q")
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        done, status = os.waitpid(pid, os.WNOHANG)
        if done:
            if os.waitstatus_to_exitcode(status):
                raise RuntimeError("Demo exited unsuccessfully")
            break
        time.sleep(0.05)
    else:
        raise RuntimeError("Demo did not exit")
    print("PTY demo 80x24, mappings, targets, diagnostics, Save No/Yes, Help, resize 100x30, quit: passed")
finally:
    try:
        if os.waitpid(pid, os.WNOHANG)[0] == 0:
            os.kill(pid, signal.SIGTERM)
            os.waitpid(pid, 0)
    except ChildProcessError:
        pass
    os.close(master)
