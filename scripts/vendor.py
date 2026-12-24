#!/usr/bin/env python3
"""Download the patched libraries that mongo-sh is built from.

vendor/<name>-patches holds what mongo-sh changes in a library: a series file
with the published version and its checksum, and the patches. This script
downloads that version and writes the patched sources to vendor/<name>, which
Git ignores. It does nothing when these are up to date.

To change a library, edit vendor/<name> and save the edits with --refresh.
"""

import argparse
import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request
from pathlib import Path

VENDOR = Path(__file__).resolve().parents[1] / "vendor"
DOWNLOADS = VENDOR / ".downloads"
LIBRARIES = sorted(path.name.removesuffix("-patches") for path in VENDOR.glob("*-patches"))
STAMP = ".mongo-sh.json"
# The label in the first line of a series, and where its archive comes from. A
# path is inside the archive of the library that the label ends with.
SOURCES = {
    "Published crate": "https://static.crates.io/crates/{name}/{name}-{version}.crate",
    "MongoDB release": "https://github.com/mongodb/{name}/archive/refs/tags/{version}.tar.gz",
    "Node.js release": "https://nodejs.org/dist/v{version}/{name}-v{version}.tar.xz",
    "Bundled with libmongocrypt": "third-party/{name}{version}.tar.xz",
}
# Node's build adds its bundled packages to the library under another name.
MOVED = {"lib/internal/deps/": "deps/"}


def read_tree(root):
    """The contents of all files by relative path."""
    paths = (path for path in root.rglob("*") if path.is_file() and path.name != STAMP)
    return {path.relative_to(root).as_posix(): path.read_bytes() for path in paths}


def write_tree(root, files):
    for path, content in files.items():
        target = root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content)


def digest(files):
    state = hashlib.sha256()
    for path, content in sorted(files.items()):
        state.update(f"{path}\0{len(content)}\0".encode() + content)
    return state.hexdigest()


class Library:
    def __init__(self, name):
        self.sources = VENDOR / name
        self.directory = VENDOR / f"{name}-patches"
        header, *lines = (self.directory / "series").read_text().splitlines()
        label, _, release = header.removeprefix("# ").partition(": ")
        self.name, self.version, self.checksum = release.split()
        self.source = SOURCES[label].format(name=self.name, version=self.version)
        self.bundle = label.removeprefix("Bundled with ") if label.startswith("Bundled with ") else None
        # The patches, each with the files that it changes.
        self.patches = [(line.split()[0], line.split()[1:]) for line in lines if line and not line.startswith("#")]
        # The published files and directories to use. Without a list, that is all of them.
        listed = self.directory / "files"
        self.files = listed.read_text().split() if listed.is_file() else None

    def verify(self, content):
        checksum = hashlib.sha256(content).hexdigest()
        if checksum != self.checksum:
            raise SystemExit(f"{self.source} has checksum {checksum}, but the series file has {self.checksum}")
        return content

    def archive(self):
        if self.bundle:
            with tarfile.open(fileobj=io.BytesIO(Library(self.bundle).archive())) as outer:
                member = next(entry for entry in outer if entry.name.partition("/")[2] == self.source)
                return self.verify(outer.extractfile(member).read())
        path = DOWNLOADS / f"{self.name}-{self.version}"
        if path.is_file() and hashlib.sha256(path.read_bytes()).hexdigest() == self.checksum:
            return path.read_bytes()
        print(f"{self.name}: downloading {self.source}", flush=True)
        with urllib.request.urlopen(self.source, timeout=60) as response:
            content = self.verify(response.read())
        DOWNLOADS.mkdir(exist_ok=True)
        temporary = path.with_name(f"{path.name}.{os.getpid()}")
        temporary.write_bytes(content)
        temporary.replace(path)
        return content

    def published(self):
        """The published files, before any patch."""
        wanted = {}
        for path in self.files or []:
            source = next((path.replace(new, old, 1) for new, old in MOVED.items() if path.startswith(new)), path)
            wanted[source] = path
        directories = tuple(path for path in wanted if path.endswith("/"))
        found = {}
        with tarfile.open(fileobj=io.BytesIO(self.archive())) as archive:
            for member in archive:
                path = member.name.partition("/")[2]
                chosen = self.files is None or path in wanted or path.startswith(directories)
                if member.isfile() and chosen:
                    found[wanted.get(path, path)] = archive.extractfile(member).read()
        missing = {path for path in self.files or [] if not any(name.startswith(path) for name in found)}
        if missing:
            raise SystemExit(f"{self.name} {self.version} does not have " + ", ".join(sorted(missing)))
        return found

    def patched(self, published, reject=False):
        """The files after all patches. With `reject`, hunks that fail become .rej files."""
        with tempfile.TemporaryDirectory() as work:
            write_tree(Path(work), published)
            # Paths are relative to the library, also when this is inside a Git worktree.
            env = {**os.environ, "GIT_CEILING_DIRECTORIES": str(Path(work).parent)}
            for patch, _ in self.patches:
                command = ["git", "apply", *(["--reject"] if reject else []), str(self.directory / patch)]
                if subprocess.run(command, cwd=work, env=env).returncode != 0 and not reject:
                    raise SystemExit(f"{patch} does not apply to {self.name} {self.version}. See --reject")
            return read_tree(Path(work))

    def inputs(self):
        """Identifies the version, the patches and the list of files."""
        used = [self.directory / name for name in ("series", "files", *(patch for patch, _ in self.patches))]
        return digest({path.name: path.read_bytes() for path in used if path.is_file()})

    def stamp(self):
        path = self.sources / STAMP
        return json.loads(path.read_text()) if path.is_file() else {}

    def install(self, files, edited=False):
        """Replace the sources. The stamp tells later runs what they came from."""
        if self.sources.exists():
            shutil.rmtree(self.sources)
        write_tree(self.sources, files)
        stamp = {"inputs": self.inputs(), "sources": None if edited else digest(files)}
        (self.sources / STAMP).write_text(json.dumps(stamp))

    def prepare(self, force, reject):
        exists, stamp = self.sources.exists(), self.stamp()
        current = stamp.get("inputs") == self.inputs()
        edited = exists and stamp.get("sources") != digest(read_tree(self.sources))
        if edited and not force:
            if current:
                print(f"{self.name}: using vendor/{self.name} with local edits. Save them with --refresh")
                return
            raise SystemExit(f"vendor/{self.name} has local edits, and its patches have changed. "
                             "Save the edits elsewhere, then run again with --force to replace them")
        if exists and current and not force:
            return
        self.install(self.patched(self.published(), reject), edited=reject)
        print(f"{self.name}: wrote the patched sources of {self.version} to vendor/{self.name}")

    def refresh(self):
        """Save the edits in the sources to the patches that own the edited files."""
        published, sources = self.published(), read_tree(self.sources)
        if rejected := sorted(path for path in sources if path.endswith(".rej")):
            raise SystemExit("Resolve and delete these first: " + ", ".join(rejected))
        owned = [path for _, paths in self.patches for path in paths]
        if len(owned) != len(set(owned)):
            raise SystemExit("A file occurs more than once in the series")
        changed = {path for path in published.keys() | sources.keys() if published.get(path) != sources.get(path)}
        if unowned := changed - set(owned):
            raise SystemExit("Add these files to a patch in the series: " + ", ".join(sorted(unowned)))
        for patch, paths in self.patches:
            (self.directory / patch).write_bytes(self.difference(published, sources, paths))
        self.install(self.patched(published))
        print(f"{self.name}: saved the patches")

    @staticmethod
    def difference(published, sources, paths):
        with tempfile.TemporaryDirectory() as work:
            for name, files in (("original", published), ("modified", sources)):
                (Path(work) / name).mkdir()
                write_tree(Path(work) / name, {path: files[path] for path in paths if path in files})
            diff = subprocess.run(
                ["git", "-c", "core.quotePath=false", "diff", "--no-index",
                 "--no-ext-diff", "--no-color", "--no-renames", "--full-index", "--binary",
                 "--src-prefix=a/", "--dst-prefix=b/", "--", "original", "modified"],
                cwd=work, capture_output=True,
            )
        if diff.returncode != 1:
            raise SystemExit(diff.stderr.decode() or "No changes in " + ", ".join(paths))
        # Strip the comparison directories from Git's patch headers only.
        return re.sub(
            rb"^(diff --git |--- |\+\+\+ )(.*)$",
            lambda m: m[1] + re.sub(rb"([ab]/)(original|modified)/", rb"\1", m[2]),
            diff.stdout, flags=re.MULTILINE,
        )

    def check(self):
        """Compare the sources that a build uses with the patches."""
        expected = self.patched(self.published())
        sources = read_tree(self.sources)
        if different := {path for path in expected.keys() | sources.keys() if expected.get(path) != sources.get(path)}:
            raise SystemExit(f"vendor/{self.name} differs from its patches: " + ", ".join(sorted(different)))
        print(f"{self.name}: vendor/{self.name} matches its patches")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("libraries", nargs="*", metavar="library", help=f"default: {' '.join(LIBRARIES)}")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--refresh", action="store_true", help="save the edits in vendor/<name> to its patches")
    action.add_argument("--check", action="store_true", help="fail if vendor/<name> differs from its patches")
    action.add_argument("--force", action="store_true", help="write the sources again and drop local edits")
    action.add_argument("--reject", action="store_true",
                        help="apply what still applies and leave the rest in .rej files, for an upgrade")
    args = parser.parse_args()
    if unknown := set(args.libraries) - set(LIBRARIES):
        parser.error("no patches for " + ", ".join(sorted(unknown)))
    for library in map(Library, args.libraries or LIBRARIES):
        if args.refresh:
            library.refresh()
        elif args.check:
            library.check()
        else:
            library.prepare(args.force, args.reject)


if __name__ == "__main__":
    main()
