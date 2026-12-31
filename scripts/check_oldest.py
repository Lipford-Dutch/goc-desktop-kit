"""Finds programs and libraries in an installed app that ask for a newer system
than the oldest one apps run on.

Usage: check_oldest.py <installed app>, with OLDEST set: 15.0 for macOS, 10.0
for Windows, and 24.04 for Ubuntu, which it must run on: there it compares with
the system's own libraries.

It cannot see a function that a program calls although the system is too old for
it, except on Linux, where each has the version it came with."""

import os
import platform
import re
import subprocess
import sys
from pathlib import Path

MACH_O = {bytes.fromhex(m) for m in (
    "feedface", "feedfacf", "cefaedfe", "cffaedfe", "cafebabe", "cafebabf", "bebafeca", "bfbafeca")}
LIBRARIES = [Path(p) for p in ("/lib/x86_64-linux-gnu", "/usr/lib/x86_64-linux-gnu")]
X86_64 = 62


def output(*command):
    return subprocess.run(command, check=True, capture_output=True, text=True, errors="replace",
                          env=os.environ | {"LC_ALL": "C"}).stdout


def number(version):
    parts = [int(n) for n in version.split(".")]
    while parts and not parts[-1]:
        parts.pop()
    return parts


def mac(file, names, oldest):
    if "Mach-O" not in output("file", "-b", str(file)):
        return  # A Java class starts the same way.
    loads = output("otool", "-arch", "all", "-l", str(file))
    # LC_BUILD_VERSION for macOS, which is platform 1, and what was before it.
    for asked in re.findall(r"^ +platform (?:1|MACOS)\n +minos ([\d.]+)$|"
                            r"^ +cmd LC_VERSION_MIN_MACOSX\n +cmdsize \d+\n +version ([\d.]+)$", loads, re.M):
        asked = "".join(asked)
        if number(asked) > number(oldest):
            yield f"macOS {asked}"


def versions(file, section):
    """What `file` defines ("definition") or asks for ("needs"), as {library: {version}}."""
    found, library = {}, ""
    parts = re.split(r"^Version (\w+) section .*$", output("readelf", "-W", "-V", str(file)), flags=re.M)
    for name, lines in zip(parts[1::2], parts[2::2]):
        if name != section:
            continue
        for line in lines.splitlines():
            if of := re.search(r" File: (\S+)", line):
                library = of[1]
            version = re.search(r" Name: (\S+)", line)
            # A program starts without what it asks for weakly.
            if version and not (section == "needs" and "Flags: WEAK" in line):
                found.setdefault(library, set()).add(version[1])
    return found


def linux(file, names, oldest):
    with file.open("rb") as f:
        if int.from_bytes(f.read(20)[18:], "little") != X86_64:
            return
    for library, asked in versions(file, "needs").items():
        # The package's own is there on every system.
        if library in names:
            continue
        system = next((d / library for d in LIBRARIES if (d / library).exists()), None)
        if system:
            for version in sorted(asked - versions(system, "definition").get("", set())):
                yield f"{version} of {library}"


def windows(file, names, oldest):
    data = file.read_bytes()
    header = int.from_bytes(data[0x3C:0x40], "little")
    if data[header:header + 4] != b"PE\0\0":
        return
    optional = header + 24
    for at in (40, 48):  # The system's version, then the subsystem's.
        asked = [int.from_bytes(data[optional + at + n:optional + at + n + 2], "little") for n in (0, 2)]
        if asked > (number(oldest) + [0, 0])[:2]:
            yield f"Windows {asked[0]}.{asked[1]}"


def checker(magic):
    if magic in MACH_O:
        return mac
    if magic == b"\x7fELF":
        return linux
    if magic[:2] == b"MZ":
        return windows
    return None


def main(root):
    root, oldest = Path(root).resolve(strict=True), os.environ["OLDEST"]
    if platform.system() == "Linux" and f'VERSION_ID="{oldest}"' not in Path("/etc/os-release").read_text():
        sys.exit(f"::error::this is not Ubuntu {oldest}, so it cannot say what that has")
    names = {f.name for f in root.rglob("*") if f.is_file()}
    checked, bad = 0, []
    for file in root.rglob("*"):
        if not file.is_file() or file.is_symlink():
            continue
        with file.open("rb") as f:
            check = checker(f.read(4))
        if check:
            checked += 1
            bad += [f"{file.relative_to(root)} asks for {what}" for what in check(file, names, oldest)]
    if not checked:
        sys.exit(f"::error::no program in {root}")
    if bad:
        sys.exit(f"::error::the oldest system, {oldest}, does not have what these ask for:\n" + "\n".join(bad))
    print(f"{checked} programs and libraries ask for nothing newer than {oldest}")


if __name__ == "__main__":
    main(*sys.argv[1:])
