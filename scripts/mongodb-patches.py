#!/usr/bin/env python3
"""Check, refresh, or apply the mongo-sh patch series for the published mongodb crate."""

import argparse
import os
import re
import shutil
import subprocess
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VENDORED = ROOT / "vendor/mongodb"
PATCHES = ROOT / "vendor/mongodb-patches"


def manifest():
    for line in (PATCHES / "series").read_text().splitlines():
        if line and not line.startswith("#"):
            patch, *paths = line.split()
            yield patch, paths


def crate_version(path):
    return tomllib.loads((path / "Cargo.toml").read_text())["package"]["version"]


def source_paths(crate):
    return {
        path.relative_to(crate).as_posix()
        for path in (crate / "src").rglob("*")
        if path.is_file()
    } | {"Cargo.toml", "Cargo.toml.orig", "Cargo.lock"}


def copy_paths(source, destination, paths):
    destination.mkdir(parents=True, exist_ok=True)
    for path in sorted(paths):
        source_file = source / path
        if source_file.is_file():
            target = destination / path
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source_file, target)


def changed_paths(original, modified):
    return {
        path for path in source_paths(original) | source_paths(modified)
        if not (original / path).is_file()
        or not (modified / path).is_file()
        or (original / path).read_bytes() != (modified / path).read_bytes()
    }


def patch_bytes(upstream, paths):
    with tempfile.TemporaryDirectory() as work:
        work = Path(work)
        copy_paths(upstream, work / "original", paths)
        copy_paths(VENDORED, work / "modified", paths)
        diff = subprocess.run(
            ["git", "-c", "core.quotePath=false", "diff", "--no-index",
             "--no-ext-diff", "--no-color", "--no-renames", "--full-index", "--binary",
             "--src-prefix=a/", "--dst-prefix=b/", "--", "original", "modified"],
            cwd=work, capture_output=True,
        )
        if diff.returncode != 1:
            raise SystemExit(diff.stderr.decode() or "Expected a nonempty driver patch")
        # Strip the comparison directories from Git's patch headers only.
        return re.sub(
            rb"^(diff --git |--- |\+\+\+ )(.*)$",
            lambda m: m[1] + re.sub(rb"([ab]/)(original|modified)/", rb"\1", m[2]),
            diff.stdout, flags=re.MULTILINE,
        )


def apply_series(upstream, destination, series):
    if destination.exists():
        raise SystemExit(f"Destination already exists: {destination}")
    if upstream in destination.parents:
        raise SystemExit("Destination must be outside the pristine crate")
    shutil.copytree(upstream, destination, ignore=shutil.ignore_patterns(".cargo-ok"))
    # Apply paths relative to the crate even when the destination is inside a Git worktree.
    env = {**os.environ, "GIT_CEILING_DIRECTORIES": str(destination.parent)}
    for patch, _ in series:
        subprocess.run(["git", "apply", str(PATCHES / patch)], cwd=destination, env=env, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("upstream", type=Path, help="directory extracted from the published .crate archive")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--refresh", action="store_true", help="regenerate patches from the current vendor sources")
    action.add_argument("--apply", type=Path, metavar="DESTINATION", help="apply patches to a new copy of the input crate")
    args = parser.parse_args()
    upstream = args.upstream.resolve()
    series = list(manifest())
    if args.apply:
        apply_series(upstream, args.apply.resolve(), series)
        return
    if crate_version(upstream) != crate_version(VENDORED):
        raise SystemExit("Pristine and vendored crate versions differ")
    paths = [path for _, files in series for path in files]
    if len(paths) != len(set(paths)):
        raise SystemExit("A file occurs more than once in the patch series")
    unmapped = changed_paths(upstream, VENDORED) - set(paths)
    if unmapped:
        raise SystemExit("Unassigned driver changes: " + ", ".join(sorted(unmapped)))
    for patch, files in series:
        expected = patch_bytes(upstream, files)
        path = PATCHES / patch
        if args.refresh:
            path.write_bytes(expected)
        elif not path.is_file() or path.read_bytes() != expected:
            raise SystemExit(f"{patch} is out of sync. Run with --refresh")
    with tempfile.TemporaryDirectory() as work:
        rebuilt = Path(work) / "mongodb"
        apply_series(upstream, rebuilt, series)
        remaining = changed_paths(rebuilt, VENDORED)
        if remaining:
            raise SystemExit("Patch series differs from vendor sources: " + ", ".join(sorted(remaining)))
    print("Patch series reproduces the vendored driver sources.")


if __name__ == "__main__":
    main()
