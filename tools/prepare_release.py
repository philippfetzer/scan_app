"""Creates update.json, SHA256SUMS.txt and the text of the release page for the installers in a folder."""

import datetime
import hashlib
import json
import pathlib
import re
import sys

PAGE = """{overview}

## Download

| Your PC | File |
|---|---|
| Intel or AMD (most PCs) | `MeScan-{v}-x64-setup.exe` |
| Snapdragon or another ARM64 processor | `MeScan-{v}-arm64-setup.exe` |

Requires Windows 11 and an Epson ET-2950 in the same network.

The installers do not have a Windows certificate yet, so SmartScreen warns about an unknown publisher. Choose **More info → Run anyway**. You can compare the file with `SHA256SUMS.txt` first. Later versions are offered inside the app, which checks their signature before installing.

{changes}

Me.Scan is an independent project, not made, endorsed or supported by Epson.
"""


def main() -> int:
    folder, version = pathlib.Path(sys.argv[1]), sys.argv[2]
    log = pathlib.Path("CHANGELOG.md").read_text("utf-8")
    part = re.search(rf"^## \[{re.escape(version)}\] - (\S+)\n(.*?)(?=^## |^\[Unreleased\]:|\Z)", log, re.M | re.S)
    if not part:
        sys.exit(f"CHANGELOG.md has no section with a date for {version}")
    # Noon, so that it is the same day in almost every time zone
    day = datetime.datetime.fromisoformat(part.group(1)).replace(hour=12, tzinfo=datetime.timezone.utc)
    if abs(datetime.datetime.now(datetime.timezone.utc) - day) > datetime.timedelta(days=3):
        sys.exit(f"The date of {version} in CHANGELOG.md is not the one of today")
    files = {}
    for platform in ("x64", "arm64"):
        path = folder / f"MeScan-{version}-{platform}-setup.exe"
        data = path.read_bytes()
        files[platform] = {"name": path.name, "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
    manifest = {"version": version, "released": int(day.timestamp()) * 1000, "files": files}
    (folder / "update.json").write_text(json.dumps(manifest, indent=1), "utf-8", newline="\n")
    names = [f["name"] for f in files.values()] + ["update.json", "THIRD-PARTY.txt"]
    sums = [f"{hashlib.sha256((folder / n).read_bytes()).hexdigest()}  {n}\n" for n in names]
    (folder / "SHA256SUMS.txt").write_text("".join(sums), "utf-8", newline="\n")
    overview, _, changes = part.group(2).strip().partition("\n### ")
    page = PAGE.format(v=version, overview=overview.strip(), changes=("### " + changes).replace("### ", "## "))
    pathlib.Path(sys.argv[3]).write_text(page, "utf-8", newline="\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
