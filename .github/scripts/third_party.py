"""Writes the list of all libraries inside the released files with their licences."""

import json
import pathlib
import subprocess
import sys

TARGETS = ("x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc")
RUNTIME = """Windows App SDK runtime (WinUI 3)
Copyright (c) Microsoft Corporation. Distributed under the Microsoft Software License Terms for the Windows App SDK:
https://github.com/microsoft/WindowsAppSDK/blob/main/LICENSE and https://aka.ms/windowsappsdk
"""


def used(target: str) -> dict:
    data = json.loads(subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
        check=True, capture_output=True,
    ).stdout)
    packages = {p["id"]: p for p in data["packages"]}
    nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
    todo = [i for i, p in packages.items() if p["name"] in ("me-scan", "setup")]
    found = {}
    while todo:
        i = todo.pop()
        if i in found:
            continue
        found[i] = packages[i]
        # Only what becomes part of the program, neither build tools nor test helpers
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    return found


def main() -> int:
    packages = {}
    for target in TARGETS:
        packages |= used(target)
    listed = sorted((p for p in packages.values() if p["source"] or "vendor" in p["manifest_path"]),
                    key=lambda p: (p["name"], p["version"]))
    line = "=" * 80
    parts = ["Me.Scan contains the following software. Thanks to everyone who works on it.\n", RUNTIME]
    for p in listed:
        folder = pathlib.Path(p["manifest_path"]).parent
        texts = [f.read_text("utf-8", "replace").strip() for f in sorted(folder.iterdir())
                 if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT"))]
        parts.append(f"{p['name']} {p['version']}\nLicence: {p['license'] or 'see below'}\n"
                     f"{p['repository'] or ''}\n\n" + "\n\n".join(texts) + "\n")
    pathlib.Path(sys.argv[1]).write_text(f"\n{line}\n\n".join(parts), "utf-8", newline="\n")
    print(f"{len(listed)} libraries")
    return 0


if __name__ == "__main__":
    sys.exit(main())
