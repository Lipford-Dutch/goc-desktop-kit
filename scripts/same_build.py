"""Checks that the program in the AppImage is the one in the .deb.

Usage: same_build.py <program of the .deb> <program of the AppImage>

Both come from one build. Packing changes where a program looks for libraries,
and the name of the package that Tauri writes into it, but not its code or the
rest of its constants."""

import re
import subprocess
import sys
import tempfile
from pathlib import Path

PACKAGE = re.compile(rb"__TAURI_BUNDLE_TYPE_VAR_[A-Z]{3}")


def section(program, name):
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "section"
        subprocess.run(["objcopy", "-O", "binary", f"--only-section={name}", program, out], check=True)
        content = out.read_bytes()
    if not content:
        sys.exit(f"::error::{program} has no {name}")
    return PACKAGE.sub(b"", content)


def main(deb, image):
    for name in (".text", ".rodata", ".data.rel.ro", ".data"):
        if section(deb, name) != section(image, name):
            sys.exit(f"::error::the program in the AppImage is not the one in the .deb: {name} differs")
    print("The programs in the .deb and the AppImage are of the same build")


if __name__ == "__main__":
    main(*sys.argv[1:])
