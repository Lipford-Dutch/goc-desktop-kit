"""Tests for scripts/: python3 -m unittest discover tests"""

import base64
import contextlib
import hashlib
import io
import json
import os
import plistlib
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent.parent / "scripts"
sys.path.insert(0, str(SCRIPTS))
import check_links  # noqa: E402
import check_oldest  # noqa: E402
import entitlements  # noqa: E402
import kill_opening  # noqa: E402
import publish  # noqa: E402
import rehearse  # noqa: E402

SHA = "a" * 40
# A server of Python's asks for this computer's name, which takes macOS half a minute.
socket.getfqdn = lambda *_: "localhost"


class CheckLinks(unittest.TestCase):
    def found(self, check, output, own=True, files=()):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            for name in files:
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text("")
            names = {Path(f).name for f in files if not f.startswith("Windows/")}
            with mock.patch.object(check_links, "output", lambda *c: "Mach-O" if c[0] == "file" else output), \
                    mock.patch.dict(os.environ, SYSTEMROOT=str(root / "Windows")):
                return list(check(root / "bin/server", root, names, own))

    def test_linux(self):
        loads = "  NEEDED   libc.so.6\n  NEEDED   libssl.so.3\n  RUNPATH   $ORIGIN/../lib:/home/runner/lib\n"
        self.assertEqual(self.found(check_links.linux, loads), ["search path /home/runner/lib", "libssl.so.3"])
        self.assertEqual(self.found(check_links.linux, loads, files=["lib/libssl.so.3"]), ["search path /home/runner/lib"])
        # The window's program may use what the package depends on.
        self.assertEqual(self.found(check_links.linux, "  NEEDED   libgtk-3.so.0\n", own=False), [])

    def test_macos(self):
        def loads(path):
            return f"         name {path} (offset 24)\n"
        for path in ["/usr/lib/libSystem.B.dylib", "@loader_path/../lib/a.dylib", "@rpath/a.dylib"]:
            self.assertEqual(self.found(check_links.mac, loads(path), files=["lib/a.dylib"]), [], path)
        for path in ["/opt/homebrew/lib/a.dylib", "@loader_path/../lib/b.dylib", "@rpath/b.dylib", "@loader_path/../../a.dylib"]:
            self.assertEqual(self.found(check_links.mac, loads(path), files=["lib/a.dylib"]), [path])

    def test_windows(self):
        files = ["Windows/System32/KERNEL32.dll", "Windows/System32/VCRUNTIME140.dll", "bin/own.dll"]
        loads = "".join(f"    DLL Name: {d}\n" for d in (
            "KERNEL32.dll", "api-ms-win-crt-heap-l1-1-0.dll", "OWN.dll", "VCRUNTIME140.dll", "gone.dll", "C:\\x\\y.dll"))
        # The Visual C++ runtime is on build machines, not on every computer.
        self.assertEqual(
            self.found(check_links.windows, loads, files=files), ["VCRUNTIME140.dll", "gone.dll", "C:\\x\\y.dll"])


class CheckOldest(unittest.TestCase):
    def found(self, check, said, oldest, content=b"", names=()):
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp) / "server"
            file.write_bytes(content)
            with mock.patch.object(check_oldest, "output", lambda *c: "Mach-O" if c[0] == "file" else said(c[-1])):
                return list(check(file, names, oldest))

    def test_macos(self):
        new = "      cmd LC_BUILD_VERSION\n  cmdsize 32\n platform {}\n    minos {}\n      sdk 26.2\n"
        old = "      cmd LC_VERSION_MIN_MACOSX\n  cmdsize 16\n  version {}\n      sdk 10.15\n"
        for loads in (new.format(1, "15.0"), new.format("MACOS", "11.0"), old.format("10.13"), new.format(2, "17.0"), ""):
            self.assertEqual(self.found(check_oldest.mac, lambda _: loads, "15.0"), [], loads)
        for loads in (new.format(1, "15.4"), new.format("MACOS", "26.0"), old.format("15.1"),
                      new.format(1, "11.0") + new.format(1, "26.0")):
            self.assertEqual(len(self.found(check_oldest.mac, lambda _: loads, "15.0")), 1, loads)

    def test_linux(self):
        system = """
Version definition section '.gnu.version_d' contains 3 entries:
  000000: Rev: 1  Flags: BASE  Index: 1  Cnt: 1  Name: libc.so.6
  0x001c: Rev: 1  Flags: none  Index: 2  Cnt: 1  Name: GLIBC_2.38
  0x0038: Rev: 1  Flags: WEAK  Index: 3  Cnt: 1  Name: GLIBC_2.39
"""
        program = """
Version needs section '.gnu.version_r' contains 2 entries:
  000000: Version: 1  File: libc.so.6  Cnt: 3
  0x0010:   Name: GLIBC_2.39  Flags: none  Version: 4
  0x0020:   Name: GLIBC_2.44  Flags: WEAK  Version: 3
  0x0030:   Name: GLIBC_2.43  Flags: none  Version: 2
  0x0040: Version: 1  File: libown.so.1  Cnt: 1
  0x0050:   Name: OWN_9  Flags: none  Version: 5
"""
        elf = b"\x7fELF" + bytes(14) + (62).to_bytes(2, "little")
        with tempfile.TemporaryDirectory() as tmp:
            for name in ("libc.so.6", "libown.so.1"):
                (Path(tmp) / name).write_text("")
            with mock.patch.object(check_oldest, "LIBRARIES", [Path(tmp)]):
                def found(names, content=elf):
                    said = lambda file: program if file.endswith("server") else system
                    return self.found(check_oldest.linux, said, "24.04", content, names)
                self.assertEqual(found({"libown.so.1"}), ["GLIBC_2.43 of libc.so.6"])
                self.assertEqual(found(()), ["GLIBC_2.43 of libc.so.6", "OWN_9 of libown.so.1"])
                # A program for another processor is not for this system at all.
                self.assertEqual(found((), elf[:18] + b"\xb7\0"), [])

    def test_windows(self):
        def program(system, subsystem):
            data = bytearray(0x200)
            data[:2], data[0x3C], data[0x80:0x84] = b"MZ", 0x80, b"PE\0\0"
            for at, version in ((40, system), (48, subsystem)):
                for n, part in enumerate(version):
                    data[0x98 + at + 2 * n] = part
            return bytes(data)
        for asked, count in (((6, 0), (6, 2)), 0), (((10, 0), (10, 0)), 0), (((6, 0), (10, 1)), 1), (((11, 0), (6, 0)), 1):
            self.assertEqual(len(self.found(check_oldest.windows, None, "10.0", program(*asked))), count, asked)


class AskPage(unittest.TestCase):
    """CI runs these on each system too."""

    PAGE = (200, "text/html; charset=utf-8", b"""<link rel="icon" href="icon.svg"><link rel=canonical href=/no>
<link rel="stylesheet" href="/app.css"><script src="/app.js"></script><img src="https://example.com/far.png">
<img src="data:image/png;base64,AA">""")
    FILES = {"/icon.svg": (200, "image/svg+xml", b"x"), "/app.css": (200, "text/css", b"x"),
             "/app.js": (200, "text/javascript", b"x")}

    def ask(self, answers):
        """Its exit code and what it says about a server with these answers."""
        class Server(BaseHTTPRequestHandler):
            def do_GET(self):
                status, kind, body = answers.get(self.path, (404, "text/html", b"no"))
                if self.path == "/signed-in" and "seen=1" not in self.headers.get("Cookie", ""):
                    status = 500
                self.send_response(status)
                if 300 <= status < 400:
                    self.send_header("Location", kind)
                    self.send_header("Set-Cookie", "seen=1")
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        with ThreadingHTTPServer(("127.0.0.1", 0), Server) as server, ThreadingHTTPServer(("127.0.0.1", 0), Server) as gone:
            gone.server_close()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            done = subprocess.run([sys.executable, SCRIPTS / "ask_page.py", str(gone.server_port), str(server.server_port)],
                                  capture_output=True, text=True, check=False)
            server.shutdown()
        self.assertEqual(done.stderr, "")
        return done.returncode, done.stdout

    def test_a_page_with_its_files(self):
        for first in ({"/": self.PAGE}, {"/": (302, "/setup", b""), "/setup": self.PAGE},
                      {"/": (302, "/signed-in", b""), "/signed-in": self.PAGE}):
            code, said = self.ask(self.FILES | first)
            self.assertEqual(code, 0, said)
            self.assertIn("the 3 files it names", said)
            self.assertNotIn("NOTE", said)

    def test_a_page_that_names_no_file(self):
        for page in (b"<title>App</title><p>Hello", b"Hello", b"<body><div id=root></div></body>"):
            code, said = self.ask({"/": (200, "text/html", page)})
            self.assertEqual(code, 0, said)
            self.assertIn("\nNOTE: ", said)

    def test_an_empty_page(self):
        for page in (b"", b" \n", b"<!DOCTYPE html><html><head><title>App</title><link rel=stylesheet href=/app.css>"
                     b"<style>p {}</style><script src=/app.js></script></head>\n<body>\n</body></html>"):
            code, said = self.ask(self.FILES | {"/": (200, "text/html", page)})
            self.assertEqual(code, 1, said)
            self.assertIn("the page is empty", said)

    def test_every_kind_of_file(self):
        for tag in ("<script src=/x></script>", "<img src=/x>", "<link rel=stylesheet href=/x>", "<link rel=icon href=/x>",
                    "<link rel=modulepreload href=/x>", "<link rel=preload href=/x>", "<link rel=manifest href=/x>"):
            code, said = self.ask({"/": (200, "text/html", f"{tag}<p>Hello".encode())})
            self.assertEqual(code, 1, tag)
            self.assertIn("/x, which answers 404", said)

    def test_a_page_that_is_broken(self):
        for answers, why in (
            ({"/": (500, "text/html", b"")}, "/ answers 500"),
            ({"/": (302, "/setup", b""), "/setup": (500, "text/html", b"")}, "/setup answers 500"),
            ({"/": (302, "/setup", b"")}, "/setup answers 404"),
            ({"/": (302, "http://example.com/", b"")}, "leads away"),
            ({"/": (302, "/", b"")}, "for ever"),
            (self.FILES | {"/": self.PAGE, "/app.css": (404, "text/css", b"")}, "/app.css, which answers 404"),
        ):
            code, said = self.ask(answers)
            self.assertEqual(code, 1, said)
            self.assertIn(why, said)

    def test_no_page_yet(self):
        for answer in ((403, "text/html", b""), (503, "text/html", b""), (200, "application/json", b"{}")):
            self.assertEqual(self.ask({"/": answer}), (2, ""))


class StartScripts(unittest.TestCase):
    """What the start scripts make of an app's answers. The system's own programs
    are stand-ins that say the app and its window are there. The server is real."""

    LINUX = {
        "sudo": 'shift 4; exec "$@"',  # nsenter -t <process> -n
        "docker": """case "$*" in
  run*) echo box ;;
  *State.Running*) echo true ;;
  *State.Pid*) echo 1 ;;
  *"test -e /tmp/ended") exit 1 ;;
  *"cat /proc/net/tcp") printf '0: 0100007F:%04X 0:0 0A 0\\n' "$PORT" ;;
  *kill_opening.py*) exit "$KILLED" ;;
esac""",
    }
    MACOS = {
        "hdiutil": "", "ditto": "", "open": "", "sw_vers": "echo 15.0",
        "pgrep": '[ "$1" != -f ] || echo "$APP"',
        "lsof": 'echo "n127.0.0.1:$PORT"', "plutil": "echo App",
        "python3": 'case "$1" in *kill_opening.py) exit "$KILLED" ;; esac; exec "$PYTHON" "$@"',
    }
    WINDOWS = """
function Get-Item { [pscustomobject]@{ FullName = "x"; Name = "App-setup.exe" } }
function Start-Process { [pscustomobject]@{ ExitCode = 0; HasExited = $false; Id = 1; StartTime = Get-Date } }
function Get-ItemProperty { [pscustomobject]@{ DisplayName = $env:PRODUCT; InstallLocation = "x" } }
function Get-ChildItem { [pscustomobject]@{ FullName = "x"; Name = "app.exe" } }
function Get-CimInstance {
  [pscustomobject]@{ ProcessId = 1; ParentProcessId = 0; Name = "app.exe"; Caption = "Windows" }
  if ($args[0] -eq "Win32_Process") { [pscustomobject]@{ ProcessId = 2; ParentProcessId = 1; Name = "msedgewebview2.exe" } }
}
function Get-NetTCPConnection { [pscustomobject]@{ OwningProcess = 1; LocalPort = $env:PORT } }
function Stop-Process {}
function Start-Sleep {}
function python {
  if ($args[0] -like "*kill_opening.py") { $global:LASTEXITCODE = [int]$env:KILLED } else { & $env:PYTHON @args }
}
& $env:SCRIPT x
exit $LASTEXITCODE
"""

    def start(self, system, *answers, killed=0):
        """Its exit code and what it says about a server with these answers to
        `/`, one after the other. After the last one it hangs up. `killed` is how
        killing it while it opens ends, which has its own tests."""
        left = list(answers)

        class Server(BaseHTTPRequestHandler):
            def do_GET(self):
                if not left:
                    return
                status, body = left.pop(0)
                self.send_response(status)
                self.send_header("Content-Type", "text/html")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Server) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            app = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
            env = os.environ | {"PORT": str(server.server_port), "APP": str(app.pid), "HOME": tmp, "PRODUCT": "App",
                                "PYTHON": sys.executable, "KILLED": str(killed), "SERVER_ENDS": "with-app"}
            if system == "windows":
                (Path(tmp) / "test.ps1").write_text(self.WINDOWS)
                command = ["pwsh", "-NoProfile", "-File", f"{tmp}/test.ps1"]
                env["SCRIPT"] = str(SCRIPTS / "start-windows.ps1")
            else:
                stands_in = {"linux": self.LINUX, "macos": self.MACOS}[system] | {"sleep": ""}
                for name, script in stands_in.items():
                    (Path(tmp) / name).write_text(f"#!/bin/bash\n{script}\n")
                    (Path(tmp) / name).chmod(0o755)
                command = ["bash", SCRIPTS / f"start-{system}.sh", f"{tmp}/App.file", "24.04", "killed"]
                env["PATH"] = f"{tmp}{os.pathsep}{env['PATH']}"
            try:
                done = subprocess.run(command, env=env, capture_output=True, text=True, check=False, timeout=100)
            finally:
                app.kill()
                app.wait()
                server.shutdown()
        return done.returncode, done.stdout + done.stderr

    def check(self, system):
        good, bad = (200, b"<p>Hello"), (500, b"")
        for answers, code, says in (
            ((good, good), 0, "it runs. http"),
            ((bad,), 1, "it does not run. The app's page is broken: http"),
            ((good,), 1, "it does not run. It had a page, but not 5 seconds later."),
            ((good, bad), 1, "5 seconds later. The app's page is broken: http"),
        ):
            with self.subTest(system=system, answers=answers):
                ended, said = self.start(system, *answers)
                self.assertIn(says, said)
                self.assertEqual(ended, code, said)
                self.assertEqual("it runs" in said, code == 0, said)
        self.assertEqual(self.start(system, good, good, killed=1)[0], 1)

    @unittest.skipUnless(sys.platform == "linux", "needs a newer bash than macOS has")
    def test_linux(self):
        self.check("linux")

    @unittest.skipIf(sys.platform == "win32", "needs bash")
    def test_macos(self):
        self.check("macos")

    @unittest.skipUnless(shutil.which("pwsh"), "needs PowerShell")
    def test_windows(self):
        self.check("windows")


@unittest.skipUnless(os.name == "posix", "CI does it with the real example there")
class KillOpening(unittest.TestCase):
    """With an app that starts a server, and one that stops it at its next start."""

    APP = """#!{python}
import os, pathlib, signal, subprocess, sys, time
left = pathlib.Path({left!r})
if {replaces} and left.exists():
    try: os.kill(int(left.read_text()), signal.SIGKILL)
    except ProcessLookupError: pass
time.sleep(0.3)
server = subprocess.Popen({server!r}, stdin=subprocess.PIPE)
left.write_text(str(server.pid))
server.wait()
"""
    SERVER = """import http.server, os, socketserver, sys, threading, time
def end():
    sys.stdin.buffer.read()
    if {hears}: os._exit(0)
time.sleep(0.3)
threading.Thread(target=end, daemon=True).start()
class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("Content-Type", "text/html"); self.end_headers(); self.wfile.write(b"hello")
    def log_message(self, *_): pass
socketserver.TCPServer(("127.0.0.1", 0), Page).serve_forever()
"""

    # Something that starts just when the app is killed at the last moment.
    LATE = """
kill, kills = k.App.kill, []
def late(app):
    kills.append(1)
    if len(kills) == 11: subprocess.Popen([sys.executable, sys.argv[2] + "/server.py"], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    kill(app)
k.App.kill = late
"""

    def kill(self, promise, hears=False, replaces=False, becomes=False, late=False):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp).resolve()
            (tmp / "resources").mkdir()
            server, app, left = tmp / "resources/server.py", tmp / "app", tmp / "left"
            server.write_text(self.SERVER.format(hears=hears))
            command = [sys.executable, str(server)]
            if becomes:
                # It starts in the app's folder, and then is a program outside it.
                server = server.rename(tmp / "server.py")
                command = [str(tmp / "resources/start")]
                Path(command[0]).write_text(f"#!/bin/sh\nsleep 0.3\nexec '{sys.executable}' '{server}'\n")
                Path(command[0]).chmod(0o755)
            app.write_text(self.APP.format(python=sys.executable, server=command, left=str(left), replaces=replaces))
            app.chmod(0o755)
            asked = []

            class Stranger(BaseHTTPRequestHandler):
                def do_GET(self):
                    asked.append(self.path)
                    self.send_response(200)
                    self.send_header("Content-Type", "text/html")
                    self.end_headers()
                    self.wfile.write(b"Another program's page")

            # It begins to listen while the check runs.
            stranger = ThreadingHTTPServer(("127.0.0.1", 0), Stranger, bind_and_activate=False)
            threading.Timer(1, lambda: (stranger.server_bind(), stranger.server_activate(), stranger.serve_forever())).start()
            code = f"import subprocess, sys, kill_opening as k; k.LEFT = 2\n{self.LATE * late}\nk.main(*sys.argv[1:])"
            done = subprocess.run([sys.executable, "-c", code, app, tmp / "resources", promise], cwd=SCRIPTS,
                                  capture_output=True, text=True, check=False)
            subprocess.run(["pkill", "-9", "-f", str(server)], check=False)
            time.sleep(1)
            stranger.shutdown()
            stranger.server_close()
            self.assertEqual(asked, [])
            return done.returncode, done.stdout + done.stderr

    def test_a_promise_that_is_kept(self):
        for promise, app in (("with-app", {"hears": True}), ("next-start", {"replaces": True})):
            code, said = self.kill(promise, **app)
            self.assertEqual(code, 0, said)
            self.assertEqual(said.count("nothing is left"), 5, said)

    def test_a_promise_that_is_not(self):
        for promise, app in (("with-app", {"replaces": True}), ("next-start", {}), ("with-app", {"becomes": True}),
                             ("next-start", {"becomes": True}), ("next-start", {"replaces": True, "late": True})):
            code, said = self.kill(promise, **app)
            self.assertNotEqual(code, 0, said)
            self.assertIn("leaves this running", said)
            self.assertIn("server.py", said)


class Processes(unittest.TestCase):
    """CI runs these on each system too."""

    def test_a_program_is_known_by_its_path_whatever_it_calls_itself(self):
        name = "puma 8.1.4 (tcp://127.0.0.1:0) [app]"
        with subprocess.Popen([name, "-c", "import time; time.sleep(60)"], executable=sys.executable) as run:
            time.sleep(1)
            found = {key: path for key, (path, _) in kill_opening.processes().items() if key[0] == run.pid}
            again = {key for key in kill_opening.processes() if key[0] == run.pid}
            run.kill()
        self.assertEqual(len(found), 1)
        self.assertEqual(again, set(found))
        self.assertIn(os.path.realpath(sys.base_prefix).lower(), *(path.lower() for path in found.values()))
        self.assertNotIn(run.pid, [pid for pid, _ in kill_opening.processes()])

    def test_a_port_belongs_to_the_process_that_listens(self):
        with ThreadingHTTPServer(("127.0.0.1", 0), BaseHTTPRequestHandler) as mine:
            self.assertIn(mine.server_port, kill_opening.ports([os.getpid()]))
            with subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"]) as other:
                self.assertNotIn(mine.server_port, kill_opening.ports([other.pid]))
                other.kill()

    def test_a_folder_whose_name_begins_the_same_is_another_one(self):
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()):
            folder = os.path.realpath(tmp)
            app = kill_opening.App(os.path.join(folder, "app"), tmp)
        self.assertTrue(app.has(os.path.join(folder, "bin", "server")))
        self.assertFalse(app.has(os.path.join(folder + "2", "bin", "server")))

    def test_only_what_an_earlier_start_left_is_ended_first(self):
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()):
            app = os.path.join(os.path.realpath(tmp), "App")
            program, server = os.path.join(app, "app"), os.path.join(app, "bin", "server")
            runs = {(1, 1): (server, ""), (2, 1): (program, ""), (3, 1): (os.path.join(app, "bin2", "server"), ""),
                    (4, 1): (program + "2", ""), (5, 1): ("/bin/sh", f"sh {server}")}
            with mock.patch.object(kill_opening, "processes", lambda: dict(runs)), \
                    mock.patch.object(os, "kill", lambda pid, _: runs.pop((pid, 1))):
                kill_opening.App(program, os.path.join(app, "bin"))
        self.assertEqual([pid for pid, _ in runs], [3, 4, 5])

    def test_one_look_without_a_server_is_not_enough(self):
        app = kill_opening.App.__new__(kill_opening.App)
        looks = iter([{}, {(1, 1): ("server", "")}])
        app.own = lambda: next(looks)
        with mock.patch.object(kill_opening, "LEFT", -1), mock.patch.object(time, "sleep"):
            self.assertEqual(app.gone(), {(1, 1): ("server", "")})


class Entitlements(unittest.TestCase):
    JIT = "com.apple.security.cs.allow-jit"

    def read(self, asked):
        with tempfile.NamedTemporaryFile() as f:
            f.write(plistlib.dumps(asked))
            f.flush()
            return entitlements.read(Path(f.name).parent, Path(f.name).name)

    def test_the_file_is_one_of_the_app_s_own(self):
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "app"
            (app / "desktop").mkdir(parents=True)
            for file in (Path(tmp) / "outside.plist", app / "desktop/mac.plist"):
                file.write_bytes(plistlib.dumps({self.JIT: True}))
            (app / "link.plist").symlink_to("../outside.plist")
            self.assertTrue(entitlements.read(app, "desktop/mac.plist"))
            self.assertTrue(entitlements.read(app, "desktop/../desktop/mac.plist"))
            for path in ("../outside.plist", "link.plist", str(Path(tmp) / "outside.plist")):
                with self.assertRaises(SystemExit, msg=path):
                    entitlements.read(app, path)

    def test_only_what_the_kit_knows_is_signed_with(self):
        self.assertEqual(plistlib.loads(base64.b64decode(self.read({self.JIT: True}))), {self.JIT: True})
        for asked in [{}, [], {"com.apple.security.get-task-allow": True}, {self.JIT: False},
                      {self.JIT: True, "com.apple.security.cs.allow-dyld-environment-variables": True}]:
            with self.assertRaises(SystemExit, msg=asked):
                self.read(asked)

    def check(self, want, programs, library):
        """An app with one program and one library that have these."""
        with tempfile.TemporaryDirectory() as app:
            for name in ("program", "library"):
                (Path(app) / name).write_text("")

            def output(tool, *args):
                program = args[-1].endswith("program")
                if tool == "file":
                    return b"Mach-O 64-bit " + (b"executable" if program else b"dynamically linked shared library")
                have = programs if program else library
                return plistlib.dumps(have) if have else b""

            env = {"ENTITLEMENTS": self.read(want) if want else ""}
            with mock.patch.object(entitlements, "output", output), mock.patch.dict(os.environ, env):
                entitlements.check(app)

    def test_every_program_has_them_and_no_library(self):
        jit = {self.JIT: True}
        self.check(jit, jit, {})
        self.check({}, {}, {})
        for case in [(jit, {}, {}), ({}, jit, {}), (jit, jit, jit)]:
            with self.assertRaises(SystemExit, msg=case):
                self.check(*case)


class Compare(unittest.TestCase):
    """The workflow's Compare step, with the environment it really gets."""

    # Stand-ins for the tools of each system: an installer with one file in it.
    TOOLS = {
        "gh": """while [ $# -gt 0 ]; do case "$1" in --dir) d="$2";; --pattern) p="$2";; esac; shift; done
printf '#!/bin/sh\\nmkdir -p squashfs-root/usr && echo old > squashfs-root/usr/old\\n' > "$d/$p" """,
        "dpkg-deb": 'if [ "$1" = -x ]; then mkdir -p "$3/usr" && echo old > "$3/usr/old"; else echo "Package: app"; fi',
        "hdiutil": """[ "$1" = attach ] || exit 0
while [ $# -gt 1 ]; do [ "$1" != -mountpoint ] || m="$2"; shift; done
mkdir -p "$m/App.app/Contents" && echo old > "$m/App.app/Contents/old" && ln -s /Applications "$m/Applications" """,
        "plutil": "echo plist",
        "file": "echo Mach-O 64-bit executable",
        "codesign": "echo '<key>com.apple.security.cs.allow-jit</key>' >&2",
        "cygpath": 'echo "$2"',
        "pwsh": 'mkdir -p "$TARGET" && echo old > "$TARGET/old" && echo signature',
    }

    def step(self):
        workflow = (SCRIPTS.parent / ".github/workflows/release-desktop.yml").read_text()
        step = workflow.split("      - name: Compare with ")[1].split("\n      - ")[0]
        names = re.findall(r"^          (\w+): ", step.split("        env:\n")[1], re.M)
        return names, re.search(r"^        run: (.*)$", step, re.M).group(1)

    def tools(self, folder, system):
        folder.mkdir()
        for name, script in {**self.TOOLS, "uname": f"echo {system}"}.items():
            (folder / name).write_text(f"#!/bin/bash\n{script}\n")
            (folder / name).chmod(0o755)
        return {"PATH": f"{folder}:{os.environ['PATH']}"}

    def compare(self, platform, kinds):
        names, run = self.step()
        given = {"GH_TOKEN": "x", "COMPARE_WITH": "v1.2.3", "PREFIX": "App", "PLATFORM": platform}
        self.assertLessEqual(set(names), set(given), "the test does not know what the step gets")
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "scripts").symlink_to(SCRIPTS)
            system = {"macos": "Darwin", "windows": "MINGW64_NT", "linux": "Linux"}[platform]
            tools = self.tools(tmp / "tools", system)
            (tmp / "described").mkdir()
            for kind in kinds:
                (tmp / f"described/{kind}.txt").write_text("new\n")
            env = {name: given[name] for name in names} | tools | {
                "GITHUB_REPOSITORY": "o/r",
                "GITHUB_STEP_SUMMARY": str(tmp / "summary"),
            }
            done = subprocess.run(run, shell=True, cwd=tmp, env=env, capture_output=True, text=True, check=False)
            self.assertEqual(done.returncode, 0, done.stderr)
            return (tmp / "summary").read_text()

    @unittest.skipUnless(shutil.which("bash") and os.name == "posix", "needs a Unix shell")
    def test_it_describes_an_older_release_on_every_system(self):
        for platform, kinds in {"linux": ["deb", "appimage"], "macos": ["dmg"], "windows": ["windows"]}.items():
            with self.subTest(platform):
                summary = self.compare(platform, kinds)
                for kind in kinds:
                    self.assertIn(f"### {kind}.txt: v1.2.3 (-) and this build (+)", summary)
                self.assertIn("+new", summary)
                self.assertRegex(summary, r"(?m)^-.*old$")
                # What an older release was allowed is shown, not refused.
                self.assertEqual("allow-jit" in summary, platform == "macos")


    @unittest.skipUnless(shutil.which("bash") and os.name == "posix", "needs a Unix shell")
    def test_a_check_that_stops_half_way_fails(self):
        """The bash of macOS says 0 then; CI runs this with it."""
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            env = self.tools(tmp / "tools", "Darwin") | {"SIGNED": "false"}  # And no VERSION.
            (tmp / "dist").mkdir()
            (tmp / "dist/App.dmg").write_text("")
            done = subprocess.run(
                ["bash", SCRIPTS / "check-installers.sh", tmp / "dist", tmp / "out"],
                env=env, capture_output=True, text=True, check=False,
            )
            self.assertIn("VERSION: unbound variable", done.stderr)
            self.assertNotEqual(done.returncode, 0)


class Ask(unittest.TestCase):
    """CI runs these on each system, with real programs and the real limit."""

    def ask(self, *command, **env):
        start = time.monotonic()
        done = subprocess.run([sys.executable, SCRIPTS / "ask.py", *command], env=os.environ | {"ASK_SECONDS": "3"} | env,
                              capture_output=True, text=True, check=False)
        self.assertLess(time.monotonic() - start, 15, "it waited")
        self.complained = done.stderr
        return done.returncode, done.stdout.strip()

    def python(self, script, **env):
        return self.ask(sys.executable, "-c", script, **env)

    def test_what_it_says_is_handed_on(self):
        self.assertEqual(self.python("print('1.2.3')"), (0, "1.2.3"))
        self.assertEqual(self.python("import sys; print('1.2.3'); sys.exit(3)"), (1, ""))
        self.assertEqual(self.python("import sys; print('no library', file=sys.stderr); sys.exit(3)"), (1, ""))
        self.assertIn("no library", self.complained)

    @unittest.skipUnless(shutil.which("bash"), "needs bash")
    def test_a_script_of_the_app_s(self):
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / "server version.sh"
            script.write_text('echo "$1: $(uname -s)"\n', newline="\n")
            code, said = self.ask("bash", script.as_posix(), "a b")
            self.assertEqual(code, 0)
            # On Windows the bash that runs the workflow, not that of a Linux in it.
            self.assertRegex(said, "^a b: (Linux|Darwin|MINGW|MSYS)")
            self.assertEqual("Linux" in said, sys.platform == "linux")

    def test_it_does_not_get_what_the_run_knows(self):
        self.assertEqual(self.python("import os; print(os.environ.get('VERSION'), os.environ.get('GITHUB_REF_NAME'))",
                                     VERSION="1.2.3", GITHUB_REF_NAME="v1.2.3"), (0, "None None"))

    def test_it_is_not_waited_for_for_ever(self):
        self.assertEqual(self.python("import time; print(1, flush=True); time.sleep(60)"), (1, ""))
        ignores = "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); print(1, flush=True); time.sleep(60)"
        self.assertEqual(self.python(ignores), (1, ""))
        # One that it started and that still has the output open.
        child = "import subprocess, sys; subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)']); print(1)"
        self.assertEqual(self.python(child), (0, "1"))
        self.assertEqual(self.python(child + "; sys.stdout.flush(); import time; time.sleep(60)"), (1, ""))


@unittest.skipUnless(shutil.which("bash") and os.name == "posix", "needs a Unix shell")
class VersionInside(unittest.TestCase):
    """check-installers.sh with stand-ins for installers. Every version in one can
    be set, and is 1.2.3 otherwise; the server's is the tag."""

    PROGRAM = """printf '#!/bin/sh\\n[ "$1" = --version ] && echo "%%s"\\n' "${PROGRAM-1.2.3}" > "%s"; chmod +x "%s" """
    TOOLS = Compare.TOOLS | {
        # The checks of links and of entitlements have tests of their own.
        "python3": f'case "$1" in *list_files.py) exec {sys.executable} "$@" ;; *ask.py) exec {sys.executable} "$@" ;; *same_build.py) exit "${{OTHER_BUILD-0}}" ;; esac',
        "dpkg-deb": 'if [ "$1" = -x ]; then mkdir -p "$3/usr/bin"; ' + PROGRAM % (("$3/usr/bin/app",) * 2)
        + '; elif [ $# -eq 3 ]; then echo "${DEB-1.2.3}"; else echo "Package: app"; fi',
        "sudo": "exit 0",
        "hdiutil": """[ "$1" = attach ] || exit 0
while [ $# -gt 1 ]; do [ "$1" != -mountpoint ] || m="$2"; shift; done
mkdir -p "$m/App.app/Contents/MacOS"; ln -s /Applications "$m/Applications"
""" + PROGRAM % (("$m/App.app/Contents/MacOS/app",) * 2),
        "plutil": """case "$2" in
CFBundleShortVersionString) echo "${SHORT-1.2.3}" ;; CFBundleVersion) echo "${BUILD-1.2.3}" ;;
LSMinimumSystemVersion) echo "${MINIMUM-15.0}" ;; *) echo app ;; esac""",
        "sandbox-exec": "exit 0",
        "pwsh": 'mkdir -p "$TARGET"; touch "$TARGET/uninstall.exe"; ' + PROGRAM % (("$TARGET/app.exe",) * 2)
        + """; printf 'version installer: %s\\r\\nversion program: %s\\r\\n' "${INSTALLER-1.2.3}" "${INSTALLED-1.2.3}" """,
    }

    def check(self, system, own_shell=False, server='echo "v1.2.3"', **versions):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            env = Compare.tools(self, tmp / "tools", system) | versions
            (tmp / "dist").mkdir()
            files = {"Linux": ["App.deb", "App.AppImage"], "Darwin": ["App.dmg"], "MINGW64_NT": ["App-setup.exe"]}
            for name in files[system]:
                (tmp / "dist" / name).write_text(
                    "#!/bin/sh\nmkdir -p squashfs-root/usr/bin\n" + self.PROGRAM % (("squashfs-root/AppRun",) * 2))
            (tmp / "boot.sh").write_text("exit 0\n")
            (tmp / "server.sh").write_text(server + "\n")
            env |= {
                "VERSION": "1.2.3", "SERVER_IS": "v1.2.3", "OWN_SHELL": str(own_shell).lower(),
                "SIGNED": "false", "PRODUCT": "App", "ENTITLEMENTS": "",
                "BOOT_CHECK": str(tmp / "boot.sh"), "SERVER_VERSION": str(tmp / "server.sh"),
                "OLDEST": "15.0", "GITHUB_STEP_SUMMARY": str(tmp / "summary"),
            }
            done = subprocess.run(["bash", SCRIPTS / "check-installers.sh", tmp / "dist", tmp / "out"],
                                  env=env, capture_output=True, text=True, check=False)
            summary = tmp / "summary"
            self.said = done.stdout
            return done.returncode, done.stderr, summary.read_text() if summary.exists() else ""

    def test_what_is_inside_is_listed(self):
        for system, count in (("Linux", 5), ("Darwin", 4), ("MINGW64_NT", 4)):
            with self.subTest(system):
                code, error, summary = self.check(system)
                self.assertEqual(code, 0, error)
                self.assertEqual(len(re.findall(r"(?m)^- .*: \*\*v?1\.2\.3\*\*$", summary)), count, summary)

    def test_another_version_inside_is_refused(self):
        for system, what in (
            ("Linux", "DEB"), ("Linux", "PROGRAM"),
            ("Darwin", "SHORT"), ("Darwin", "BUILD"), ("Darwin", "PROGRAM"),
            ("MINGW64_NT", "INSTALLER"), ("MINGW64_NT", "INSTALLED"), ("MINGW64_NT", "PROGRAM"),
        ):
            for version in ("1.2.2", ""):
                with self.subTest(system, what=what, version=version):
                    code, error, _ = self.check(system, **{what: version})
                    self.assertNotEqual(code, 0)
                    self.assertIn(f"is version '{version}', not 1.2.3", error)
        self.assertNotEqual(self.check("Linux", OTHER_BUILD="1")[0], 0)

    def test_the_app_says_which_macos_it_needs(self):
        for minimum in ("10.13", "26.0", ""):
            code, error, _ = self.check("Darwin", MINIMUM=minimum)
            self.assertNotEqual(code, 0)
            self.assertIn(f"says it needs macOS '{minimum}', not 15.0", error)

    def test_an_app_with_its_own_shell_is_not_started(self):
        for system in ("Linux", "Darwin", "MINGW64_NT"):
            self.assertEqual(self.check(system, own_shell=True, PROGRAM="a window")[0], 0)
            self.assertIn("not asked, because the app has a shell of its own", self.said)

    def test_the_server_says_it_itself(self):
        self.assertEqual(self.check("Linux", server="echo 1.2.3")[0], 0)
        for server in (
            "echo v1.2.2", "true", "echo v1.2.3; echo more", "echo v1.2.3 >&2", "echo v1.2.3; exit 1",
            # What it is given by the run is not what it is.
            'echo "$VERSION"', 'echo "$SERVER_IS"', 'echo "$GITHUB_REF_NAME"',
        ):
            with self.subTest(server):
                self.assertNotEqual(self.check("Linux", server=server, GITHUB_REF_NAME="v1.2.3")[0], 0)

    @unittest.skipUnless(shutil.which("objcopy") and sys.platform == "linux", "needs programs of Linux")
    def test_the_programs_of_one_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            first, second = Path(tmp) / "first", Path(tmp) / "second"
            ls = Path(shutil.which("ls")).resolve()
            for made_from, code in ((ls, 0), (Path(sys.executable).resolve(), 1)):
                shutil.copy(ls, first)
                (Path(tmp) / "note").write_text("packed")
                subprocess.run(["objcopy", "--add-section", f".note.packed={tmp}/note", made_from, second], check=True)
                done = subprocess.run([sys.executable, SCRIPTS / "same_build.py", first, second],
                                      capture_output=True, text=True, check=False)
                self.assertEqual(done.returncode, code, done.stderr)


class ResolveRelease(unittest.TestCase):
    def resolve(self, **env):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            # A stand-in for gh: it knows one tag.
            (tmp / "gh").write_text(
                "#!/bin/sh\ncase \"$2\" in */commits/refs/tags/v1.2.3) echo " + SHA + ";; *) exit 1;; esac\n"
            )
            (tmp / "gh").chmod(0o755)
            base = {
                "PATH": f"{tmp}:{os.environ['PATH']}",
                "GITHUB_OUTPUT": str(tmp / "out"),
                "GITHUB_REPOSITORY": "o/r",
                "GITHUB_EVENT_NAME": "workflow_dispatch",
                "GITHUB_REF": "refs/heads/main",
                "GITHUB_REF_TYPE": "branch",
                "GITHUB_REF_NAME": "main",
                "GITHUB_SHA": "b" * 40,
                "DEFAULT_BRANCH": "main",
                "INPUT_TAG": "",
                "HAS_APPLE": "true",
                "HAS_AZURE": "true",
            }
            run = subprocess.run(
                ["bash", SCRIPTS / "resolve-release.sh"],
                env=base | env, capture_output=True, text=True, check=False,
            )
            if run.returncode:
                return None
            return dict(l.split("=", 1) for l in (tmp / "out").read_text().splitlines())

    def test_a_tag_that_was_moved_or_is_gone_is_not_signed(self):
        with tempfile.TemporaryDirectory() as tmp:
            gh = Path(tmp) / "gh"
            for tag, answer, code, says in (
                ("v1.2.3", f"echo {SHA}", 0, "still names"),
                ("v1.2.3", f"echo {'b' * 40}", 1, "was moved while this ran"),
                ("v1.2.3", "exit 1", 1, "no tag v1.2.3 any more"),
                ("", "exit 1", 0, "a dry run"),
            ):
                gh.write_text(f'#!/bin/sh\n[ "$2" = repos/o/r/commits/refs/tags/{tag} ] || exit 2\n{answer}\n')
                gh.chmod(0o755)
                run = subprocess.run(["bash", SCRIPTS / "check-tag.sh"], capture_output=True, text=True, check=False,
                                     env={"PATH": f"{tmp}:{os.environ['PATH']}", "GITHUB_REPOSITORY": "o/r",
                                          "TAG": tag, "SHA": SHA})
                self.assertEqual(run.returncode, code, run.stderr)
                self.assertIn(says, run.stdout + run.stderr)

    def test_a_named_tag_is_what_gets_built_not_the_branch(self):
        out = self.resolve(INPUT_TAG="v1.2.3")
        self.assertEqual(out, {"sha": SHA, "tag": "v1.2.3", "label": "v1.2.3", "signed": "true"})

    def test_a_pushed_tag_is_built(self):
        out = self.resolve(
            GITHUB_EVENT_NAME="push", GITHUB_REF="refs/tags/v1.2.3",
            GITHUB_REF_TYPE="tag", GITHUB_REF_NAME="v1.2.3",
        )
        self.assertEqual((out["sha"], out["tag"]), (SHA, "v1.2.3"))

    def test_no_tag_is_a_dry_run_from_any_branch(self):
        out = self.resolve(GITHUB_REF="refs/heads/topic", HAS_APPLE="false")
        self.assertEqual(
            out, {"sha": "b" * 40, "tag": "", "label": "dev-bbbbbbb", "signed": "false"}
        )

    def test_refusals(self):
        for env in (
            {"INPUT_TAG": "v9.9.9"},  # No such tag.
            {"INPUT_TAG": "v1.2.3", "GITHUB_REF": "refs/heads/topic"},
            {"INPUT_TAG": "v1.2.3", "HAS_AZURE": "false"},
            {"INPUT_TAG": "v1.2.3", "HAS_APPLE": "false"},
            {"INPUT_TAG": "main"},
            {"INPUT_TAG": "v1.2.3;id"},
            {"INPUT_TAG": "v1.2.3\nsha=evil"},
            {"INPUT_TAG": "../tags/v1.2.3"},
            {"INPUT_TAG": " "},
            {"GITHUB_EVENT_NAME": "push"},  # A branch.
        ):
            with self.subTest(env):
                self.assertIsNone(self.resolve(**env))


class CheckVersion(unittest.TestCase):
    def check(self, tag="", conf="1.2.3", cargo="1.2.3", lock="1.2.3", product="App", crate="goc-desktop",
              own="false", says="label", ends="with-app", line="\n"):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "tauri.conf.json").write_text(json.dumps({"productName": "App", "version": conf}))
            (tmp / "Cargo.toml").write_text(f'[package]\nname = "app-desktop"\nversion = "{cargo}"\n')
            (tmp / "Cargo.lock").write_text(
                f'[[package]]\nname = "app-desktop"\nversion = "{lock}"\n'
                '[[package]]\nname = "tauri"\nversion = "2.0.0"\nsource = "registry"\n'
                f'[[package]]\nname = "{crate}"\nversion = "0.1.0"\n', newline=line,
            )
            run = subprocess.run(
                [sys.executable, SCRIPTS / "check_version.py", tmp, product, tag or "dev-1", tag],
                env=os.environ | {"OWN_SHELL": own, "SERVER_VERSION": says, "SERVER_ENDS": ends, "SHA": "1a2b3c4d" * 5},
                capture_output=True, text=True, check=False,
            )
            return run.stdout.strip() if run.returncode == 0 else None

    def test_the_version_is_one_and_the_tag_s(self):
        self.assertEqual(self.check(), "version=1.2.3\nserver=dev-1")
        self.assertEqual(self.check(tag="v1.2.3"), "version=1.2.3\nserver=v1.2.3")
        # Its server says the same in a dry run as with a tag.
        for tag in ("", "v1.2.3"):
            self.assertEqual(self.check(tag=tag, says="app"), "version=1.2.3\nserver=1.2.3")
            self.assertEqual(self.check(tag=tag, says="app-commit"), "version=1.2.3\nserver=1.2.3 1a2b3c4")
        for wrong in (
            {"tag": "v1.2.4"}, {"conf": "1.2.4"}, {"cargo": "1.2.4"}, {"lock": "1.2.4"},
            {"product": "Other"}, {"conf": "1.2", "cargo": "1.2", "lock": "1.2"},
        ):
            with self.subTest(wrong):
                self.assertIsNone(self.check(**wrong))

    def test_an_app_says_whose_shell_it_has(self):
        for line in ("\n", "\r\n"):
            self.assertIsNotNone(self.check(line=line))
            self.assertIsNotNone(self.check(line=line, crate="other", own="true"))
            for wrong in ({"own": "true"}, {"crate": "other"}, {"own": ""}, {"own": "True"}, {"says": "tag"}, {"ends": "never"}):
                with self.subTest(wrong, line=line):
                    self.assertIsNone(self.check(line=line, **wrong))


class Plan(unittest.TestCase):
    wanted = {"a.dmg": "11", "b.exe": "22"}

    @staticmethod
    def asset(name, digest, state="uploaded", id=7):
        return {"id": id, "name": name, "digest": f"sha256:{digest}", "state": state}

    def test_a_published_file_is_never_replaced_and_nothing_else_is_uploaded(self):
        with self.assertRaisesRegex(publish.Refused, "b.exe"):
            publish.plan([self.asset("b.exe", "99")], self.wanted, True)
        # GitHub gives no digest for old files: they count as different.
        with self.assertRaises(publish.Refused):
            publish.plan([{"id": 1, "name": "a.dmg", "state": "uploaded"}], self.wanted, True)

    def test_a_run_again_skips_what_is_there(self):
        have = [self.asset("a.dmg", "11"), self.asset("other.tar.gz", "33")]
        self.assertEqual(publish.plan(have, self.wanted, True), (["b.exe"], []))
        have.append(self.asset("b.exe", "22"))
        self.assertEqual(publish.plan(have, self.wanted, True), ([], []))

    def test_a_draft_s_file_and_a_broken_upload_are_replaced(self):
        have = [self.asset("b.exe", "99")]
        self.assertEqual(publish.plan(have, self.wanted, False), (["a.dmg", "b.exe"], [7]))
        have = [self.asset("b.exe", "99", state="starter")]
        self.assertEqual(publish.plan(have, self.wanted, True), (["a.dmg", "b.exe"], [7]))


class Rehearse(unittest.TestCase):
    def main(self, releases, found=SHA, wait="false", runs=()):
        self.asked = []

        def gh(*args):
            if "/actions/workflows/release.yml/runs" in args[-1]:
                self.asked.append(args[-1])
                return json.dumps({"workflow_runs": list(runs)})
            if "releases?per_page" in args[-1]:
                return json.dumps([releases] if "--slurp" in args else releases)
            if "/git/ref/tags/" in args[-1]:
                return json.dumps({"object": {"type": "tag", "sha": "c" * 40}})
            if "/git/tags/" in args[-1]:
                return json.dumps({"object": {"type": "commit", "sha": SHA}})
            if "/commits/refs/tags/" in args[-1]:
                return json.dumps({"sha": SHA})
            raise AssertionError(args)

        env = {"GITHUB_REPOSITORY": "o/r", "WAIT": wait, "RELEASE_WORKFLOW": "release.yml"}
        said = io.StringIO()
        with mock.patch.object(publish, "gh", gh), mock.patch.object(rehearse, "resolve", lambda *_: found), \
                mock.patch.dict(os.environ, env), contextlib.redirect_stdout(said):
            rehearse.main()
        return said.getvalue()

    def test_an_app_without_a_release_is_told(self):
        draft = {"tag_name": "v2.0.0", "draft": True, "assets": []}
        other = {"tag_name": "nightly", "draft": False, "assets": []}
        for releases in ([], [draft]):
            self.assertIn("::notice::Skipped: o/r has no release yet,", self.main(releases))
        self.assertIn("has no release with a tag like v1.2.3 among its newest 100,", self.main([draft, other]))

    def test_only_what_is_known_to_read_is_done(self):
        path = "repos/o/r/releases?per_page=100"
        for args in [("api", path), ("api", "--paginate", "--slurp", path)]:
            self.assertTrue(rehearse.only_reads(args), args)
        for args in [("api", "--method", "DELETE", path), ("api", "-X", "POST", path), ("api", "-XPOST", path),
                     ("api", path, "-f", "a=b"), ("api", "-Fa=b", path), ("api", path, "--input", "x"),
                     ("api", "graphql"), ("api",), ("release", "upload", "v1.2.3")]:
            self.assertFalse(rehearse.only_reads(args), args)

    def test_the_newest_one_is_only_read(self):
        releases = [{"tag_name": t, "draft": False, "assets": []} for t in ("v1.10.0", "v1.9.0")]
        self.assertIn(f"Rehearsed with v1.10.0 at {SHA}. Nothing", self.main(releases))
        with self.assertRaisesRegex(publish.Refused, "resolve-release.sh found bbb"):
            self.main(releases, "b" * 40)

    def test_it_waits_once_if_the_app_s_own_workflow_makes_the_release(self):
        releases = [{"tag_name": "v1.10.0", "draft": False, "assets": []}]
        waiting = "Waiting for release.yml to publish v1.10.0"
        self.assertNotIn(waiting, self.main(releases))
        self.assertEqual(self.asked, [])
        # That run can have failed after the release was out.
        for runs in ([], [{"status": "completed", "conclusion": "failure"}]):
            self.assertIn(f"Publishing waited once: {waiting}", self.main(releases, wait="true", runs=runs))
            self.assertEqual(len(self.asked), 1)

    def test_a_loop_that_does_not_go_round_is_noticed(self):
        releases = [{"tag_name": "v1.10.0", "draft": False, "assets": []}]
        with mock.patch.object(publish, "wait_for_published", lambda *_: releases[0]), \
                self.assertRaisesRegex(publish.Refused, "waited 0 times"):
            self.main(releases, wait="true")


class Publish(unittest.TestCase):
    """main() against a stand-in for GitHub."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.names = publish.expected_names("App", "v1.2.3")
        for name in self.names:
            (self.folder / name).write_text(name)
        self.calls, self.releases, self.tag_sha, self.runs, self.breaks = [], [], SHA, [], None
        self.meanwhile = lambda: None  # What a person does while the files go up.
        self.env = {
            "GITHUB_REPOSITORY": "o/r", "TAG": "v1.2.3", "SHA": SHA, "PRODUCT": "App",
            "PREFIX": "App", "WAIT": "false", "RELEASE_WORKFLOW": "release.yml",
        }

    def gh(self, *args):
        self.calls.append(args)
        line = " ".join(args)
        if "/commits/refs/tags/" in line:
            return json.dumps({"sha": self.tag_sha})
        if "/actions/workflows/" in line:
            return json.dumps({"workflow_runs": self.runs})
        if "releases?per_page" in line:
            return json.dumps([self.releases])
        if args[0] == "release":
            if self.breaks and args[1] == self.breaks:
                self.breaks = None
                raise subprocess.CalledProcessError(1, ["gh", *args], stderr="connection reset")
            self.release(args)
            if args[1] == "upload":
                self.meanwhile()
        return ""

    def release(self, args):
        """What GitHub does with it. Notes are those given, then its own."""
        if args[1] == "create":
            notes = args[args.index("--notes") + 1] + "\r\n\r\n## What's Changed\r\n* All of it"
            self.releases.append({"tag_name": "v1.2.3", "draft": True, "assets": [], "body": notes,
                                  "author": {"login": "github-actions[bot]"}})
        elif args[1] == "upload":
            for file in args:
                if file.startswith(str(self.folder)):
                    digest = hashlib.sha256(Path(file).read_bytes()).hexdigest()
                    self.releases[0]["assets"].append({
                        "id": 1, "name": Path(file).name, "state": "uploaded", "digest": f"sha256:{digest}"})
        elif args[1] == "edit":
            self.releases[0] |= {"draft": "--draft=false" not in args, "body": args[args.index("--notes") + 1]}

    def publish(self, sleep=None):
        """Returns what it said."""
        said = io.StringIO()
        (self.folder / "App-v1.2.3-desktop-checksums.txt").unlink(missing_ok=True)
        with contextlib.redirect_stdout(said), mock.patch.object(publish, "gh", self.gh), mock.patch.dict(os.environ, self.env), \
                mock.patch.object(publish.time, "sleep", sleep or mock.Mock()):
            publish.main(self.folder)
        return said.getvalue()

    def did(self, *start):
        return [c for c in self.calls if c[: len(start)] == start]

    def test_a_new_release_is_a_draft_until_all_files_are_there(self):
        self.publish()
        steps = [c[1] for c in self.did("release")]
        self.assertEqual(steps, ["create", "upload", "edit"])
        self.assertIn("--draft", self.did("release", "create")[0])
        uploaded = self.did("release", "upload")[0]
        self.assertEqual(sum(a.startswith(str(self.folder)) for a in uploaded), 5)
        self.assertNotIn("--clobber", uploaded)
        self.assertEqual(self.releases[0]["body"], "## What's Changed\n* All of it")

    def test_a_run_that_broke_off_is_finished_by_the_next(self):
        # While uploading, with some files there or none, and while publishing.
        for breaks, there in (("upload", 0), ("upload", 2), ("edit", 5)):
            with self.subTest(breaks=breaks, there=there):
                self.releases, self.breaks = [], breaks
                with self.assertRaises(subprocess.CalledProcessError):
                    self.publish()
                self.assertTrue(self.releases[0]["draft"])
                if breaks == "upload" and there:
                    self.release(("release", "upload", *(str(self.folder / n) for n in self.names[:there])))
                self.calls = []
                said = self.publish()
                self.assertFalse(self.releases[0]["draft"])
                self.assertEqual(self.releases[0]["body"], "## What's Changed\n* All of it")
                self.assertEqual(len(self.releases[0]["assets"]), 5)
                self.assertIn(f"Uploaded {5 - there} files to v1.2.3; {there} were already there.", said)
                self.assertNotIn("::warning::", said)
                self.assertEqual(self.did("release", "create"), [])

    def test_what_a_person_does_meanwhile_counts(self):
        def writes():
            self.releases[0]["body"] = f"Read this first.\r\n{publish.mark(SHA)}\r\nMore."

        def holds_back():
            self.releases[0]["body"] = "Not yet."

        def publishes():
            self.releases[0] |= {"draft": False, "body": "Out."}

        warning = "::warning::v1.2.3 is still a draft"
        for person, theirs, draft, body in (
            (writes, False, False, "Read this first.\nMore."),
            (holds_back, False, True, "Not yet."),
            (publishes, False, False, "Out."),
            (publishes, True, False, "Out."),
        ):
            with self.subTest(person.__name__, theirs=theirs):
                self.meanwhile, self.releases = person, []
                if theirs:
                    self.releases = [{"tag_name": "v1.2.3", "draft": True, "assets": [], "body": "Notes",
                                      "author": {"login": "somebody"}}]
                self.assertEqual(warning in self.publish(), draft)
                self.assertEqual((self.releases[0]["draft"], self.releases[0]["body"]), (draft, body))
        self.meanwhile, self.releases = lambda: self.releases.clear(), []
        with self.assertRaisesRegex(publish.Refused, "deleted while this ran"):
            self.publish()

    def test_a_release_is_not_published_without_its_tag(self):
        self.publish()
        for step in ("create", "edit"):
            self.assertIn("--verify-tag", self.did("release", step)[0])

    def test_a_draft_that_is_not_the_kit_s_stays_one(self):
        bot, person = "github-actions[bot]", "somebody"
        ours = publish.mark(SHA)
        for why, login, body in (
            ("a person's", person, "Notes"),
            ("another workflow's", bot, "Notes"),
            ("a person's with the line", person, ours),
            ("of another commit", bot, publish.mark("b" * 40)),
            ("with the line in a sentence", bot, f"See {ours}"),
            ("without notes", bot, None),
        ):
            with self.subTest(why):
                self.calls = []
                self.releases = [{"tag_name": "v1.2.3", "draft": True, "assets": [], "body": body,
                                  "author": {"login": login}}]
                self.assertIn("::warning::v1.2.3 is still a draft", self.publish())
                self.assertEqual([c[1] for c in self.did("release")], ["upload"])
                self.assertEqual((self.releases[0]["draft"], self.releases[0]["body"]), (True, body))
                self.assertEqual(len(self.releases[0]["assets"]), 5)

    def test_a_published_file_stops_everything(self):
        self.releases = [{"tag_name": "v1.2.3", "draft": False, "assets": [
            {"id": 1, "name": self.names[0], "state": "uploaded", "digest": "sha256:00"}]}]
        with self.assertRaises(publish.Refused):
            self.publish()
        self.assertEqual(self.did("release") + self.did("api", "--method"), [])

    def test_a_moved_tag_or_an_unexpected_file_stops_everything(self):
        self.tag_sha = "c" * 40
        with self.assertRaises(publish.Refused):
            self.publish()
        self.tag_sha = SHA
        (self.folder / "extra.exe").write_text("")
        with self.assertRaises(publish.Refused):
            self.publish()
        self.assertEqual(self.did("release"), [])

    def test_waiting_ends_when_it_is_published_or_has_failed(self):
        self.env["WAIT"] = "true"

        def published(_):
            self.releases = [{"tag_name": "v1.2.3", "draft": False, "assets": []}]

        self.publish(sleep=published)
        self.assertEqual([c[1] for c in self.did("release")], ["upload"])
        self.releases, self.calls = [], []
        self.runs = [{"status": "completed", "conclusion": "failure"}]
        with self.assertRaisesRegex(publish.Refused, "failed"):
            self.publish()
        self.assertEqual(self.did("release"), [])


# Leaves behind what the example app does. FAIL is a run and how it goes wrong.
FAKE_APP = r"""#!/usr/bin/env bash
set -eu
id=com.lipforddutch.goc-example
if [ "$(uname -s)" = Darwin ]; then
  config="$HOME/Library/Application Support/$id" data="$config"
else
  config="$HOME/.config/$id" data="$HOME/.local/share/$id"
fi
if [ "$1" = --version ]; then
  case "${FAIL-}" in
    "--version stays") sleep 120 ;;
    "--version failed") echo 0.0.9 ;;
    "--version starts") echo 0.1.0; mkdir -p "$data" ;;
    *) echo 0.1.0 ;;
  esac
  exit
fi
mkdir -p "$config" "$data"
# The app that comes back, as a rule after the first has gone.
again() {
  case "${FAIL-}" in
    "again silent") ;;
    "again failed, then passed") echo "smoke: FAILED: on purpose" >&2; echo "smoke: passed again" ;;
    "again passed, then failed") echo "smoke: passed again"; echo "smoke: FAILED: on purpose" >&2 ;;
    "again passed, then more") echo "smoke: passed again"; echo "smoke: a check" ;;
    *) echo "smoke: passed again" ;;
  esac
  touch "$data/relaunched"
}
echo "smoke: a check"
case "$1" in
  --smoke) printf 'stopping\nstopping\n' > "$data/example.log"
    echo '"Nobody"' > "$config/server-profiles.json"; echo 1 > "$data/local-port" ;;
  --smoke-relaunch) printf 'stopping\nstopping\n' >> "$data/example.log" ;;
  --smoke-prepare) touch "$data/prepare-slowly" ;;
  --smoke-question) printf 'stopping\nstopping\n' >> "$data/example.log"; touch "$data/quit-asked" ;;
  --smoke-box) echo stopping >> "$data/example.log"
    case "${FAIL-}" in
      "box unasked") ;;
      "box slow") touch -t 200001010000 "$data/quit-asked" ;;
      *) touch "$data/quit-asked" ;;
    esac ;;
  --smoke-download | --smoke-downloads) echo stopping >> "$data/example.log"
    mkdir -p "$HOME/Downloads"
    touch "$HOME/Downloads/goc example long.csv" "$data/quit-asked"
    [ "$1" = --smoke-download ] || touch "$HOME/Downloads/goc example long ("{1,2}").csv"
    [ "${FAIL-}" != "$1 slow" ] || touch -t 200001010000 "$data/quit-asked" ;;
  --smoke-refused) echo stopping >> "$data/example.log"; echo rejected_profiles >> "$config/server-profiles.json" ;;
esac
case "${FAIL-}" in
  "$1 failed") echo "smoke: FAILED: on purpose" >&2 ;;
  "$1 failed, then passed") echo "smoke: FAILED: on purpose" >&2; echo "smoke: passed" ;;
  "$1 silent") ;;
  "$1 stays") sleep 600 ;;
  "$1 exit") echo "smoke: passed"; exit 3 ;;
  *) echo "smoke: passed" ;;
esac
case "$1 ${FAIL-}" in
  "--smoke-relaunch again early") again ;;
  --smoke-relaunch*) (sleep 1; again) & ;;
esac
"""


class SameFiles(unittest.TestCase):
    def test_what_is_checked_is_what_is_published(self):
        """By the upload's id: another upload of the run can have its name."""
        jobs = re.split(r"^  (?=[a-z-]+:$)", (SCRIPTS.parent / ".github/workflows/release-desktop.yml").read_text(), flags=re.M)
        check, publish_job = (next(j for j in jobs if j.startswith(f"{name}:\n")) for name in ("check", "publish"))
        checked = set(re.findall(r"made: ([a-z-]+)", check))
        self.assertEqual(checked, set(re.findall(r"needs\.([a-z-]+)\.outputs\.artifact", publish_job)))
        self.assertEqual(len(checked), 3)
        self.assertIn("artifact-ids: ${{ needs[matrix.made].outputs.artifact }}", check)
        for job in (check, publish_job):
            [download] = re.findall(r"uses: actions/download-artifact.*?(?=\n      - )", job, re.S)
            self.assertNotRegex(download, r"\n +(name|pattern):")


class Smoke(unittest.TestCase):
    """example/smoke.sh must not say that an app passed which did not."""

    def smoke(self, fail=""):
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "app"
            app.write_text(FAKE_APP)
            app.chmod(0o755)
            (Path(tmp) / "resources").mkdir()
            # None of its servers run, whatever else this computer does.
            pgrep = Path(tmp) / "bin/pgrep"
            pgrep.parent.mkdir()
            pgrep.write_text("#!/bin/sh\nexit 1\n")
            pgrep.chmod(0o755)
            env = {k: v for k, v in os.environ.items() if not k.startswith("XDG_")}
            return subprocess.run(
                ["bash", str(SCRIPTS.parent / "example/smoke.sh"), str(app)],
                env={**env, "HOME": tmp, "FAIL": fail, "GOC_EXAMPLE_LIMIT": "50", "PATH": f"{pgrep.parent}:{env['PATH']}"}, capture_output=True, text=True)

    def test_an_app_that_passes(self):
        # The one that comes back can be quicker than the script.
        for order in ["", "again early"]:
            with self.subTest(order):
                done = self.smoke(order)
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertTrue(done.stdout.endswith("smoke.sh: passed\n"))

    def test_an_app_that_does_not(self):
        runs = ["--smoke", "--smoke-relaunch", "--smoke-prepare", "--smoke-box", "--smoke-download", "--smoke-downloads", "--smoke-refused"]
        # Its exit code is 0 in all of these but the last.
        for fail, why in [
            *((f"{run} failed", "a check failed") for run in runs),
            ("--smoke failed, then passed", "a check failed"),
            *((f"{run} silent", "did not say that it passed") for run in runs),
            ("again silent", "the app that came back failed: it did not say that it passed"),
            ("again failed, then passed", "the app that came back failed: a check failed"),
            ("again passed, then failed", "the app that came back failed: a check failed"),
            ("again passed, then more", "the app that came back failed: it did not say that it passed"),
            ("box unasked", "did not quit with a message box open"),
            ("box slow", "quitting with a message box open took"),
            ("--smoke-download slow", "quitting with a download under way took"),
            ("--smoke-downloads slow", "quitting with three downloads under way took"),
            ("--smoke-box stays", "it did not end"),
            ("--version stays", "it did not end"),
            ("--version failed", "it is not 0.1.0"),
            ("--version starts", "the app started"),
            ("--smoke exit", "exit code 3"),
        ]:
            with self.subTest(fail):
                done = self.smoke(fail)
                self.assertNotEqual(done.returncode, 0)
                self.assertIn(why, done.stderr)
                self.assertNotIn("smoke.sh: passed", done.stdout)


class SharedPackages(unittest.TestCase):
    def test_there_is_one_copy_of_what_tauri_has_too(self):
        for lock in ["Cargo.lock", "example/src-tauri/Cargo.lock"]:
            packages = tomllib.loads((SCRIPTS.parent / lock).read_text())["package"]
            names = [package["name"] for package in packages]
            for name in [
                "block2",
                "objc2",
                "objc2-app-kit",
                "objc2-foundation",
                "objc2-web-kit",
                "webview2-com",
                "windows-core",
            ]:
                with self.subTest(lock=lock, name=name):
                    self.assertEqual(names.count(name), 1)


if __name__ == "__main__":
    unittest.main()
