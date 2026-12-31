#!/usr/bin/env python3
"""Checks that an app's version is the same everywhere, and is the tag's.

Usage: check_version.py <src-tauri folder> <product name> <label> <tag or empty>
Prints for $GITHUB_OUTPUT version=<version> and server=<what the app's server must
say>. OWN_SHELL: true if the app says that it does not use the kit's crate, which
must be so. SERVER_VERSION: what its server says, see SERVER_SAYS. SHA: the commit.
SERVER_ENDS: what the app promises, see kill_opening.py. NOTES: the text of the
release, needed when the kit creates it. PUBLISH=false leaves publishing to the app.
"""

import json
import os
import re
import sys
import tomllib
from pathlib import Path


SERVER_SAYS = {
    "label": lambda label, version, sha: label,
    "app": lambda label, version, sha: version,
    "app-commit": lambda label, version, sha: f"{version} {sha[:7]}",
}


def main(folder, product, label, tag):
    conf = json.loads((folder / "tauri.conf.json").read_text())
    package = tomllib.loads((folder / "Cargo.toml").read_text())["package"]
    packages = tomllib.loads((folder / "Cargo.lock").read_text())["package"]
    locked = [
        p["version"]
        for p in packages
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
    # Said and looked up, so that neither a slip in one nor in the other leaves
    # the desktop program unasked.
    kit, own = any(p["name"] == "goc-desktop" for p in packages), os.environ["OWN_SHELL"]
    if own not in ("true", "false") or kit == (own == "true"):
        return f"own_shell is {own!r}, but Cargo.lock has {'the' if kit else 'no'} goc-desktop crate"
    says = os.environ["SERVER_VERSION"]
    if says not in SERVER_SAYS:
        return f"server_version is {says!r}, not one of {', '.join(SERVER_SAYS)}"
    if (ends := os.environ["SERVER_ENDS"]) not in ("with-app", "next-start"):
        return f"server_ends is {ends!r}, not 'with-app' or 'next-start'"
    if os.environ["PUBLISH"] == "false":
        if os.environ["WAIT"] == "true" or os.environ["NOTES"] or os.environ["RELEASE_WORKFLOW"] != "release.yml":
            return "With publish: false, omit wait_for_release, release_notes and release_workflow."
    elif os.environ["WAIT"] != "true" and not os.environ["NOTES"].strip():
        return "release_notes is empty, and the kit makes the release: give it the version's section of the changelog"
    print(f"version={version}")
    print(f"server={SERVER_SAYS[says](label, version, os.environ['SHA'])}")
    return None


if __name__ == "__main__":
    error = main(Path(sys.argv[1]), *sys.argv[2:])
    if error:
        print(f"::error::{error}", file=sys.stderr)
        sys.exit(1)
