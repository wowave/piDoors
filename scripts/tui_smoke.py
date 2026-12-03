#!/usr/bin/env python3
"""Drive the pidoors TUI in a pseudo-terminal and print what it showed.

Answers the terminal queries (cursor position, keyboard enhancement, colours)
that a real terminal answers, feeds keystrokes on a schedule, then prints the
last screen with escape sequences stripped.

Usage: tui_smoke.py <cwd> <pidoors-binary> "<keystrokes>" <wait-seconds> [more keystrokes]
Keystrokes accept \\r (Enter), \\x1b (Esc), \\x1b[Z (Shift+Tab).
"""
import os, pty, re, select, sys, time, fcntl, termios, struct

cwd, binary = sys.argv[1], sys.argv[2]
script = []
args = sys.argv[3:]
for i in range(0, len(args), 2):
    text = args[i].encode().decode("unicode_escape")
    wait = float(args[i + 1])
    script.append((text, wait))

pid, fd = pty.fork()
if pid == 0:
    os.chdir(cwd)
    os.environ["TERM"] = "xterm-256color"
    pass
    os.execv(binary, [binary])
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 110, 0, 0))

out = bytearray()
def pump(duration):
    end = time.time() + duration
    while time.time() < end:
        r, _, _ = select.select([fd], [], [], 0.05)
        if not r:
            continue
        try:
            data = os.read(fd, 65536)
        except OSError:
            return False
        if not data:
            return False
        out.extend(data)
        # Answer terminal queries exactly like xterm would.
        if b"\x1b[6n" in data:
            os.write(fd, b"\x1b[1;1R")
        if b"\x1b[?u" in data or b"\x1b[?1u" in data:
            os.write(fd, b"\x1b[?0u")
        if b"\x1b]11;?\x1b\\" in data or b"\x1b]11;?\x07" in data:
            os.write(fd, b"\x1b]11;rgb:0000/0000/0000\x1b\\")
    return True

pump(1.5)
for text, wait in script:
    os.write(fd, text.encode())
    pump(wait)
alive = pump(1.0)
if alive:
    os.kill(pid, 15)
os.waitpid(pid, 0)

s = out.decode("utf-8", "replace")
try:
    import pyte
    screen = pyte.Screen(110, 40)
    stream = pyte.ByteStream(screen)
    stream.feed(bytes(out))
    rows = []
    for y in range(screen.lines):
        row = "".join(screen.buffer[y][x].data for x in range(screen.columns))
        rows.append(row.rstrip())
    print("\n".join(rows))
except ImportError:
    s = re.sub(r"\x1b\][^\x07\x1b]*(\x07|\x1b\\)", "", s)
    s = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", s)
    s = re.sub(r"\x1b[()][0-9A-B]", "", s)
    print(s.replace("\r", ""))
