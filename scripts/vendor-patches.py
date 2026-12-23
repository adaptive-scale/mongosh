#!/usr/bin/env python3
"""Check, refresh, or apply the mongo-sh patch series of the vendored libraries.

Every library in vendor/ has a series in vendor/<name>-patches that turns the
published sources into the vendored ones. Without --upstream the published
archive is downloaded and checked against the recorded checksum.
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
LIBRARIES = sorted(path.name.removesuffix("-patches") for path in VENDOR.glob("*-patches"))


class Crate:
    """A crate from crates.io. Its sources and manifests are vendored."""

    LABEL = "Published crate"
    ARCHIVE = "https://static.crates.io/crates/{name}/{name}-{version}.crate"
    ROOT = "{name}-{version}"
    MANIFESTS = ("Cargo.toml", "Cargo.toml.orig", "Cargo.lock")

    @classmethod
    def read_files(cls, root):
        """The vendored kinds of files by relative path."""
        paths = [path for path in (root / "src").rglob("*") if path.is_file()]
        paths += [root / name for name in cls.MANIFESTS if (root / name).is_file()]
        return {path.relative_to(root).as_posix(): path.read_bytes() for path in paths}

    @classmethod
    def may_omit(cls, path):
        """Whether the vendored copy can leave out this published file."""
        return path in cls.MANIFESTS

    @staticmethod
    def is_needed(member):
        return True

    @staticmethod
    def version(root):
        return tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"]


class NodeRelease:
    """A release of Node.js. The library files that mongo-sh uses are vendored."""

    LABEL = "Node.js release"
    ARCHIVE = "https://nodejs.org/dist/v{version}/{name}-v{version}.tar.xz"
    ROOT = "{name}-v{version}"
    # Node's build adds these packages to the library under this name.
    BUNDLED = "lib/internal/deps/"

    @classmethod
    def read_files(cls, root):
        paths = [root / "LICENSE", *(root / "lib").rglob("*.js")]
        files = {path.relative_to(root).as_posix(): path.read_bytes() for path in paths}
        for path in (root / "deps").glob("minimatch/index.js"):
            files[cls.BUNDLED + path.relative_to(root / "deps").as_posix()] = path.read_bytes()
        return files

    @staticmethod
    def may_omit(path):
        return True

    @staticmethod
    def is_needed(member):
        path = member.partition("/")[2]
        return path.startswith("lib/") or path in ("LICENSE", "deps/minimatch/index.js", "src/node_version.h")

    @staticmethod
    def version(root):
        header = root / "src/node_version.h"
        if header.is_file():
            return ".".join(re.findall(r"#define NODE_(?:MAJOR|MINOR|PATCH)_VERSION (\d+)", header.read_text()))
        # The vendored copy: the version that scripts see.
        source = (VENDOR.parent / "src/node/process.rs").read_text()
        return re.search(r'NODE_VERSION: &str = "([^"]+)"', source)[1]


def copy_files(files, destination, paths):
    destination.mkdir(parents=True, exist_ok=True)
    for path in sorted(paths):
        if path in files:
            target = destination / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(files[path])


class Series:
    """The patches that turn one published library into its vendored sources."""

    def __init__(self, library):
        self.vendored = VENDOR / library
        self.directory = VENDOR / f"{library}-patches"
        self.patches = []
        header, *lines = (self.directory / "series").read_text().splitlines()
        label, _, release = header.removeprefix("# ").partition(": ")
        self.kind = next(kind for kind in (Crate, NodeRelease) if kind.LABEL == label)
        self.name, self.version, self.checksum = release.split()
        for line in lines:
            if line and not line.startswith("#"):
                patch, *paths = line.split()
                self.patches.append((patch, paths))

    def download(self, directory):
        url = self.kind.ARCHIVE.format(name=self.name, version=self.version)
        with urllib.request.urlopen(url, timeout=60) as response:
            archive = response.read()
        if hashlib.sha256(archive).hexdigest() != self.checksum:
            raise SystemExit(f"{url} does not match the recorded checksum")
        with tarfile.open(fileobj=io.BytesIO(archive)) as files:
            members = [member for member in files if self.kind.is_needed(member.name)]
            files.extractall(directory, members, filter="data")
        return Path(directory) / self.kind.ROOT.format(name=self.name, version=self.version)

    def differences(self, original):
        """Paths that differ from the vendored sources, which may omit some published files."""
        before, after = self.kind.read_files(original), self.kind.read_files(self.vendored)
        changed = {path for path in before.keys() | after.keys() if before.get(path) != after.get(path)}
        return {path for path in changed if path in after or not self.kind.may_omit(path)}

    def patch_bytes(self, upstream, paths):
        with tempfile.TemporaryDirectory() as work:
            work = Path(work)
            copy_files(self.kind.read_files(upstream), work / "original", paths)
            copy_files(self.kind.read_files(self.vendored), work / "modified", paths)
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
            raise SystemExit("Destination must be outside the published sources")
        if self.kind is Crate:
            shutil.copytree(upstream, destination, ignore=shutil.ignore_patterns(".cargo-ok"))
        else:
            # Only the files that are vendored now, from the other version.
            copy_files(self.kind.read_files(upstream), destination, self.kind.read_files(self.vendored))
        # Apply paths relative to the library even when the destination is inside a Git worktree.
        env = {**os.environ, "GIT_CEILING_DIRECTORIES": str(destination.parent)}
        for patch, _ in self.patches:
            subprocess.run(["git", "apply", str(self.directory / patch)], cwd=destination, env=env, check=True)

    def check(self, upstream, refresh):
        for sources in (upstream, self.vendored):
            version = self.kind.version(sources)
            if version != self.version:
                raise SystemExit(f"{sources} is version {version}, but the series is for {self.version}")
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
    parser.add_argument("libraries", nargs="*", metavar="library",
                        help=f"vendored libraries (default: {' '.join(LIBRARIES)})")
    parser.add_argument("--upstream", type=Path, help="extracted published sources to use instead of a download")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--refresh", action="store_true", help="regenerate patches from the current vendored sources")
    action.add_argument("--apply", type=Path, metavar="DESTINATION",
                        help="apply patches to a new copy of the published sources")
    args = parser.parse_args()
    libraries = args.libraries or LIBRARIES
    if unknown := set(libraries) - set(LIBRARIES):
        parser.error("no patch series for " + ", ".join(sorted(unknown)))
    if (args.upstream or args.apply) and len(libraries) != 1:
        parser.error("--upstream and --apply need exactly one library")
    for series in map(Series, libraries):
        with tempfile.TemporaryDirectory() as work:
            upstream = args.upstream.resolve() if args.upstream else series.download(work)
            if args.apply:
                series.apply(upstream, args.apply.resolve())
            else:
                series.check(upstream, args.refresh)


if __name__ == "__main__":
    main()
