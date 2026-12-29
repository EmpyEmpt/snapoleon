#!/usr/bin/env python3
"""Validate a complete release checksum list and render manifests into a new directory.

Replaces ${{ TOKEN }} placeholders in packaging/{winget,scoop,chocolatey,homebrew} and the
Flatpak manifest, and patches the AUR PKGBUILD. Tokens:

  VERSION, RELEASE_DATE, BASE_URL            derived from --version / --repo
  SHA256_<KEY>                               looked up in SHA256SUMS by release file name

Usage:
  render-manifests.py --version 0.1.0 --sums dist/SHA256SUMS --repo EmpyEmpt/snapoleon --out rendered
"""
import argparse
import datetime
import hashlib
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent

# token key -> release file name pattern ({v} = version)
FILES = {
    "WINDOWS_X64_SETUP": "Snapoleon-{v}-windows-x64-setup.exe",
    "WINDOWS_ARM64_SETUP": "Snapoleon-{v}-windows-arm64-setup.exe",
    "WINDOWS_X64_MSI": "Snapoleon-{v}-windows-x64.msi",
    "WINDOWS_X64_PORTABLE": "Snapoleon-{v}-windows-x64-portable.zip",
    "WINDOWS_ARM64_PORTABLE": "Snapoleon-{v}-windows-arm64-portable.zip",
    "MACOS_UNIVERSAL_DMG": "Snapoleon-{v}-macos-universal.dmg",
    "LINUX_X86_64_APPIMAGE": "Snapoleon-{v}-linux-x86_64.AppImage",
    "LINUX_AARCH64_APPIMAGE": "Snapoleon-{v}-linux-aarch64.AppImage",
    "LINUX_X86_64_DEB": "Snapoleon-{v}-linux-x86_64.deb",
    "LINUX_AARCH64_DEB": "Snapoleon-{v}-linux-aarch64.deb",
    "LINUX_X86_64_TARBALL": "Snapoleon-{v}-linux-x86_64.tar.gz",
    "LINUX_AARCH64_TARBALL": "Snapoleon-{v}-linux-aarch64.tar.gz",
}

SOURCES = [
    ("winget", "winget"),
    ("scoop", "scoop"),
    ("chocolatey", "chocolatey"),
    ("homebrew", "homebrew"),
    ("linux/flatpak", "flatpak"),
]


def read_sums(path, expected):
    sums = {}
    invalid = {"0" * 64, hashlib.sha256(b"").hexdigest()}
    for number, line in enumerate(pathlib.Path(path).read_text(encoding="utf-8").splitlines(), 1):
        match = re.fullmatch(r"([0-9a-fA-F]{64}) [ *](.+)", line)
        if not match:
            raise ValueError(f"{path}:{number}: malformed SHA-256 entry")
        digest, name = match.groups()
        if name not in expected:
            raise ValueError(f"Unexpected release file: {name}")
        if name in sums:
            raise ValueError(f"Duplicate checksum for {name}")
        if digest.lower() in invalid:
            raise ValueError(f"Placeholder checksum or empty package: {name}")
        sums[name] = digest.lower()
    missing = expected - sums.keys()
    if missing:
        raise ValueError("Missing checksums for " + ", ".join(sorted(missing)))
    return sums


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--version", required=True)
    ap.add_argument("--sums", required=True)
    ap.add_argument("--repo", default="EmpyEmpt/snapoleon")
    ap.add_argument("--out", type=pathlib.Path, required=True, help="New directory for rendered manifests")
    a = ap.parse_args()

    v = a.version.lstrip("v")
    files = {key: pattern.format(v=v) for key, pattern in FILES.items()}
    try:
        sums = read_sums(a.sums, set(files.values()))
    except (OSError, ValueError) as err:
        ap.error(str(err))
    tokens = {
        "VERSION": v,
        "RELEASE_DATE": datetime.date.today().isoformat(),
        "BASE_URL": f"https://github.com/{a.repo}/releases/download/v{v}",
    }
    for key, name in files.items():
        tokens[f"SHA256_{key}"] = sums[name]

    pat = re.compile(r"\$\{\{\s*([A-Z0-9_]+)\s*\}\}")
    unknown = set()

    def sub(m):
        k = m.group(1)
        if k not in tokens:
            unknown.add(k)
            return m.group(0)
        return tokens[k]

    out = a.out
    try:
        out.mkdir(parents=True, exist_ok=False)
    except OSError as err:
        ap.error(str(err))
    for src, dst in SOURCES:
        for f in (ROOT / src).rglob("*"):
            if not f.is_file():
                continue
            rel = f.relative_to(ROOT / src)
            # Only text manifests live here; flatpak dir holds just the yml.
            target = out / dst / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(pat.sub(sub, f.read_text(encoding="utf-8")), encoding="utf-8", newline="\n")

    # AUR: plain PKGBUILD without tokens; patch pkgver and the two checksums.
    pkg = (ROOT / "linux/aur/PKGBUILD").read_text(encoding="utf-8")
    pkg = re.sub(r"^pkgver=.*$", f"pkgver={v}", pkg, flags=re.M)
    pkg = re.sub(r"^pkgrel=.*$", "pkgrel=1", pkg, flags=re.M)
    pkg = re.sub(r"^sha256sums_x86_64=\(.*\)", f"sha256sums_x86_64=('{tokens['SHA256_LINUX_X86_64_TARBALL']}')", pkg, flags=re.M)
    pkg = re.sub(r"^sha256sums_aarch64=\(.*\)", f"sha256sums_aarch64=('{tokens['SHA256_LINUX_AARCH64_TARBALL']}')", pkg, flags=re.M)
    (out / "aur").mkdir(parents=True, exist_ok=True)
    (out / "aur" / "PKGBUILD").write_text(pkg, encoding="utf-8", newline="\n")

    if unknown:
        print("error: unknown tokens: " + ", ".join(sorted(unknown)), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
