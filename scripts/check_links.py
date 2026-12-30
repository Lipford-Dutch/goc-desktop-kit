"""Finds libraries a program in an installed app needs and other people's
computers may not have.

Usage: check_links.py <installed app> <folder of the app's own files>

It cannot see a library opened by its path while the program runs. The app's
boot check is for that."""

import os
import re
import subprocess
import sys
from pathlib import Path

MACH_O = {bytes.fromhex(m) for m in (
    "feedface", "feedfacf", "cefaedfe", "cffaedfe", "cafebabe", "cafebabf", "bebafeca", "bfbafeca")}
# What every desktop Linux has. The window's own GTK and WebKit come from the
# package's dependencies, so only the app's own files are held to this.
LINUX = {
    "ld-linux-x86-64.so.2", "libc.so.6", "libm.so.6", "libpthread.so.0", "libdl.so.2", "librt.so.1",
    "libutil.so.1", "libresolv.so.2", "libgcc_s.so.1", "libstdc++.so.6", "libz.so.1"}
# On every build machine, but not part of Windows.
NOT_WINDOWS = re.compile(r"(vcruntime|msvcp|concrt|vcomp|mfc)\d+.*\.dll", re.I)


def output(*command):
    return subprocess.run(command, check=True, capture_output=True, text=True, errors="replace").stdout


def mac(file, root, names, own):
    if "Mach-O" not in output("file", "-b", str(file)):
        return  # A Java class starts the same way.
    loads = output("otool", "-arch", "all", "-l", str(file))
    for path in re.findall(r"^\s+(?:name|path) (.+) \(offset \d+\)$", loads, re.M):
        if path.startswith(("/usr/lib/", "/System/Library/")):
            continue
        if path.startswith("@rpath/"):
            if path.rsplit("/", 1)[1] in names:
                continue
        elif path.startswith("@"):
            start, _, rest = path.partition("/")
            base = file.parent if start == "@loader_path" else root / "Contents/MacOS"
            target = (base / rest).resolve()
            if target.exists() and target.is_relative_to(root):
                continue
        yield path


def linux(file, root, names, own):
    loads = output("objdump", "-p", str(file))
    system = () if own else ("/usr/lib/", "/lib/")
    for paths in re.findall(r"^\s+(?:RUNPATH|RPATH)\s+(.+)$", loads, re.M):
        for path in paths.split(":"):
            if not path.startswith(("$ORIGIN", "${ORIGIN}", *system)):
                yield f"search path {path}"
    for needed in re.findall(r"^\s+NEEDED\s+(.+)$", loads, re.M):
        if "/" in needed or (own and needed not in LINUX and needed not in names):
            yield needed


def windows(file, root, names, own):
    here = {n.lower() for n in names}
    system = Path(os.environ.get("SYSTEMROOT", r"C:\Windows")) / "System32"
    for dll in re.findall(r"DLL Name: (.+)$", output("llvm-objdump", "-p", str(file)), re.M):
        dll = dll.strip()
        if re.search(r"[:/\\]", dll):
            yield dll
        elif dll.lower() in here or dll.lower().startswith(("api-ms-win-", "ext-ms-")):
            continue
        elif NOT_WINDOWS.fullmatch(dll) or not (system / dll).exists():
            yield dll


def checker(magic):
    if magic in MACH_O:
        return mac
    if magic == b"\x7fELF":
        return linux
    if magic[:2] == b"MZ":
        return windows
    return None


def main(root, own):
    root, own = Path(root).resolve(strict=True), Path(own).resolve(strict=True)
    files = [f for f in root.rglob("*") if f.is_file() and not f.is_symlink()]
    names = {f.name for f in root.rglob("*") if f.is_file()}
    checked, bad = 0, []
    for file in files:
        with file.open("rb") as f:
            check = checker(f.read(4))
        if not check:
            continue
        checked += 1
        bad += [f"{file.relative_to(root)} needs {lib}"
                for lib in check(file, root, names, file.is_relative_to(own))]
    if not checked:
        sys.exit(f"::error::no program in {root}")
    if bad:
        sys.exit("::error::not on other people's computers:\n" + "\n".join(bad))
    print(f"{checked} programs and libraries need nothing from this computer")


if __name__ == "__main__":
    main(*sys.argv[1:])
