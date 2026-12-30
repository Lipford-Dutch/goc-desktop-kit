#!/usr/bin/env python3
"""Checks that an app's version is the same everywhere, and is the tag's.

Usage: check_version.py <src-tauri folder> <product name> <tag or empty>
Prints version=<version> for $GITHUB_OUTPUT.
"""

import json
import re
import sys
import tomllib
from pathlib import Path


def main(folder, product, tag):
    conf = json.loads((folder / "tauri.conf.json").read_text())
    package = tomllib.loads((folder / "Cargo.toml").read_text())["package"]
    locked = [
        p["version"]
        for p in tomllib.loads((folder / "Cargo.lock").read_text())["package"]
        if p["name"] == package["name"] and "source" not in p
    ]
    version = conf["version"]
    if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", version):
        return f"tauri.conf.json has no usable version: {version!r}"
    if [package["version"]] != locked or package["version"] != version:
        return (
            f"versions differ: tauri.conf.json {version}, "
            f"Cargo.toml {package['version']}, Cargo.lock {locked}"
        )
    if conf["productName"] != product:
        return f"productName is {conf['productName']!r}, not {product!r}"
    if tag and tag != f"v{version}":
        return f"the tag is {tag} but the desktop app is {version}: raise its version before tagging"
    print(f"version={version}")
    return None


if __name__ == "__main__":
    error = main(Path(sys.argv[1]), sys.argv[2], sys.argv[3])
    if error:
        print(f"::error::{error}", file=sys.stderr)
        sys.exit(1)
