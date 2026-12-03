#!/usr/bin/env python3
"""Build a yuke installation archive."""

import argparse
import datetime
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

import kvik


ROOT = Path(__file__).resolve().parent.parent
TARGETS = {
    "x86_64-unknown-linux-musl": "x86_64-linux-musl",
    "aarch64-unknown-linux-musl": "aarch64-linux-musl",
    "x86_64-apple-darwin": "x86_64-macos",
    "aarch64-apple-darwin": "aarch64-macos",
}


def output(*command):
    return subprocess.check_output(command, cwd=ROOT, text=True).strip()


def copy_typescript(source, destination, pattern="**/*.ts"):
    """Copy TS source without local editor files or other development state."""
    for path in sorted(source.glob(pattern)):
        if path.is_symlink():
            raise RuntimeError("package source must be a regular file: " + str(path))
        target = destination / path.relative_to(source)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(path, target)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", choices=TARGETS)
    parser.add_argument("--output", type=Path, default=ROOT / "target/packages")
    parser.add_argument("--nightly", action="store_true")
    parser.add_argument("--tag", help="Require v plus the Cargo package version")
    args = parser.parse_args()

    target = args.target
    if target is None:
        host = output("rustc", "-vV")
        target = next(line.removeprefix("host: ") for line in host.splitlines() if line.startswith("host: "))
        if target.endswith("-unknown-linux-gnu"):
            target = target.removesuffix("-gnu") + "-musl"
    if target not in TARGETS:
        parser.error("select one of the four supported release targets")

    metadata = json.loads(output("cargo", "metadata", "--no-deps", "--format-version=1", "--locked"))
    package = next(package for package in metadata["packages"] if package["name"] == "yuke")
    version = package["version"]
    if args.tag and (args.nightly or args.tag != "v" + version):
        parser.error("the tag must be v plus the Cargo package version, without --nightly")
    if args.tag and "-dev" in version.split("+", 1)[0]:
        parser.error("tagged releases need a version without -dev")
    commit = output("git", "rev-parse", "HEAD")
    dirty = bool(output("git", "status", "--porcelain", "--untracked-files=all"))
    if args.nightly:
        timestamp = int(output("git", "show", "-s", "--format=%ct", "HEAD"))
        date = datetime.datetime.fromtimestamp(timestamp, datetime.timezone.utc).strftime("%Y%m%d")
        version = version.split("+", 1)[0].split("-", 1)[0] + "-nightly." + date + "+" + commit[:12]
    if dirty:
        version += ".dirty" if "+" in version else "+dirty"

    environment = dict(os.environ, YUKE_BUILD_VERSION=version)
    builder = ["mise", "--env", "cross", "exec", "--", "cross"] if target.endswith("-linux-musl") else ["cargo"]
    subprocess.run(
        builder + ["build", "--locked", "--release", "--package", "yuke", "--target", target],
        cwd=ROOT, env=environment, check=True,
    )
    binary = Path(metadata["target_directory"]) / target / "release/yuke"
    destination = args.output.resolve()
    destination.mkdir(parents=True, exist_ok=True)
    archive = destination / ("yuke-" + TARGETS[target] + ".tar.gz")
    with tempfile.TemporaryDirectory(prefix=".yuke-package-", dir=destination) as temporary:
        staging = Path(temporary)
        (staging / "bin").mkdir()
        shutil.copy2(binary, staging / "bin/yuke")
        library = staging / "lib/yuke"
        library.mkdir(parents=True)
        # Authors get only the public modules and their declarations, so an internal import fails their type check too.
        copy_typescript(ROOT / "crates/js/modules", library / "modules", "*.ts")
        # The public declarations of yuke and of kvik share one folder. The native modules stay internal.
        declarations = []
        kvik_crates = kvik.crates()
        for folder in (kvik_crates["kvik"] / "types", kvik_crates["kvik-tui"] / "types", ROOT / "crates/js/types"):
            for path in sorted(folder.glob("*.d.ts")):
                if path.name != "native.d.ts":
                    if path.name in declarations:
                        raise RuntimeError("two crates give the declaration file " + path.name)
                    copy_typescript(folder, library / "types", path.name)
                    declarations.append(path.name)
        declarations.sort()
        copy_typescript(ROOT / "crates/protocol/bindings", library / "protocol/bindings")
        shutil.copy2(ROOT / "LICENSE.md", library / "LICENSE.md")
        # The skill points agents to these guides, so both match the installed release. The docs tests stay in CI.
        shutil.copytree(ROOT / "docs", library / "docs", ignore=shutil.ignore_patterns("tests", "tsconfig.json", "kvik.tsconfig.json"))
        shutil.copytree(ROOT / "skills/yuke", library / "skills/yuke")
        # The tsconfig of yuke has comments and extends the paths of `tools/kvik.py`. The package has no kvik sources:
        # the declarations give the public kvik modules.
        text = (ROOT / "crates/js/tsconfig.json").read_text()
        configuration = json.loads("\n".join(line for line in text.splitlines() if not line.lstrip().startswith("//")))
        del configuration["extends"]
        configuration["include"] = ["./modules/*.ts", "./protocol/bindings/**/*.ts"]
        configuration["files"] = ["./types/" + name for name in declarations]
        configuration["compilerOptions"]["paths"] = {"yuke:*": ["./modules/*.ts"],
                                                     "yuke:protocol/*": ["./protocol/bindings/*.ts"]}
        (library / "tsconfig.json").write_text(json.dumps(configuration, indent=2) + "\n")
        identity = {"format": 1, "version": version, "commit": commit, "target": target, "dirty": dirty}
        (library / "build.json").write_text(json.dumps(identity, indent=2) + "\n")
        pending = staging / archive.name
        with tarfile.open(pending, "w:gz") as package_archive:
            package_archive.add(staging / "bin", arcname="bin")
            package_archive.add(staging / "lib", arcname="lib")
        pending.replace(archive)
    print(archive)
    print(json.dumps(identity, sort_keys=True))


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
