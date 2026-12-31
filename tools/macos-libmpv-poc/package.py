#!/usr/bin/env python3
"""Build the experimental scratch RustTube.app bundle for tapioaali/random#151.

This helper is for the isolated macOS libmpv 0.42.0 proof of concept only. It
takes a verified RustTube Intel archive, copies the reachable non-system Mach-O
closure from the locally built libmpv prefix into Contents/Frameworks, rewrites
install names to @loader_path, removes LC_RPATH entries, ad-hoc signs the result
and verifies architecture, minimum macOS version and code signature.

It does not modify RustTube production code, existing apps, the build prefix or
the input archive. An existing output directory is only replaced with --force.
"""

import argparse
import hashlib
import os
import pathlib
import plistlib
import re
import shutil
import subprocess
import sys
import tarfile

DEFAULT_INPUT_SHA256 = (
    "a492d0d468ca214b6c258feba14e993230e46421edaa32489b0265b6d497f753"
)


def run(*args):
    try:
        return subprocess.check_output(args, text=True)
    except subprocess.CalledProcessError as exc:
        sys.stderr.write("command failed: %s\n" % " ".join(str(a) for a in args))
        if exc.output:
            sys.stderr.write(exc.output)
        raise


def otool_edges(path):
    edges = []
    for line in run("otool", "-L", str(path)).splitlines()[1:]:
        if not line.startswith("\t"):
            continue
        edge = line.strip().split(" (compatibility version")[0].strip()
        if edge:
            edges.append(edge)
    return edges


def otool_rpaths(path):
    listing = run("otool", "-l", str(path))
    return re.findall(
        r"cmd LC_RPATH\n\s+cmdsize \d+\n\s+path (.+) \(offset \d+\)", listing
    )


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        while True:
            chunk = handle.read(1024 * 1024)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def validate_archive_members(archive):
    for member in archive.getmembers():
        name = member.name
        if not name or name.startswith("/") or name.startswith("\\"):
            raise ValueError("unsafe archive member path: %r" % name)
        parts = pathlib.PurePosixPath(name).parts
        if ".." in parts:
            raise ValueError("unsafe archive member path: %r" % name)
        if not (name == "RustTube.app" or name.startswith("RustTube.app/")):
            raise ValueError("unexpected archive member outside RustTube.app: %r" % name)
        if not (member.isfile() or member.isdir()):
            raise ValueError("unsupported archive member type: %r" % name)


def extract_archive(archive_path, out_dir):
    with tarfile.open(str(archive_path), "r:*") as archive:
        validate_archive_members(archive)
        try:
            archive.extractall(str(out_dir), filter="data")
        except TypeError:
            archive.extractall(str(out_dir))


def parse_args(argv):
    default_work = pathlib.Path(
        os.environ.get("MPV_POC_WORK") or (pathlib.Path.home() / "mpv-151-poc")
    )
    parser = argparse.ArgumentParser(
        description="Package the experimental RustTube.app with bundled libmpv 0.42.0."
    )
    parser.add_argument(
        "--work-dir",
        default=str(default_work),
        help="pinned-source build work directory (default: %(default)s; also MPV_POC_WORK)",
    )
    parser.add_argument(
        "--input",
        default=None,
        help="verified RustTube Intel archive (default: <work-dir>/input/RustTube-macos-x86_64.tar.gz)",
    )
    parser.add_argument(
        "--input-sha256",
        default=DEFAULT_INPUT_SHA256,
        help="expected SHA-256 of --input (default: pinned #151 artifact; pass empty to skip)",
    )
    parser.add_argument(
        "--skip-input-hash-check",
        action="store_true",
        help="accept a freshly built input archive instead of checking --input-sha256",
    )
    parser.add_argument(
        "--prefix-lib",
        default=None,
        help="directory containing built libmpv and dependency dylibs (default: <work-dir>/prefix/lib)",
    )
    parser.add_argument(
        "--out",
        default=None,
        help="output directory for the scratch bundle (default: <work-dir>/package)",
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="replace an existing --out directory (never touches the input or prefix)",
    )
    return parser.parse_args(argv)


def main(argv):
    args = parse_args(argv)
    work = pathlib.Path(args.work_dir).expanduser().resolve()
    if not work.is_dir():
        sys.stderr.write("error: work directory does not exist: %s\n" % work)
        return 1

    input_archive = (
        pathlib.Path(args.input).expanduser().resolve()
        if args.input
        else work / "input" / "RustTube-macos-x86_64.tar.gz"
    )
    prefix = (
        pathlib.Path(args.prefix_lib).expanduser().resolve()
        if args.prefix_lib
        else work / "prefix" / "lib"
    )
    out = (
        pathlib.Path(args.out).expanduser().resolve()
        if args.out
        else work / "package"
    )

    for tool in ("otool", "install_name_tool", "codesign", "lipo"):
        if shutil.which(tool) is None:
            sys.stderr.write("error: required macOS tool not found: %s\n" % tool)
            return 1
    for required in (input_archive, prefix / "libmpv.2.dylib"):
        if not required.is_file():
            sys.stderr.write("error: missing required file: %s\n" % required)
            return 1

    if not args.skip_input_hash_check and args.input_sha256:
        actual = sha256_file(input_archive)
        expected = args.input_sha256.strip().lower()
        if actual != expected:
            sys.stderr.write(
                "error: input archive SHA-256 %s does not match expected %s\n"
                "       pass --skip-input-hash-check or --input-sha256 '' for a fresh build\n"
                % (actual, expected)
            )
            return 1

    protected = {
        pathlib.Path(out.anchor),
        work,
        prefix,
        input_archive.parent,
        pathlib.Path.home(),
    }
    if any(out == path or out in path.parents for path in protected):
        sys.stderr.write("error: refusing to use protected output path: %s\n" % out)
        return 1
    if out.exists():
        if not args.force:
            sys.stderr.write(
                "error: output directory already exists: %s\n"
                "       choose a new --out or pass --force to replace only that directory\n"
                % out
            )
            return 1
        if not out.is_dir():
            sys.stderr.write("error: output path is not a directory: %s\n" % out)
            return 1
        shutil.rmtree(out)
    out.mkdir(parents=True)

    try:
        extract_archive(input_archive, out)
    except (OSError, tarfile.TarError, ValueError) as exc:
        sys.stderr.write("error: could not extract input archive: %s\n" % exc)
        return 1

    app = out / "RustTube.app"
    info = app / "Contents" / "Info.plist"
    if not info.is_file():
        sys.stderr.write("error: archive did not contain RustTube.app/Contents/Info.plist\n")
        return 1

    frameworks = app / "Contents" / "Frameworks"
    if frameworks.exists():
        sys.stderr.write("error: unexpected existing Contents/Frameworks in input bundle\n")
        return 1
    frameworks.mkdir(parents=True)

    seen = set()

    def copy_library(name, stack=None):
        if name in seen:
            return
        if name in stack:
            raise ValueError("dependency cycle while copying %s: %s" % (name, stack))
        seen.add(name)
        source = prefix / name
        if not source.is_file():
            raise ValueError("missing dependency in prefix: %s" % source)
        dest = frameworks / name
        shutil.copyfile(str(source), str(dest))
        ident_lines = run("otool", "-D", str(source)).splitlines()
        if len(ident_lines) < 2:
            raise ValueError("could not read install name of %s" % source)
        ident = ident_lines[1].strip()
        install_args = ["install_name_tool", "-id", "@loader_path/" + name]
        for edge in otool_edges(source):
            if edge == ident or edge.startswith(("/usr/lib/", "/System/Library/")):
                continue
            if edge.startswith(str(prefix) + "/"):
                dep = pathlib.Path(edge).name
            elif edge.startswith(("@rpath/", "@loader_path/")):
                dep = pathlib.Path(edge).name
            else:
                raise ValueError("unexpected dependency: %s: %s" % (name, edge))
            copy_library(dep, stack | {name})
            if edge != "@loader_path/" + dep:
                install_args += ["-change", edge, "@loader_path/" + dep]
        for rpath in otool_rpaths(source):
            install_args += ["-delete_rpath", rpath]
        install_args.append(str(dest))
        run(*install_args)
        run("codesign", "--force", "--sign", "-", str(dest))

    try:
        copy_library("libmpv.2.dylib", frozenset())
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        sys.stderr.write("error: failed to assemble framework closure: %s\n" % exc)
        return 1

    try:
        props = plistlib.loads(info.read_bytes())
        props["CFBundleIdentifier"] = props.get("CFBundleIdentifier", "io.github.rusttube.RustTube") + ".mpv152"
        props["CFBundleName"] = "RustTube mpv 152"
        props["CFBundleDisplayName"] = "RustTube mpv 152"
        props.pop("CFBundleURLTypes", None)
        info.write_bytes(plistlib.dumps(props))
    except (OSError, plistlib.InvalidFileException) as exc:
        sys.stderr.write("error: could not rewrite Info.plist: %s\n" % exc)
        return 1

    run("codesign", "--force", "--sign", "-", str(app))
    run("codesign", "--verify", "--deep", "--strict", str(app))

    for path in sorted(frameworks.iterdir()):
        if not path.is_file():
            continue
        arch = run("lipo", "-archs", str(path)).strip()
        listing = run("otool", "-l", str(path))
        minimum = [
            line.strip()
            for line in listing.splitlines()
            if "minos " in line or "LC_VERSION_MIN_" in line
        ]
        if arch != "x86_64":
            sys.stderr.write("error: %s is not x86_64: %s\n" % (path, arch))
            return 1
        if not any(line == "minos 11.0" for line in minimum):
            sys.stderr.write(
                "error: %s does not report minos 11.0: %s\n" % (path, minimum)
            )
            return 1
        edges = otool_edges(path)
        for edge in edges:
            if edge.startswith(("/usr/lib/", "/System/Library/")):
                continue
            name = pathlib.Path(edge).name
            if edge != "@loader_path/" + name or not (frameworks / name).is_file():
                sys.stderr.write("error: unresolved bundle edge: %s: %s\n" % (path, edge))
                return 1
        if otool_rpaths(path):
            sys.stderr.write("error: unexpected LC_RPATH in %s\n" % path)
            return 1
        print(path.name, arch, minimum, path.stat().st_size, *edges, sep="\n  ")

    print("packaged %d dylibs into %s" % (len(seen), frameworks))
    print("scratch bundle: %s" % app)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
