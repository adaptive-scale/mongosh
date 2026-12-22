#!/usr/bin/env python3
"""Check, refresh, or apply the mongo-sh patch series of the vendored crates.

Every crate in vendor/ has a series in vendor/<crate>-patches that turns the
published crate into the vendored sources. Without --upstream the published
crate is downloaded from crates.io and checked against the recorded checksum.
"""

import argparse
import hashlib
import io
import os
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
import urllib.request
from pathlib import Path

VENDOR = Path(__file__).resolve().parents[1] / "vendor"
CRATES = sorted(path.name.removesuffix("-patches") for path in VENDOR.glob("*-patches"))
MANIFESTS = ("Cargo.toml", "Cargo.toml.orig", "Cargo.lock")


def read_files(crate):
    """The crate's sources and manifests by relative path."""
    paths = [path for path in (crate / "src").rglob("*") if path.is_file()]
    paths += [crate / name for name in MANIFESTS if (crate / name).is_file()]
    return {path.relative_to(crate).as_posix(): path.read_bytes() for path in paths}


def copy_files(files, destination, paths):
    destination.mkdir(parents=True, exist_ok=True)
    for path in sorted(paths):
        if path in files:
            target = destination / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(files[path])


class Series:
    """The patches that turn one published crate into its vendored sources."""

    def __init__(self, crate):
        self.vendored = VENDOR / crate
        self.directory = VENDOR / f"{crate}-patches"
        self.patches = []
        for line in (self.directory / "series").read_text().splitlines():
            if line.startswith("# Published crate: "):
                self.name, self.version, self.checksum = line.removeprefix("# Published crate: ").split()
            elif line and not line.startswith("#"):
                patch, *paths = line.split()
                self.patches.append((patch, paths))

    def download(self, directory):
        url = f"https://static.crates.io/crates/{self.name}/{self.name}-{self.version}.crate"
        with urllib.request.urlopen(url, timeout=60) as response:
            archive = response.read()
        if hashlib.sha256(archive).hexdigest() != self.checksum:
            raise SystemExit(f"{url} does not match the recorded checksum")
        with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as files:
            files.extractall(directory, filter="data")
        return Path(directory) / f"{self.name}-{self.version}"

    def differences(self, original):
        """Paths that differ from the vendored crate, which may omit extra manifests."""
        before, after = read_files(original), read_files(self.vendored)
        omitted = set(MANIFESTS) - after.keys()
        return {path for path in before.keys() | after.keys() if before.get(path) != after.get(path)} - omitted

    def patch_bytes(self, upstream, paths):
        with tempfile.TemporaryDirectory() as work:
            work = Path(work)
            copy_files(read_files(upstream), work / "original", paths)
            copy_files(read_files(self.vendored), work / "modified", paths)
            diff = subprocess.run(
                ["git", "-c", "core.quotePath=false", "diff", "--no-index",
                 "--no-ext-diff", "--no-color", "--no-renames", "--full-index", "--binary",
                 "--src-prefix=a/", "--dst-prefix=b/", "--", "original", "modified"],
                cwd=work, capture_output=True,
            )
            if diff.returncode != 1:
                raise SystemExit(diff.stderr.decode() or "Expected a nonempty patch")
            # Strip the comparison directories from Git's patch headers only.
            return re.sub(
                rb"^(diff --git |--- |\+\+\+ )(.*)$",
                lambda m: m[1] + re.sub(rb"([ab]/)(original|modified)/", rb"\1", m[2]),
                diff.stdout, flags=re.MULTILINE,
            )

    def apply(self, upstream, destination):
        if destination.exists():
            raise SystemExit(f"Destination already exists: {destination}")
        if upstream in destination.parents:
            raise SystemExit("Destination must be outside the pristine crate")
        shutil.copytree(upstream, destination, ignore=shutil.ignore_patterns(".cargo-ok"))
        # Apply paths relative to the crate even when the destination is inside a Git worktree.
        env = {**os.environ, "GIT_CEILING_DIRECTORIES": str(destination.parent)}
        for patch, _ in self.patches:
            subprocess.run(["git", "apply", str(self.directory / patch)], cwd=destination, env=env, check=True)

    def check(self, upstream, refresh):
        for crate in (upstream, self.vendored):
            version = tomllib.loads((crate / "Cargo.toml").read_text())["package"]["version"]
            if version != self.version:
                raise SystemExit(f"{crate} is version {version}, but the series is for {self.version}")
        paths = [path for _, files in self.patches for path in files]
        if len(paths) != len(set(paths)):
            raise SystemExit("A file occurs more than once in the patch series")
        unassigned = self.differences(upstream) - set(paths)
        if unassigned:
            raise SystemExit(f"Changes to {self.name} without a patch: " + ", ".join(sorted(unassigned)))
        for patch, files in self.patches:
            expected = self.patch_bytes(upstream, files)
            path = self.directory / patch
            if refresh:
                path.write_bytes(expected)
            elif not path.is_file() or path.read_bytes() != expected:
                raise SystemExit(f"{patch} is out of sync. Run with --refresh")
        with tempfile.TemporaryDirectory() as work:
            rebuilt = Path(work) / self.name
            self.apply(upstream, rebuilt)
            remaining = self.differences(rebuilt)
            if remaining:
                raise SystemExit("The patch series differs from the vendored sources: " + ", ".join(sorted(remaining)))
        print(f"{self.name}: the patch series reproduces the vendored sources.")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("crates", nargs="*", metavar="crate", help=f"vendored crates (default: {' '.join(CRATES)})")
    parser.add_argument("--upstream", type=Path, help="extracted published crate to use instead of a download")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--refresh", action="store_true", help="regenerate patches from the current vendored sources")
    action.add_argument("--apply", type=Path, metavar="DESTINATION", help="apply patches to a new copy of the crate")
    args = parser.parse_args()
    crates = args.crates or CRATES
    if unknown := set(crates) - set(CRATES):
        parser.error("no patch series for " + ", ".join(sorted(unknown)))
    if (args.upstream or args.apply) and len(crates) != 1:
        parser.error("--upstream and --apply need exactly one crate")
    for series in map(Series, crates):
        with tempfile.TemporaryDirectory() as work:
            upstream = args.upstream.resolve() if args.upstream else series.download(work)
            if args.apply:
                series.apply(upstream, args.apply.resolve())
            else:
                series.check(upstream, args.refresh)


if __name__ == "__main__":
    main()
