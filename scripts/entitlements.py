"""What the hardened runtime of macOS lets an app's programs do.

entitlements.py read <app> <file>      checks a file of the app's, prints it for the signing job
entitlements.py write <file>           writes what `read` printed, given in $ENTITLEMENTS
entitlements.py check <app>            fails unless every program has those, and no library any"""

import base64
import os
import plistlib
import subprocess
import sys
from pathlib import Path

# What a language with its own compiler, or with extensions loaded as it runs,
# may need. Anything else is a decision to make here, not in an app.
ALLOWED = {
    "com.apple.security.cs.allow-jit",
    "com.apple.security.cs.allow-unsigned-executable-memory",
    "com.apple.security.cs.disable-library-validation",
}


def read(app, path):
    app = Path(app).resolve(strict=True)
    file = (app / path).resolve()
    if not file.is_relative_to(app):
        sys.exit(f"::error::{path} is not in the app")
    with open(file, "rb") as f:
        asked = plistlib.load(f)
    if not isinstance(asked, dict) or not asked:
        sys.exit(f"::error::{path} asks for nothing")
    for name, value in asked.items():
        if name not in ALLOWED or value is not True:
            sys.exit(f"::error::{path}: the kit does not sign with {name} = {value!r}")
    return base64.b64encode(plistlib.dumps(asked)).decode()


def given():
    return base64.b64decode(os.environ.get("ENTITLEMENTS", ""), validate=True)


def output(*command):
    return subprocess.run(command, check=True, capture_output=True).stdout


def check(app):
    want = plistlib.loads(given()) if given() else {}
    wrong = []
    for file in sorted(Path(app).rglob("*")):
        if file.is_symlink() or not file.is_file():
            continue
        kind = output("file", "-b", str(file)).decode(errors="replace")
        if "Mach-O" not in kind:
            continue
        plist = output("codesign", "-d", "--entitlements", "-", "--xml", str(file))
        have = plistlib.loads(plist) if plist.strip() else {}
        if have != (want if "executable" in kind else {}):
            wrong.append(f"{file.relative_to(app)} has {sorted(have) or 'none'}")
    if wrong:
        sys.exit(f"::error::wrong entitlements, wanted {sorted(want) or 'none'} on programs only:\n" + "\n".join(wrong))


if __name__ == "__main__":
    command, *paths, path = sys.argv[1:]
    if command == "read":
        print(read(*paths, path))
    elif command == "write":
        Path(path).write_bytes(given())
    elif command == "check":
        check(path)
