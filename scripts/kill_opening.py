"""Kills an installed app while it opens, and looks what becomes of its server.

Usage: kill_opening.py <the app's program> <its folder> <with-app or next-start>

An app promises one of two things in its caller: that its server ends with the
app, or that the next start of the app ends one that was left. Five moments are
tried, from the first process of the app's own to the first page. It can miss a
fault that shows only sometimes.

Only for a copy of the app that nobody uses, and once at a time: it first ends
what runs from the folder, which would be another check's app too."""

import contextlib
import ctypes
import os
import re
import signal
import struct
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


# What runs, as {(its number, when it started): (its program's path, what it was
# started with)}. The path is the system's: a server can give itself another name,
# as Puma does. Number and start stay the same if it does that, or if it becomes
# another program, and no later process has both.


def linux():
    found = {}
    for process in Path("/proc").glob("[0-9]*"):
        with contextlib.suppress(OSError):  # It has ended, or is the system's.
            path = os.readlink(process / "exe")
            started = (process / "stat").read_text(errors="replace").rpartition(")")[2].split()[19]
            line = (process / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace")
            found[int(process.name), started] = path, line.strip()
    return found


def macos():
    libproc = ctypes.CDLL("/usr/lib/libproc.dylib")
    found, path, info = {}, ctypes.create_string_buffer(4096), ctypes.create_string_buffer(136)
    for entry in output("ps", "-axww", "-o", "pid=,command=").splitlines():
        pid, _, line = entry.strip().partition(" ")
        # PROC_PIDTBSDINFO. It has the state second, where 5 is ended, and the start last.
        if libproc.proc_pidinfo(int(pid), 3, ctypes.c_uint64(0), info, 136) != 136 or struct.unpack_from("I", info, 4)[0] == 5:
            continue
        size = libproc.proc_pidpath(int(pid), path, 4096)
        found[int(pid), struct.unpack_from("QQ", info, 120)] = path.raw[:max(size, 0)].decode(errors="replace"), line
    return found


def windows():
    """Without what they were started with: asking for that takes seconds."""
    kernel = ctypes.WinDLL("kernel32")
    kernel.OpenProcess.restype = ctypes.c_void_p
    pids, size = (ctypes.c_uint32 * 16384)(), ctypes.c_uint32()
    if not kernel.K32EnumProcesses(pids, ctypes.sizeof(pids), ctypes.byref(size)):
        raise ctypes.WinError()
    found = {}
    for pid in pids[:size.value // 4]:
        process = ctypes.c_void_p(kernel.OpenProcess(0x1000, False, pid))  # PROCESS_QUERY_LIMITED_INFORMATION
        if not process:
            continue  # It has ended, or is the system's.
        times, code = (ctypes.c_uint64 * 4)(), ctypes.c_uint32()
        path, length = ctypes.create_unicode_buffer(32768), ctypes.c_uint32(32768)
        kernel.GetProcessTimes(process, *(ctypes.byref(times, 8 * n) for n in range(4)))
        kernel.GetExitCodeProcess(process, ctypes.byref(code))
        kernel.QueryFullProcessImageNameW(process, 0, path, ctypes.byref(length))
        kernel.CloseHandle(process)
        if code.value == 259:  # STILL_ACTIVE
            found[pid, times[0]] = path.value, ""
    return found


processes = {"linux": linux, "darwin": macos, "win32": windows}[sys.platform]


def ports(pids):
    """Where these processes listen. No other port is asked for a page."""
    pids = {str(pid) for pid in pids}
    if not pids:
        return set()
    if sys.platform == "win32":
        listed = re.findall(r"^\s*TCP\s+\S+:(\d+)\s+\S+:0\s+\S+\s+(\d+)\s*$", output("netstat", "-ano"), re.M)
        return {int(port) for port, pid in listed if pid in pids}
    if sys.platform == "darwin":
        # It ends with 1 if one of them has none.
        listed = subprocess.run(["lsof", "-nP", "-a", "-p", ",".join(pids), "-iTCP", "-sTCP:LISTEN", "-Fn"],
                                capture_output=True, text=True, check=False).stdout
        return {int(port) for port in re.findall(r"^n.*:(\d+)$", listed, re.M)}
    sockets = set()
    for pid in pids:
        with contextlib.suppress(OSError):  # It has ended.
            for file in Path(f"/proc/{pid}/fd").iterdir():
                with contextlib.suppress(OSError):
                    sockets.add(os.readlink(file))
    listed = [line.split() for file in ("tcp", "tcp6") if (table := Path("/proc/net", file)).exists()
              for line in table.read_text().splitlines()[1:]]
    return {int(line[1].rpartition(":")[2], 16) for line in listed if line[3] == "0A" and f"socket:[{line[9]}]" in sockets}


def lines(found):
    return "\n".join(f"{pid} {path} {line[:300]}" for (pid, _), (path, line) in found.items())


class App:
    def __init__(self, program, folder):
        # As the system writes them: not through a link, and without RUNNER~1.
        self.program, self.folder = os.path.realpath(program), os.path.realpath(folder)
        self.names = tuple(re.compile(re.escape(name) + r"[\\/]") for name in {folder, self.folder})
        self.process, self.known, self.others = None, set(), set()
        # An earlier start may have left a server.
        before = {key for key, (path, _) in processes().items() if path == self.program or self.has(path)}
        for pid, _ in before:
            with contextlib.suppress(OSError):
                os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))
        until = time.monotonic() + LEFT
        while before & processes().keys() and time.monotonic() < until:
            time.sleep(0.5)
        began = time.monotonic()
        self.others = set(processes())
        print(f"One look at what runs takes {time.monotonic() - began:.2f} seconds", flush=True)

    def has(self, text):
        """If this is in the app's folder, and not in one whose name only begins the same."""
        return any(name.match(text) for name in self.names)

    def own(self):
        """What the app started from its folder, also once it has another name. On
        macOS and Linux also what was started with the folder in its command line,
        by whoever it was: a stranger's program that starts so during the check
        counts too. It can fail the check and be asked for a page; it is not ended."""
        found = processes()
        for key, (path, line) in found.items():
            if key not in self.others and (self.has(path) or any(name.search(line) for name in self.names)):
                self.known.add(key)
        own = self.process and self.process.pid
        return {key: what for key, what in found.items() if key in self.known and key[0] != own}

    def start(self):
        self.old = self.own()
        self.process = subprocess.Popen([self.program], stdin=subprocess.DEVNULL,
                                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.started = time.monotonic()

    def wait(self, what, found):
        """How long after the start it was so."""
        while not found():
            if self.process.poll() is not None:
                sys.exit(f"::error::the app ended before {what}")
            if time.monotonic() - self.started > OPENS:
                sys.exit(f"::error::not after {OPENS} seconds: {what}. What runs from the app's folder:\n" + lines(self.own()))
            time.sleep(0.02)
        return time.monotonic() - self.started

    def has_begun(self):
        return self.own().keys() - self.old.keys()

    def has_page(self):
        return ask_page.main(*ports(pid for pid, _ in self.has_begun()), say=lambda _: None) == 0

    def kill(self):
        if self.process:
            self.process.kill()
            self.process.wait()

    def gone(self, these=None):
        """What is left of these, or of all, if they do not end in time. One look
        without any is not enough: another may just be starting."""
        until, empty = time.monotonic() + LEFT, 0
        while empty < 2:
            left = {key: what for key, what in self.own().items() if these is None or key in these}
            if left and time.monotonic() > until:
                return left
            empty = 0 if left else empty + 1
            time.sleep(0.5 if left else 1)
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
        first = app.wait("a process of its own", app.has_begun)
        opened = app.wait("its page", app.has_page)
        app.kill()
        if promise == "with-app":
            app.gone()
    print(f"It opens in {opened:.2f} seconds; its first process is there after {first:.2f}", flush=True)
    moments = []
    for part in MOMENTS:
        app.start()
        app.wait("a process of its own", app.has_begun)
        time.sleep(part * max(opened - first, 0))
        app.kill()
        moments.append(time.monotonic() - app.started)
        if promise == "next-start":
            # What the start finds is what the kill left.
            app.start()
            left = app.old
            app.wait("its page", app.has_page)
            left = app.gone(left)
            app.kill()
        else:
            left = app.gone()
        if left:
            sys.exit(f"::error::killed {moments[-1]:.2f} seconds after its start, the app leaves this running:\n" + lines(left))
        print(f"Killed after {moments[-1]:.2f} seconds: nothing is left", flush=True)
    print(f"It was killed between {min(moments):.2f} and {max(moments):.2f} seconds after its start", flush=True)


if __name__ == "__main__":
    main(*sys.argv[1:])
