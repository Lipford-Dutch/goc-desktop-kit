#!/usr/bin/env python3
"""Lists every file under a folder: mode, size, SHA-256 and path, or where a
link points. Usage: list_files.py <folder>"""

import hashlib
import os
import sys

sys.stdout.reconfigure(newline="\n", encoding="utf-8")
root = sys.argv[1]
for folder, folders, files in os.walk(root):
    folders.sort()
    links = [f for f in folders if os.path.islink(os.path.join(folder, f))]
    for name in sorted(files + links):
        path = os.path.join(folder, name)
        shown = os.path.relpath(path, root).replace(os.sep, "/")
        if os.path.islink(path):
            print(f"link {shown} -> {os.readlink(path)}")
            continue
        info = os.stat(path)
        with open(path, "rb") as f:
            digest = hashlib.file_digest(f, "sha256").hexdigest()
        print(f"{info.st_mode & 0o777:03o} {info.st_size} {digest} {shown}")
