"""Looks for private data, secrets, large files and German leftovers in all files that Git would track."""

import ipaddress
import re
import subprocess
import sys

TEST_DATA = "crates/printer/tests/data/"
MAX_SIZE = 512 * 1024
# Reserved for documentation, loopback, multicast: these can never point to someone's device
HARMLESS = [ipaddress.ip_network(n) for n in (
    "0.0.0.0/8", "127.0.0.0/8", "192.0.2.0/24", "198.51.100.0/24", "203.0.113.0/24", "224.0.0.0/4", "255.255.255.255/32",
)]
# Invented address used by the test data
INVENTED = "192.168.0.50"
RULES = {
    "Windows user folder": re.compile(rb"[A-Za-z]:[\\/]+Users[\\/]+\w", re.I),
    "e-mail address": re.compile(rb"\b[\w.+-]+@(?!users\.noreply\.github\.com)[\w-]+\.(?:com|de|net|org|io)\b", re.I),
    "access token": re.compile(rb"\b(?:gh[pousr]_\w{20,}|github_pat_\w{20,}|AKIA[0-9A-Z]{16})\b"),
    "Epson host name": re.compile(rb"\bEPSON(?!000000)[0-9A-F]{6}\b"),
}
PRIVATE_KEY = re.compile(rb"-----BEGIN [A-Z ]*PRIVATE KEY-----")
# Our own signing keys: a backup, or a key file encrypted by Windows
SIGNING_KEY = re.compile(rb"\A\s*mescan-key-backup \d|\x01\0\0\0\xd0\x8c\x9d\xdf\x01\x15\xd1\x11")
IP = re.compile(rb"(?<![\w.])(?:\d{1,3}\.){3}\d{1,3}(?![\w.]*\d)")
UMLAUT = re.compile("[\u00e4\u00f6\u00fc\u00df\u00c4\u00d6\u00dc]")


def harmless(text: bytes) -> bool:
    try:
        address = ipaddress.ip_address(text.decode())
    except ValueError:
        return True
    return text.decode() == INVENTED or any(address in network for network in HARMLESS)


def problems(path: str, data: bytes):
    if len(data) > MAX_SIZE:
        yield 0, f"larger than {MAX_SIZE // 1024} KB"
    if SIGNING_KEY.search(data):
        yield 0, "signing key"
    vendored = path.startswith("vendor/")
    binary = b"\0" in data[:8192]
    for number, line in enumerate(data.split(b"\n"), 1):
        for name, rule in RULES.items():
            if rule.search(line) and not (vendored and name == "e-mail address"):
                yield number, name
        if PRIVATE_KEY.search(line) and not path.startswith((TEST_DATA, "vendor/")):
            yield number, "private key"
        for match in IP.finditer(line):
            # Version numbers in a manifest look like addresses
            if not vendored and not path.endswith(".manifest") and not harmless(match.group()):
                yield number, f"network address {match.group().decode()}"
        translated = path.startswith((TEST_DATA, "crates/app/locales/", "crates/setup/locales/"))
        if not (vendored or binary or translated) and UMLAUT.search(line.decode("utf-8", "ignore")):
            yield number, "German text"


def main() -> int:
    listing = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], check=True, capture_output=True
    ).stdout
    files = sorted({f for f in listing.decode().split("\0") if f})
    found = 0
    for path in files:
        with open(path, "rb") as file:
            for number, problem in problems(path, file.read()):
                print(f"{path}:{number}: {problem}")
                found += 1
    print(f"{len(files)} files checked, {found} problems")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
