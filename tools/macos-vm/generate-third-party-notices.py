#!/usr/bin/env python3
"""Generate or check RustTube's checked-in Intel Dev third-party notice bundle.

Run inside the Intel macOS build VM from a clean checkout so the locked Cargo
registry sources are available locally:

    /usr/bin/python3 tools/macos-vm/generate-third-party-notices.py \
        --registry-src "$HOME/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f" \
        --check

The generated `third_party/notices/` tree is source-controlled. `build-intel.sh`
copies those exact checked-in bytes into `RustTube.app/Contents/Resources/
THIRD-PARTY-NOTICES/`, and the publisher/updater verify the archive against the
exact source revision. Regenerate only when the locked active dependency
inventory changes, then review the diff and rebuild.
"""

import argparse
import csv
import glob
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


ROW_COUNT = 444
COPY_SCAN_DEPTH = 3
LICENSE_PATTERNS = (
    "LICENSE*", "LICENCE*", "COPYING*", "COPYRIGHT*", "NOTICE*", "AUTHORS*",
)
EXPECTED_SCOPES = {"runtime": 375, "proc-macro": 30, "build": 39}

STANDARD_MIT_BODY = """Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
"""

STANDARD_ZLIB_BODY = """This software is provided 'as-is', without any express or implied
warranty. In no event will the authors be held liable for any damages
arising from the use of this software.

Permission is granted to anyone to use this software for any purpose,
including commercial applications, and to alter it and redistribute it
freely, subject to the following restrictions:

1. The origin of this software must not be misrepresented; you must not
   claim that you wrote the original software. If you use this software
   in a product, an acknowledgment in the product documentation would be
   appreciated but is not required.
2. Altered source versions must be plainly marked as such, and must not be
   misrepresented as being the original software.
3. This notice may not be removed or altered from any source distribution.
"""


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def lf(data):
    """Normalize text line endings to LF so the bundle is deterministic."""
    return data.replace(b"\r\n", b"\n").replace(b"\r", b"\n")


def is_license_file(name):
    upper = name.upper()
    if name == "copying.rs" or name.lower().endswith((".rs", ".svg")):
        return False
    return any(upper == pattern or
               (pattern.endswith("*") and upper.startswith(pattern[:-1]))
               for pattern in LICENSE_PATTERNS)


def git_blob(repo, relpath):
    result = subprocess.run(
        ["git", "-C", str(repo), "show", "HEAD:" + relpath],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True,
    )
    return result.stdout


def parse_authors(toml_bytes):
    text = toml_bytes.decode("utf-8", "replace")
    match = re.search(r"(?m)^authors\s*=\s*(.*)$", text)
    if not match:
        return []
    value = match.group(1).strip()
    if value.startswith("["):
        if "]" not in value:
            rest = text[match.end():]
            closing = rest.find("]")
            if closing < 0:
                return []
            value = value + rest[:closing + 1]
    return [item.replace('\\"', '"').replace('\\\\', '\\')
            for item in re.findall(r'"((?:\\.|[^"\\])*)"', value)]


def selected_license(expression):
    """Choose deterministic license options for the notice mapping.

    Actual crate license files from the locked package are always included in
    full. This choice records which alternative is relied on for distribution,
    including for crates whose published package has no separate LICENSE file.
    """
    normalized = expression.replace("/", " OR ")
    clauses = re.split(r"\s+AND\s+", normalized)
    chosen = []
    for clause in clauses:
        clause = clause.strip()
        if clause.startswith("(") and clause.endswith(")"):
            clause = clause[1:-1].strip()
        options = [part.strip() for part in re.split(r"\s+OR\s+", clause)]
        preferred = None
        for candidate in ("MIT", "Apache-2.0", "BSD-3-Clause", "BSD-2-Clause",
                          "ISC", "Zlib", "0BSD", "CC0-1.0",
                          "CDLA-Permissive-2.0", "BSL-1.0", "Unlicense",
                          "Unicode-3.0", "MPL-2.0"):
            for option in options:
                base = option.split(" WITH ")[0].strip()
                if base == candidate:
                    preferred = option
                    break
            if preferred:
                break
        if preferred is None:
            raise ValueError("Unsupported license expression: " + expression)
        chosen.append(preferred)
    return " AND ".join(chosen)


def collect_package_license_files(package_dir):
    found = []
    for base, dirs, files in os.walk(package_dir):
        depth = os.path.relpath(base, package_dir).count(os.sep)
        if depth > COPY_SCAN_DEPTH:
            dirs[:] = []
            continue
        dirs[:] = [name for name in dirs if name not in (".git", "target")]
        for name in files:
            if not is_license_file(name):
                continue
            path = os.path.join(base, name)
            rel = os.path.relpath(path, package_dir).replace(os.sep, "/")
            found.append((rel, lf(open(path, "rb").read())))
    return sorted(found)


def package_root(registry_src, name, version):
    direct = Path(registry_src) / ("%s-%s" % (name, version))
    if direct.is_dir():
        return direct
    matches = sorted(glob.glob(os.path.join(str(registry_src), "*",
                                            "%s-%s" % (name, version))))
    if len(matches) == 1 and os.path.isdir(matches[0]):
        return Path(matches[0])
    raise FileNotFoundError("Missing locked registry package: %s-%s" % (name, version))


def write_file(root, relpath, data):
    target = Path(root) / relpath
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(data)


def license_filename(basename, digest):
    safe = re.sub(r"[^A-Za-z0-9._-]+", "_", basename).strip("._")
    if not safe:
        safe = "LICENSE"
    if len(safe) > 48:
        safe = safe[:48]
    if not safe.lower().endswith(".txt"):
        safe += ".txt"
    return "LICENSES/%s-%s.txt" % (safe, digest[:12])


def build_bundle(repo, registry_src, tsv_path):
    rows = list(csv.DictReader(open(tsv_path, newline=""), delimiter="\t"))
    if len(rows) != ROW_COUNT:
        raise ValueError("Expected %d active packages, found %d" %
                         (ROW_COUNT, len(rows)))
    scopes = {}
    for row in rows:
        scopes[row["scope"]] = scopes.get(row["scope"], 0) + 1
    if scopes != EXPECTED_SCOPES:
        raise ValueError("Unexpected active package scopes: %r" % scopes)

    files = {}  # output relative path -> bytes

    # Load and deduplicate every license-ish file from the locked crates.
    package_license_hashes = {}
    package_meta = {}
    hash_sources = {}  # digest -> list of (package, original relpath, basename)
    for row in rows:
        name, version = row["name"], row["version"]
        key = "%s-%s" % (name, version)
        if row["source"] == "crates.io":
            pkg_dir = package_root(registry_src, name, version)
            cargo_toml = (pkg_dir / "Cargo.toml").read_bytes()
            authors = parse_authors(cargo_toml)
            found = collect_package_license_files(str(pkg_dir))
            entries = []
            for rel, data in found:
                digest = sha256(data)
                entries.append((rel, digest, len(data)))
                hash_sources.setdefault(digest, []).append(
                    (key, rel, os.path.basename(rel), data))
            package_license_hashes[key] = entries
            package_meta[key] = {
                "authors": authors,
                "path": pkg_dir,
            }
        else:
            package_license_hashes[key] = []
            package_meta[key] = {"authors": [], "path": None}

    # Deterministic, content-addressed names for each unique license text.
    hash_to_bundle = {}
    for digest in sorted(hash_sources):
        candidates = sorted(hash_sources[digest],
                            key=lambda item: (len(item[2]), item[2], item[0], item[1]))
        basename = candidates[0][2]
        relpath = license_filename(basename, digest)
        if relpath in files and files[relpath] != candidates[0][3]:
            relpath = "LICENSES/%s.txt" % digest
        if relpath in files:
            if files[relpath] != candidates[0][3]:
                raise ValueError("License filename collision: " + relpath)
        else:
            files[relpath] = candidates[0][3]
        hash_to_bundle[digest] = relpath

    canonical_apache = files[hash_to_bundle[sha256(lf(
        open(os.path.join(str(registry_src), "encoding_rs-0.8.44", "LICENSE-APACHE"), "rb").read()
    ))]]
    standard_texts = {
        "MIT": ("MIT License\n\nCopyright (c) {copyright}\n\n" + STANDARD_MIT_BODY).encode(),
        "Apache-2.0": canonical_apache,
        "Zlib": ("zlib License\n\n(C) {copyright}\n\n" + STANDARD_ZLIB_BODY).encode(),
    }
    for license_name, data in standard_texts.items():
        files["LICENSES/standard/%s.txt" % license_name] = data

    ## Repository license copies and vendor change statements.
    repo_copies = {
        "REPOSITORY/LICENSE": "LICENSE",
        "REPOSITORY/LICENSE-ExoPlayer-Apache-2.0":
            "third_party/smarttube-subtitles/LICENSE-ExoPlayer-Apache-2.0",
        "REPOSITORY/LICENSE-SmartTube-MIT":
            "third_party/smarttube-subtitles/LICENSE-SmartTube-MIT",
        "VENDOR/gpui-pre/LICENSE-APACHE": "vendor/gpui-pre/LICENSE-APACHE",
        "VENDOR/gpui-pre/PATCHES.md": "vendor/gpui-pre/PATCHES.md",
        "VENDOR/gpui-pre-apple/LICENSE-APACHE":
            "vendor/gpui-pre-apple/LICENSE-APACHE",
        "VENDOR/gpui-pre-apple/PATCHES.md":
            "vendor/gpui-pre-apple/PATCHES.md",
        "VENDOR/gpui-pre-apple/src/shaders.metal":
            "vendor/gpui-pre-apple/src/shaders.metal",
    }
    repo_blobs = {}
    for dest, source in repo_copies.items():
        data = lf(git_blob(repo, source))
        repo_blobs[source] = data
        files[dest] = data

    def registry_file(package, rel):
        meta = package_meta[package]
        return lf((meta["path"] / rel).read_bytes())

    ## Named notices for the components called out by the inventory review.
    files["NOTICES/LICENSE-LUCIDE"] = registry_file(
        "gpui-kit-assets-0.10.0", "LICENSE-LUCIDE")
    files["NOTICES/LICENSE-QUICKJS"] = registry_file(
        "rquickjs-sys-0.14.0", "quickjs/LICENSE")
    files["NOTICES/LICENSE-RUSQLITE-LIBSQLITE3-SYS"] = registry_file(
        "libsqlite3-sys-0.40.0", "LICENSE")
    files["NOTICES/LICENSE-RUSQLITE"] = registry_file(
        "rusqlite-0.43.0", "LICENSE")
    sqlite_header = registry_file("libsqlite3-sys-0.40.0", "sqlite3/sqlite3.h")
    header_lines = sqlite_header.split(b"\n")[:11]
    files["NOTICES/SQLITE-BLESSING.txt"] = (
        b"SQLite 3.54.1 (bundled as sqlite3/sqlite3.c and sqlite3/sqlite3.h in\n"
        b"libsqlite3-sys 0.40.0) public-domain dedication/blessing, copied from\n"
        b"the bundled sqlite3.h header:\n\n" + b"\n".join(header_lines) + b"\n")
    ring_files = {
        "NOTICES/RING/LICENSE": "LICENSE",
        "NOTICES/RING/LICENSE-BoringSSL": "LICENSE-BoringSSL",
        "NOTICES/RING/LICENSE-other-bits": "LICENSE-other-bits",
        "NOTICES/RING/LICENSE-fiat": "third_party/fiat/LICENSE",
        "NOTICES/RING/LICENSE-once_cell-APACHE":
            "src/polyfill/once_cell/LICENSE-APACHE",
        "NOTICES/RING/LICENSE-once_cell-MIT":
            "src/polyfill/once_cell/LICENSE-MIT",
    }
    for dest, rel in ring_files.items():
        files[dest] = registry_file("ring-0.17.14", rel)

    # Corresponding source for the runtime MPL-2.0 component option-ext 0.2.0.
    for rel in ("Cargo.toml", "Cargo.toml.orig", "LICENSE.txt", "README.md",
                ".cargo_vcs_info.json", "src/lib.rs", "src/impl.rs"):
        files["SOURCE/option-ext-0.2.0/" + rel] = registry_file(
            "option-ext-0.2.0", rel)

    gpui_pre_repo = "https://github.com/zed-industries/zed"
    files["NOTICES/GPUI-ATTRIBUTION.txt"] = (
        "GPUI / GPUI Apple attribution and change statement\n"
        "===================================================\n\n"
        "The Intel macOS executable includes the modified vendored crates:\n"
        "  * vendor/gpui-pre 0.3.12 (copy of crates.io gpui-pre 0.3.12, Zed's\n"
        "    gpui crate snapshot at zed-rev d2a4fb6ded7c470be25d1541281da3882495b65b)\n"
        "  * vendor/gpui-pre-apple 0.3.12 (copy of crates.io gpui-pre-apple 0.3.12,\n"
        "    Zed's gpui_apple crate snapshot at the same zed-rev), with the\n"
        "    runtime_shaders feature enabled\n\n"
        "Copyright 2022 - 2025 Zed Industries, Inc. Both crates are licensed\n"
        "under the Apache License, Version 2.0. The full license text and the\n"
        "complete local modification/change statements are included verbatim at:\n"
        "  VENDOR/gpui-pre/LICENSE-APACHE\n"
        "  VENDOR/gpui-pre/PATCHES.md\n"
        "  VENDOR/gpui-pre-apple/LICENSE-APACHE\n"
        "  VENDOR/gpui-pre-apple/PATCHES.md\n\n"
        "Changes in gpui-pre include gestures/elements/image cache fixes, touch\n"
        "axis switching, RTL line wrapping, Windows GPU-resident playback and\n"
        "macOS IOCCore/Metal image composition as documented in PATCHES.md.\n"
        "Changes in gpui-pre-apple include the Stream Tube IOSurface/Metal video\n"
        "composition patch documented in its PATCHES.md; its modified\n"
        "src/shaders.metal source embedded through runtime_shaders is included at\n"
        "VENDOR/gpui-pre-apple/src/shaders.metal.\n\n"
        "The unmodified source of both vendored crates (including the active\n"
        "modified files and PATCHES.md) is available in the RustTube repository\n"
        "at the exact source revision recorded in Contents/Resources/SOURCE_SHA.\n"
        "Upstream provenance: %s and https://crates.io/crates/gpui-pre\n"
        "and https://crates.io/crates/gpui-pre-apple.\n" % gpui_pre_repo
    ).encode()

    # Per-crate component mapping, selected license choice, and standard
    # notice files for packages whose published crate has no license file.
    component_rows = []
    for row in rows:
        name, version = row["name"], row["version"]
        key = "%s-%s" % (name, version)
        expression = row["license"]
        choice = selected_license(expression)
        meta = package_meta[key]
        authors = meta["authors"]
        license_paths = []
        if row["source"] == "crates.io":
            for rel, digest, size in package_license_hashes[key]:
                relpath = hash_to_bundle[digest]
                if relpath not in license_paths:
                    license_paths.append(relpath)
            if not package_license_hashes[key]:
                needed = [part.strip() for part in choice.split(" AND ")]
                for license_name in needed:
                    if license_name not in standard_texts:
                        raise ValueError("Missing standard text for %s (%s)" %
                                         (license_name, key))
                copyright_holder = "; ".join(authors) if authors else (
                    row["repository"] or ("%s %s contributors" % (name, version)))
                notice = (
                    "Package: %s %s\n"
                    "License expression (Cargo.toml): %s\n"
                    "Selected license option: %s\n"
                    "Authors/copyright attribution: %s\n"
                    "Upstream/repository: %s\n"
                    "Locked source: crates.io checksum %s\n\n"
                    "The locked crate package did not include a separate license file.\n"
                    "The standard license text(s) for the selected option follow.\n\n" %
                    (name, version, expression, choice, copyright_holder,
                     row["repository"] or "(not declared in crate metadata)",
                     row["checksum"])
                ).encode()
                for license_name in needed:
                    notice += (b"\n--- %s ---\n\n" % license_name.encode())
                    text = standard_texts[license_name]
                    text = text.replace(b"{copyright}",
                                        copyright_holder.encode("utf-8"))
                    notice += text
                    if not text.endswith(b"\n"):
                        notice += b"\n"
                std_rel = "LICENSES/standard/%s-%s.txt" % (name, version)
                files[std_rel] = notice
                license_paths.append(std_rel)
            source_availability = (
                "Locked crates.io package %s %s (checksum %s); source archive "
                "https://crates.io/api/v1/crates/%s/%s/download" %
                (name, version, row["checksum"], name, version))
            if key == "option-ext-0.2.0":
                source_availability += (
                    "; actual corresponding source included at "
                    "SOURCE/option-ext-0.2.0/ in this notice bundle and at "
                    "https://github.com/soc/option-ext (unchanged MPL-2.0 source)")
            if row["scope"] != "runtime":
                source_availability += (
                    "; %s-only component, not distributed as runtime code in the app archive" %
                    row["scope"])
            component_rows.append([
                "crate", name, version, row["scope"], expression, choice,
                ";".join(sorted(set(license_paths))),
                "",
                source_availability,
                row["repository"], row["source"], row["checksum"],
                row["active_features"], "; ".join(authors),
                "Published crate license files included verbatim."
                if package_license_hashes[key] else
                "Published crate has no separate license file; standard text and attribution generated from locked metadata.",
            ])
        else:
            # Repository path packages: rusttube, gpui-pre, gpui-pre-apple.
            if name == "rusttube":
                license_files = "REPOSITORY/LICENSE"
                notice_files = "REPOSITORY/LICENSE-ExoPlayer-Apache-2.0;REPOSITORY/LICENSE-SmartTube-MIT"
                notes = "Root RustTube repository under its MIT LICENSE; SmartTube/ExoPlayer notice texts are also copied into the bundle and shipped separately at Resources/."
                availability = "Repository source revision recorded in Contents/Resources/SOURCE_SHA; path package in this repository."
            elif name == "gpui-pre":
                license_files = "VENDOR/gpui-pre/LICENSE-APACHE"
                notice_files = "VENDOR/gpui-pre/PATCHES.md;NOTICES/GPUI-ATTRIBUTION.txt"
                notes = "Modified vendored copy of crates.io gpui-pre 0.3.12 (Zed gpui); change statement included."
                availability = "Repository vendor/gpui-pre at exact source revision (including modified files and PATCHES.md); upstream https://github.com/zed-industries/zed."
            elif name == "gpui-pre-apple":
                license_files = "VENDOR/gpui-pre-apple/LICENSE-APACHE"
                notice_files = "VENDOR/gpui-pre-apple/PATCHES.md;NOTICES/GPUI-ATTRIBUTION.txt;VENDOR/gpui-pre-apple/src/shaders.metal"
                notes = "Modified vendored copy of crates.io gpui-pre-apple 0.3.12 (Zed gpui_apple), runtime_shaders enabled; change statement and embedded shader source included."
                availability = "Repository vendor/gpui-pre-apple at exact source revision (including modified files and PATCHES.md); upstream https://github.com/zed-industries/zed."
            else:
                raise ValueError("Unhandled repository path package: " + key)
            component_rows.append([
                "vendor" if name.startswith("gpui-pre") else "repository",
                name, version, row["scope"], expression, expression,
                license_files, notice_files, availability,
                row["repository"], row["source"], row["checksum"],
                row["active_features"], "; ".join(authors), notes,
            ])

    # Extra component/asset inventory rows documenting embedded and excluded
    # material. Hashes are from the exact repository blobs at HEAD.
    asset_files = {
        "assets/brand/rusttube-dark.png", "assets/brand/rusttube-light.png",
        "assets/brand/rusttube.png", "assets/logo.png", "assets/logo.svg",
        "packaging/macos/rusttube.icns",
    }
    for asset in sorted(asset_files):
        data = git_blob(repo, asset)
        row = [
            "asset", asset, "", "embedded-asset",
            "Repository MIT LICENSE context; no separate asset license found",
            "Repository MIT context; owner rights/authorship confirmation required",
            "REPOSITORY/LICENSE", "", "Repository path %s at exact source revision" % asset,
            "", "repository", sha256(data), "", "",
            "Embedded in executable or shipped as Resources/rusttube.icns (derived from assets/logo.png); owner must confirm asset authorship/rights and attribution before publication approval.",
        ]
        component_rows.append(row)
    for name, source in (
        ("inline-extra-svg-paths", "src/assets.rs"),
        ("localization-json", "src/i18n/locales/*.json"),
    ):
        component_rows.append([
            "asset", name, "", "embedded-asset",
            "Repository MIT LICENSE context; no separate third-party license found",
            "Repository MIT context; owner review item", "REPOSITORY/LICENSE", "",
            "Repository path %s at exact source revision" % source, "", "repository",
            "", "", "",
            "Embedded in executable from repository source; owner review item for provenance/rights.",
        ])
    extra_components = [
        ["native", "SQLite", "3.54.1", "runtime", "Public Domain (SQLite blessing)",
         "Public Domain blessing", "NOTICES/SQLITE-BLESSING.txt;NOTICES/LICENSE-RUSQLITE-LIBSQLITE3-SYS",
         "", "libsqlite3-sys 0.40.0 bundled sqlite3/sqlite3.c and sqlite3/sqlite3.h",
         "https://www.sqlite.org/", "crates.io bundled", "", "bundled",
         "", "Statically compiled into the executable; SQLite public-domain blessing and libsqlite3-sys MIT notice included."],
        ["native", "QuickJS", "bundled with rquickjs-sys 0.14.0", "runtime", "MIT",
         "MIT", "NOTICES/LICENSE-QUICKJS", "", "rquickjs-sys 0.14.0 bundled quickjs/*.c",
         "https://bellard.org/quickjs/", "crates.io bundled", "", "bundled",
         "Fabrice Bellard; Charlie Gordon; Ben Noordhuis; Saul Ibarra Corretge",
         "Statically compiled into the executable; QuickJS MIT notice included."],
        ["native", "Lucide icons", "1.43.0", "runtime", "ISC",
         "ISC", "NOTICES/LICENSE-LUCIDE", "", "gpui-kit-assets 0.10.0 assets/icons/*.svg (1818 Lucide + 12 GPUI Kit icons embedded)",
         "https://lucide.dev/", "crates.io bundled", "d57793fa27a720cf487249940c8d68544c7a0d2ed2a046baad65012a902536ed",
         "embedded", "Lucide Icons and Contributors",
         "Embedded SVG catalog in executable; Lucide ISC notice and gpui-kit Apache-2.0 obligations included."],
        ["native", "ring crypto C/assembly", "0.17.14", "runtime", "Apache-2.0 AND ISC",
         "Apache-2.0 AND ISC", ";".join(sorted(ring_files)),
         "", "ring 0.17.14 BoringSSL-derived code, fiat-crypto, once_cell polyfill (built with cc)",
         "https://github.com/briansmith/ring", "crates.io bundled", "", "bundled",
         "Brian Smith and contributors; BoringSSL/fiat-crypto/once_cell notices included",
         "Statically compiled into executable; ring LICENSE, LICENSE-BoringSSL, LICENSE-other-bits, fiat and once_cell notices included."],
        ["excluded", "IINA / libmpv / mpv / FFmpeg / Vulkan / MoltenVK", "", "excluded",
         "Not redistributed", "Excluded", "", "", "Not present in the app archive; libmpv is discovered from a separate local installation at runtime",
         "", "", "", "", "",
         "Explicitly excluded from the Intel Dev archive; no compliance claim is made for that separate stack."],
    ]
    component_rows.extend(extra_components)

    # License index for every bundle license file.
    index_rows = []
    original_by_path = {}
    for digest, sources in hash_sources.items():
        relpath = hash_to_bundle[digest]
        original_by_path[relpath] = ";".join(
            "%s:%s" % (key, rel) for key, rel, _, _ in sorted(sources))
    for path in sorted(k for k in files if k.startswith("LICENSES/")):
        data = files[path]
        index_rows.append([path, str(len(data)), sha256(data),
                           original_by_path.get(path, "generated standard text/notice")])
    index_rows.sort()
    files["LICENSES-INDEX.tsv"] = (
        "bundle_path\tbytes\tsha256\tsource_files\n" +
        "".join("\t".join(row) + "\n" for row in index_rows)
    ).encode()

    component_header = [
        "component_type", "name", "version", "scope", "license_expression",
        "license_choice", "license_files", "notice_files", "source_availability",
        "repository", "source", "checksum", "active_features", "authors", "notes",
    ]
    files["COMPONENTS.tsv"] = (
        "\t".join(component_header) + "\n" +
        "".join("\t".join(row) + "\n" for row in component_rows)
    ).encode()

    ## Human-readable master notice document.
    lines = [
        "RustTube Intel Dev third-party notices, licenses and source availability",
        "==========================================================================",
        "",
        "This bundle is part of the RustTube application archive under",
        "RustTube.app/Contents/Resources/THIRD-PARTY-NOTICES/. It is generated",
        "from the exact locked Cargo dependency inventory (444 active packages:",
        "375 runtime, 30 proc-macro, 39 build) and repository source revision",
        "recorded in Contents/Resources/SOURCE_SHA. It is distributed as a whole:",
        "COMPONENTS.tsv maps every active package, vendored component, native",
        "embedded input and embedded asset to applicable license files and source",
        "availability; LICENSES/ contains verbatim license texts and per-package",
        "standard notices; VENDOR/ contains the modified vendored GPUI files and",
        "change statements; NOTICES/ contains named notices for prominent embedded",
        "components; SOURCE/option-ext-0.2.0/ contains the complete corresponding",
        "source for the runtime MPL-2.0 component.",
        "",
        "Selected license options",
        "------------------------",
        "Where a dependency offers alternative licenses, COMPONENTS.tsv records",
        "the selected option (preferring MIT, then Apache-2.0, then the other",
        "permissive options) and the bundle still includes all license files",
        "present in the locked crate package. Build-only and proc-macro crates are",
        "listed for complete locked-inventory coverage; they are not distributed",
        "as runtime code in the app archive.",
        "",
        "Prominent component notices and obligations",
        "-------------------------------------------",
        "RustTube repository: MIT LICENSE (Resources/LICENSE and REPOSITORY/LICENSE).",
        "SmartTube subtitles: MIT notice (Resources/LICENSE-SmartTube-MIT).",
        "ExoPlayer: Apache-2.0 notice (Resources/LICENSE-ExoPlayer-Apache-2.0).",
        "",
        "GPUI / GPUI Apple (modified vendored Apache-2.0): vendor/gpui-pre and",
        "vendor/gpui-pre-apple are copies of crates.io gpui-pre / gpui-pre-apple",
        "0.3.12 (Zed gpui/gpui_apple snapshot zed-rev d2a4fb6...), Copyright",
        "2022-2025 Zed Industries, Inc., Apache-2.0. Local modifications are",
        "stated in VENDOR/gpui-pre/PATCHES.md and",
        "VENDOR/gpui-pre-apple/PATCHES.md; full Apache-2.0 license copies and the",
        "modified embedded shader source are included. See NOTICES/GPUI-ATTRIBUTION.txt.",
        "GPUI Kit packages (gpui-kit, gpui-kit-assets, gpui-base, gpui-component,",
        "gpui-component-macros) are Apache-2.0; GPUI Kit base/component LICENSE-APACHE",
        "texts include Longbridge copyright notices and are included verbatim in",
        "LICENSES/ (packages without a crate-level license file have a generated",
        "standard Apache-2.0 notice credited to their repository).",
        "",
        "Lucide icons (ISC): Copyright (c) 2026 Lucide Icons and Contributors;",
        "Lucide 1.43.0 (1,818 icons) and 12 GPUI Kit icons are embedded from",
        "gpui-kit-assets 0.10.0. Full ISC text: NOTICES/LICENSE-LUCIDE.",
        "",
        "QuickJS (MIT): Copyright (c) 2017-2026 Fabrice Bellard; 2017-2024 Charlie",
        "Gordon; 2023-2026 Ben Noordhuis; 2023-2026 Saul Ibarra Corretge. Full",
        "MIT text: NOTICES/LICENSE-QUICKJS. rquickjs/rquickjs-core/rquickjs-sys",
        "MIT notices are included in LICENSES/.",
        "",
        "SQLite 3.54.1 (public-domain blessing): statically compiled via",
        "rusqlite 0.43.0 / libsqlite3-sys 0.40.0 bundled feature. The exact",
        "sqlite3.h dedication/blessing is in NOTICES/SQLITE-BLESSING.txt; the",
        "rusqlite/libsqlite3-sys MIT notices are in NOTICES/LICENSE-RUSQLITE and",
        "NOTICES/LICENSE-RUSQLITE-LIBSQLITE3-SYS and LICENSES/.",
        "",
        "ring 0.17.14 (Apache-2.0 AND ISC): includes BoringSSL-derived code,",
        "fiat-crypto and the once_cell polyfill. All license texts are included",
        "verbatim under NOTICES/RING/ (LICENSE, LICENSE-BoringSSL,",
        "LICENSE-other-bits, LICENSE-fiat, LICENSE-once_cell-APACHE and",
        "LICENSE-once_cell-MIT) and in LICENSES/.",
        "",
        "Unicode-3.0 / ICU4X: all 22 Unicode-3.0 ICU4X crates plus unicode-ident",
        "and unicode-properties include the Unicode License V3 text (LICENSES/",
        "LICENSE-UNICODE-*.txt) and their MIT/Apache notices. encoding_rs",
        "includes its BSD-3-Clause/WHATWG COPYRIGHT notice. webpki-roots includes",
        "its CDLA-Permissive-2.0 license. rustix includes the Apache-2.0 WITH",
        "LLVM-exception text. Zlib, 0BSD, CC0-1.0, Boost, Unlicense/dual options",
        "and all other active crate license texts are included in LICENSES/ and",
        "mapped per package in COMPONENTS.tsv.",
        "",
        "option-ext 0.2.0 (MPL-2.0, runtime): the MPL-2.0 license text is",
        "included in LICENSES/ and SOURCE/option-ext-0.2.0/LICENSE.txt; the complete corresponding source",
        "code of the locked option-ext 0.2.0 crate (Cargo.toml, Cargo.toml.orig,",
        "README.md, LICENSE.txt, .cargo_vcs_info.json, src/lib.rs, src/impl.rs)",
        "is distributed unchanged in SOURCE/option-ext-0.2.0/. Source is also",
        "available from https://crates.io/api/v1/crates/option-ext/0.2.0/download",
        "and https://github.com/soc/option-ext; the included source removes any",
        "written-offer ambiguity. option-ext was not modified. cbindgen 0.28.0 is",
        "MPL-2.0 but build-only and not distributed in the app archive; its",
        "license text is still included in LICENSES/.",
        "",
        "Embedded repository assets and owner review item",
        "------------------------------------------------",
        "The executable embeds repository brand/logo rasters (assets/brand/*.png,",
        "assets/logo.png), assets/logo.svg, inline extra SVG paths in src/assets.rs,",
        "localization JSON in src/i18n/locales/*.json, and the modified Metal",
        "shader vendor/gpui-pre-apple/src/shaders.metal. The app archive also",
        "ships packaging/macos/rusttube.icns derived from assets/logo.png. These",
        "are repository assets under the root MIT LICENSE; no separate third-party",
        "asset license or attribution file was found in the repository. The owner",
        "must confirm authorship/rights and any desired attribution for these",
        "assets during redistribution review; this bundle records the factual",
        "provenance and does not fabricate a separate asset license.",
        "",
        "Excluded components",
        "-------------------",
        "IINA, libmpv, mpv, FFmpeg, Vulkan and MoltenVK are not present in this",
        "app archive (no bundled libraries, load commands or archive members);",
        "playback uses a separately installed local libmpv at runtime. This notice",
        "bundle makes no compliance claim for that separate stack. Fonts are not",
        "redistributed (no font data is embedded or archived); yt-dlp/ejs solver",
        "scripts are not embedded and are fetched externally at runtime.",
        "",
        "Source availability",
        "-------------------",
        "Every crates.io component is identified by name, version, active",
        "features, repository and locked Cargo.lock checksum in COMPONENTS.tsv,",
        "with its source archive URL in the form",
        "https://crates.io/api/v1/crates/<name>/<version>/download. Modified",
        "vendored GPUI/GPUI Apple source and change statements are in this",
        "repository at the exact source revision; the MPL option-ext source is",
        "included in SOURCE/option-ext-0.2.0/.",
        "",
        "Review and verification",
        "-----------------------",
        "MANIFEST.tsv lists the exact byte length and SHA-256 of every payload",
        "file in this bundle. build-intel.sh copies the checked-in bundle into",
        "the app; publish-dev.py verifies every bundle file against the exact Git",
        "source revision; update-dev.rb and deploy-bigsur-remote.sh verify the",
        "archive manifest, member allowlist and notice file hashes. This bundle",
        "is not a legal opinion or owner approval; publication still requires the",
        "owner's review and approval of the exact new archive hash.",
    ]
    files["THIRD-PARTY-NOTICES.txt"] = ("\n".join(lines) + "\n").encode()

    # Manifest lists every payload file except itself, sorted by path.
    manifest_lines = ["path\tbytes\tsha256\n"]
    for path in sorted(files):
        data = files[path]
        if "\t" in path or "\n" in path or path.startswith("/") or ".." in path.split("/"):
            raise ValueError("Unsafe bundle path: " + path)
        manifest_lines.append("%s\t%d\t%s\n" % (path, len(data), sha256(data)))
    files["MANIFEST.tsv"] = "".join(manifest_lines).encode()
    return files


def compare_trees(expected, actual):
    expected_paths = set(expected)
    actual_paths = set()
    if actual.is_dir():
        for path in actual.rglob("*"):
            if path.is_file():
                actual_paths.add(path.relative_to(actual).as_posix())
    errors = []
    for path in sorted(expected_paths - actual_paths):
        errors.append("missing: " + path)
    for path in sorted(actual_paths - expected_paths):
        errors.append("unexpected: " + path)
    for path in sorted(expected_paths & actual_paths):
        if (actual / path).read_bytes() != expected[path]:
            errors.append("content mismatch: " + path)
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--registry-src", type=Path, default=None,
                        help="Cargo registry src directory or extracted license registry mirror")
    parser.add_argument("--crates-tsv", type=Path, default=None)
    parser.add_argument("--check", action="store_true",
                        help="verify checked-in third_party/notices matches generated output")
    args = parser.parse_args()
    repo = args.repo_root.resolve()
    tsv = args.crates_tsv or (repo / "docs/experimental/macos-intel-dev-redistribution-166-crates.tsv")
    registry = args.registry_src
    if registry is None:
        matches = glob.glob(os.path.expanduser("~/.cargo/registry/src/*"))
        if not matches:
            parser.error("--registry-src not supplied and no Cargo registry src found")
        registry = Path(matches[0])
    files = build_bundle(repo, registry, tsv)
    target = repo / "third_party/notices"
    if args.check:
        errors = compare_trees(files, target)
        if errors:
            print("Notice bundle check failed:", file=sys.stderr)
            for error in errors[:40]:
                print("  " + error, file=sys.stderr)
            if len(errors) > 40:
                print("  ... and %d more" % (len(errors) - 40), file=sys.stderr)
            return 1
        print("Notice bundle check OK: %d payload files + MANIFEST.tsv" % (len(files) - 1))
        return 0
    if target.exists():
        shutil.rmtree(target)
    target.mkdir(parents=True)
    for relpath, data in sorted(files.items()):
        write_file(target, relpath, data)
    print("Generated %s: %d payload files + MANIFEST.tsv" % (target, len(files) - 1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
