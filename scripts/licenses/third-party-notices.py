#!/usr/bin/env python3
"""Write THIRD-PARTY-NOTICES.txt for the crates built into the Windows binaries.

    python3 scripts/licenses/third-party-notices.py

Walks the normal (non-build, non-dev) dependencies of the zipline package for
x86_64-pc-windows-msvc, skips proc-macro crates, which run only at compile
time, and copies each crate's licence files from the Cargo registry. Identical
texts (ignoring whitespace) are printed once with every crate that ships them. Run it again after
changing Cargo.lock; CI fails when the file is stale.
"""
import hashlib
import json
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "THIRD-PARTY-NOTICES.txt"
TARGET = "x86_64-pc-windows-msvc"
LICENSE_FILE = re.compile(r"^(licen[cs]e|copying|unlicense|notice)", re.IGNORECASE)

HEADER = """\
Third-party notices
===================

Zipline is licensed under the Apache License 2.0; see LICENSE. The Windows
programs zipline.exe and zipline-tray.exe statically link the Rust crates
listed below. Each crate's licence and copyright notices follow, as the crate
publishes them. Where a crate offers a choice of licences, all of its licence
texts are reproduced.

Not included in the installer
-----------------------------

The setup wizard downloads these files on first use, directly from the
servers of their distributor, Alpha Cephei; the installer does not contain
them. The runtime archive holds no licence files, so their licences are named
here.

- Vosk API 0.3.45 Windows runtime, vosk-win64-0.3.45.zip, from
  https://github.com/alphacep/vosk-api/releases/tag/v0.3.45:
  - libvosk.dll: Vosk API, Apache License 2.0
    (https://github.com/alphacep/vosk-api/blob/master/COPYING).
  - libstdc++-6.dll and libgcc_s_seh-1.dll: the GCC C++ and support runtime
    libraries, GNU General Public License version 3 with the GCC Runtime
    Library Exception version 3.1
    (https://www.gnu.org/licenses/gpl-3.0.txt,
    https://www.gnu.org/licenses/gcc-exception-3.1.html). The source is
    available from https://gcc.gnu.org/.
  - libwinpthread-1.dll: mingw-w64 winpthreads, MIT licence with parts under
    a BSD 3-clause licence (Lockless Inc.)
    (https://github.com/mingw-w64/mingw-w64/blob/master/mingw-w64-libraries/winpthreads/COPYING).
- vosk-model-small-en-us-0.15, from https://alphacephei.com/vosk/models,
  Apache License 2.0.

The installer and uninstaller are built with Inno Setup
(https://jrsoftware.org/isinfo.php), Copyright (C) 1997-2026 Jordan Russell,
portions Copyright (C) 2000-2026 Martijn Laan.

Rust crates
-----------

"""


def shipped_packages():
    metadata = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET],
            cwd=ROOT,
        )
    )
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    root = metadata["resolve"]["root"]
    seen, stack = set(), [root]
    while stack:
        node = stack.pop()
        if node in seen:
            continue
        seen.add(node)
        for dep in nodes[node]["deps"]:
            package = packages[dep["pkg"]]
            normal = any(kind["kind"] is None for kind in dep["dep_kinds"])
            proc_macro = any("proc-macro" in t["kind"] for t in package["targets"])
            if normal and not proc_macro:
                stack.append(dep["pkg"])
    seen.discard(root)
    return sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"]))


def license_files(package):
    directory = Path(package["manifest_path"]).parent
    files = sorted(p for p in directory.iterdir() if p.is_file() and LICENSE_FILE.match(p.name))
    if package["name"] == "ring":
        files += sorted((directory / "src" / "polyfill" / "once_cell").glob("LICENSE-*"))
    if not files:
        raise SystemExit(f"{package['name']} {package['version']} ships no licence file")
    return files


def main():
    packages = shipped_packages()
    texts, owners, order = {}, {}, []
    lines = [HEADER]
    for package in packages:
        lines.append(f"- {package['name']} {package['version']} ({package['license']})\n")
        for path in license_files(package):
            text = path.read_text(encoding="utf-8").replace("\r\n", "\n").strip() + "\n"
            digest = hashlib.sha256(" ".join(text.split()).encode()).hexdigest()
            if digest not in texts:
                texts[digest] = text
                owners[digest] = []
                order.append(digest)
            label = f"{package['name']} {package['version']}"
            if label not in owners[digest]:
                owners[digest].append(label)
    for digest in order:
        lines.append("\n" + "-" * 78 + "\n\n")
        lines.append("Used by: " + ", ".join(owners[digest]) + "\n\n")
        lines.append(texts[digest])
    OUT.write_text("".join(lines), encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
