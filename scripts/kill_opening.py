"""Kills an installed app while it opens, and looks what becomes of its server.

Usage: kill_opening.py <the app's program> <its folder> <with-app or next-start>

An app promises one of two things in its caller: that its server ends with the
app, or that the next start of the app ends one that was left. Five moments are
tried, from the first process of the app's own to the first page. It has nothing
to say about a fault that is rarer than that."""

import contextlib
import json
import os
import re
import signal
import subprocess
import sys
import time
from pathlib import Path

import ask_page

LEFT = 20  # The 10 seconds an app gives its server, and as much again.
OPENS = 120
MOMENTS = (0, 0.25, 0.5, 0.75, 1)


def output(*command):
    return subprocess.run(command, check=True, capture_output=True, text=True, errors="replace").stdout


def processes():
    """Every process, as {pid: its program and what it was started with}."""
    if sys.platform == "linux":
        found = {}
        for process in Path("/proc").glob("[0-9]*"):
            try:
                line = (process / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace")
                found[int(process.name)] = f"{os.readlink(process / 'exe')} {line}"
            except OSError:
                continue  # It has ended, or is the system's.
        return found
    if sys.platform != "win32":
        lines = output("ps", "-axww", "-o", "pid=,command=").splitlines()
        return {int(pid): line for pid, line in (entry.split(None, 1) for entry in lines)}
    listed = output("pwsh", "-NoProfile", "-Command",
                    "Get-CimInstance Win32_Process | Select-Object ProcessId, ExecutablePath, CommandLine | ConvertTo-Json")
    return {p["ProcessId"]: f"{p['ExecutablePath']} {p['CommandLine']}" for p in json.loads(listed)}


def listening():
    if sys.platform == "linux":
        lines = [line.split() for line in Path("/proc/net/tcp").read_text().splitlines()[1:]]
        return {int(line[1].split(":")[1], 16) for line in lines if line[3] == "0A"}
    return {int(port) for port in re.findall(r"^\s*tcp\S*\s.*?127\.0\.0\.1[.:](\d+)\s.*LISTEN", output("netstat", "-an"), re.M | re.I)}


def lines(found):
    return "\n".join(f"{pid} {line[:400]}" for pid, line in found.items())


class App:
    def __init__(self, program, folder):
        self.program, self.folder = program, folder
        self.process = None
        # An earlier start may have left a server, and the next one takes its port again.
        before = {(pid, line) for pid, line in processes().items() if re.match("(/private)?" + re.escape(folder), line)}
        for pid, _ in before:
            with contextlib.suppress(OSError):
                os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))
        until = time.monotonic() + LEFT
        while before & processes().items() and time.monotonic() < until:
            time.sleep(0.5)
        self.others, self.elsewhere = processes().items(), listening()

    def own(self):
        """What runs from the app's folder, but for the desktop program itself.
        By number and name: Windows soon gives a number to another process."""
        return {pid: line for pid, line in processes().items()
                if self.folder in line and (pid, line) not in self.others and pid not in (self.process and self.process.pid, os.getpid())
                and not line.startswith(self.program)}

    def start(self):
        # An old server's port may be the new one's too, once that has ended.
        self.old, self.ports = set(self.own().items()), listening()
        self.process = subprocess.Popen([self.program], stdin=subprocess.DEVNULL,
                                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.started = time.monotonic()

    def wait(self, what, found, seconds):
        """How long after the start it was so."""
        while not found():
            if self.process.poll() is not None:
                sys.exit(f"::error::the app ended before {what}")
            if time.monotonic() - self.started > seconds:
                sys.exit(f"::error::not after {seconds} seconds: {what}. What runs from the app's folder:\n"
                         + lines({pid: line for pid, line in processes().items() if self.folder in line}))
            time.sleep(0.05)
        return time.monotonic() - self.started

    def has_page(self):
        ports = listening() - self.elsewhere - (self.ports if self.old & set(self.own().items()) else set())
        return ask_page.main(*ports, say=lambda _: None) == 0

    def kill(self):
        if self.process:
            self.process.kill()
            self.process.wait()

    def gone(self, these=None):
        """What is left of these, or of all, if they do not end in time."""
        until = time.monotonic() + LEFT
        while left := {pid: line for pid, line in self.own().items() if these is None or these.get(pid) == line}:
            if time.monotonic() > until:
                return left
            time.sleep(0.5)
        return {}


def main(program, folder, promise):
    app = App(program, folder)
    try:
        kill_five_times(app, promise)
    finally:
        app.kill()


def kill_five_times(app, promise):
    # Once as a person does, for how long it takes with its data there.
    for _ in range(2):
        app.start()
        first = app.wait("a process of its own", lambda: app.own().items() - app.old, OPENS)
        opened = app.wait("its page", app.has_page, OPENS)
        app.kill()
        if promise == "with-app":
            app.gone()
    print(f"It opens in {opened:.1f} seconds; its first process is there after {first:.1f}")
    for part in MOMENTS:
        app.start()
        app.wait("a process of its own", lambda: app.own().items() - app.old, OPENS)
        time.sleep(part * max(opened - first, 0))
        after = time.monotonic() - app.started
        left = app.own()
        app.kill()
        if promise == "next-start":
            app.start()
            app.wait("its page", app.has_page, OPENS)
            left = app.gone(left)
            app.kill()
        else:
            # Also what it was just about to start.
            left = app.gone()
        if left:
            sys.exit(f"::error::killed {after:.1f} seconds after its start, the app leaves this running:\n"
                     + lines(left))
        print(f"Killed after {after:.1f} seconds: nothing is left")


if __name__ == "__main__":
    main(*sys.argv[1:])
