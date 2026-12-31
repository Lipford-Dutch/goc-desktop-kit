"""Runs a program that says its version, and prints what it says.

Usage: ask.py <program> [argument]…

It fails if the program ends with an error or has not ended after a minute. The
program gets none of this run's own settings, such as the tag: it could say what
they say, not what it is."""

import os
import shutil
import signal
import subprocess
import sys
import tempfile
from pathlib import Path

SECONDS = int(os.environ.get("ASK_SECONDS", 60))
# What programs need of a system, with the names Windows has for it.
KEPT = {
    "PATH", "HOME", "TMPDIR", "LANG",
    "PATHEXT", "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "TEMP", "TMP", "USERPROFILE", "APPDATA",
    "LOCALAPPDATA", "PROGRAMDATA"}


def end(process):
    """The program and what it started, whether they want to or not."""
    if os.name == "nt":
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(process.pid)], capture_output=True, check=False)
    else:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def main(*command):
    # Windows would look for bash in its own folder first, and that is another one.
    program = shutil.which(command[0]) or command[0]
    env = {name: value for name, value in os.environ.items() if name.upper() in KEPT}
    # To files: a pipe would be waited for as long as anything has it open, and on
    # Windows what the program leaves running is not found once it has ended.
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
        said, complained = Path(tmp) / "said", Path(tmp) / "complained"
        with said.open("wb") as out, complained.open("wb") as err:
            process = subprocess.Popen(
                [program, *command[1:]], env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=err,
                start_new_session=os.name != "nt")
            try:
                status = process.wait(SECONDS)
            except subprocess.TimeoutExpired:
                status = f"nothing after {SECONDS} seconds"
            finally:
                end(process)
        sys.stderr.write(complained.read_text(errors="replace"))
        if status != 0:
            sys.exit(f"::error::{' '.join(command)} ended with {status}")
        sys.stdout.buffer.write(said.read_bytes())


if __name__ == "__main__":
    main(*sys.argv[1:])
