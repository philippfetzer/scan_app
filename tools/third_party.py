"""Writes the list of all libraries inside the released files with their licences. Every text appears only once."""

import html.parser
import json
import pathlib
import subprocess
import sys

TARGETS = ("x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc")
# This crate comes without a licence text. Its sister from the same repository has it.
SAME_REPOSITORY = {"alloc-stdlib": "alloc-no-stdlib"}
RUNTIME = """Windows App SDK runtime (WinUI 3)
Copyright (c) Microsoft Corporation. Distributed under the Microsoft Software License Terms for the Windows App SDK:
https://github.com/microsoft/WindowsAppSDK/blob/main/LICENSE and https://aka.ms/windowsappsdk
"""
LINE = "=" * 80


def run(*command: str) -> str:
    return subprocess.run(command, check=True, capture_output=True, encoding="utf-8").stdout


class Numbered:
    """All licence texts. Many libraries share the same one."""

    def __init__(self):
        self.all = {}

    def number(self, text: str) -> int:
        text = "\n".join(line.rstrip() for line in text.strip().splitlines())
        return self.all.setdefault(text, len(self.all) + 1)


class Page(html.parser.HTMLParser):
    """Turns a page into plain text and its licence texts into numbers."""

    def __init__(self, numbered: Numbered):
        super().__init__()
        self.numbered, self.parts, self.exact = numbered, [], None

    def handle_starttag(self, tag, attrs):
        if tag == "pre":
            self.exact = ""
        elif tag in ("p", "div", "h1", "h2", "h3", "h4", "li", "summary"):
            self.parts.append("\n")

    def handle_endtag(self, tag):
        if tag == "pre":
            self.parts.append(f"text {self.numbered.number(self.exact)}\n")
            self.exact = None

    def handle_data(self, data):
        if self.exact is not None:
            self.exact += data
        elif data.strip():
            self.parts.append(" ".join(data.split()) + " ")

    def result(self) -> str:
        return "\n".join(line.strip() for line in "".join(self.parts).splitlines() if line.strip())


def used(target: str) -> dict:
    data = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target))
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


def texts(package: dict) -> list:
    folder = pathlib.Path(package["manifest_path"]).parent
    return [f.read_text("utf-8", "replace").strip() for f in sorted(folder.iterdir())
            if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT"))]


def standard_library(numbered: Numbered) -> str:
    root = pathlib.Path(run("rustc", "--print", "sysroot").strip())
    page = Page(numbered)
    page.feed((root / "share/doc/rust/COPYRIGHT-library.html").read_text("utf-8"))
    return page.result()


def main() -> int:
    packages = {}
    for target in TARGETS:
        packages |= used(target)
    listed = sorted((p for p in packages.values() if p["source"] or "vendor" in p["manifest_path"]),
                    key=lambda p: (p["name"], p["version"]))
    by_name = {p["name"]: p for p in listed}
    numbered, entries, missing = Numbered(), [], []
    for p in listed:
        found = [t for t in texts(p) or texts(by_name.get(SAME_REPOSITORY.get(p["name"]), p)) if t]
        if not found:
            missing.append(p["name"])
        own = ", ".join(str(numbered.number(t)) for t in found)
        entries.append(f"{p['name']} {p['version']}\nLicence: {p['license'] or 'see text'}, text {own}\n"
                       f"{p['repository'] or ''}\n")
    if missing:
        sys.exit("No licence text for " + ", ".join(missing))
    before = len(numbered.all)
    library = standard_library(numbered)
    if len(numbered.all) - before < 5 or "The Rust Project Developers" not in library:
        sys.exit("The notices of the Rust standard library look different than expected")
    parts = ["Me.Scan contains the following software. Thanks to everyone who works on it.\n"
             "The numbered licence texts are at the end.\n", RUNTIME, "\n".join(entries), library + "\n"]
    parts += [f"Text {n}\n\n{text}\n" for text, n in numbered.all.items()]
    pathlib.Path(sys.argv[1]).write_text(f"\n{LINE}\n\n".join(parts), "utf-8", newline="\n")
    print(f"{len(listed)} libraries, {len(numbered.all)} different texts")
    return 0


if __name__ == "__main__":
    sys.exit(main())
