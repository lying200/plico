#!/usr/bin/env python3
"""Package an existing Windows release build; does not build or publish it."""
import argparse
import hashlib
import json
import mmap
import os
from pathlib import Path
import re
import struct
import subprocess
import tomllib
import zipfile


def version_resource(image, optional, sections, count):
    """Find Plico's single RT_VERSION resource by RVA, including on a WSL host."""
    def read_rva(rva, size):
        for section in range(sections, sections + 40 * count, 40):
            base, length, raw = struct.unpack_from("<III", image, section + 12)
            start = raw + rva - base
            if base <= rva and rva + size <= base + length and start + size <= len(image):
                return image[start:start + size]
        raise ValueError("invalid resource address")

    # PE32+ data directory 2 points to the resource tree. Directory offsets
    # are relative to its root, but the final data entry contains another RVA.
    tree = read_rva(*struct.unpack_from("<II", image, optional + 112 + 2 * 8))
    offset = 0
    for key in (16, 1, None):  # RT_VERSION, ID from plico.rc, language
        names, ids = struct.unpack_from("<HH", tree, offset + 12)
        entries = [struct.unpack_from("<II", tree, offset + 16 + 8 * i)
                   for i in range(names + ids)]
        targets = [target for name, target in entries if key is None or name == key]
        if len(targets) != 1 or bool(targets[0] & 0x80000000) != (key is not None):
            raise ValueError("missing or ambiguous VERSIONINFO")
        offset = targets[0] & 0x7fffffff
    return read_rva(*struct.unpack_from("<II", tree, offset))


def version_blocks(data):
    """Decode sibling VS_VERSIONINFO blocks, each aligned to a DWORD."""
    offset = 0
    while offset < len(data):
        length, units, text = struct.unpack_from("<HHH", data, offset)
        end = offset + length
        if length < 8 or end > len(data):
            raise ValueError("invalid VERSIONINFO length")
        for terminator in range(offset + 6, end - 1, 2):
            if data[terminator:terminator + 2] == b"\0\0":
                break
        else:
            raise ValueError("unterminated VERSIONINFO key")
        key = data[offset + 6:terminator].decode("utf-16-le")
        start = (terminator + 2 + 3) & ~3
        stop = start + units * (2 if text else 1)
        if stop > end:
            raise ValueError(f"invalid VERSIONINFO value for {key}")
        yield key, data[start:stop], data[(stop + 3) & ~3:end]
        offset = (end + 3) & ~3


def verify_binary(path, version=None):
    if not path.is_file():
        raise SystemExit(f"Build {path.name} first")
    try:
        with path.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as image:
            pe, = struct.unpack_from("<I", image, 60)
            signature, machine, count, size, flags = struct.unpack_from("<4sHH12xHH", image, pe)
            optional = pe + 24
            sections = optional + size
            if (image[:2] != b"MZ" or signature != b"PE\0\0" or machine != 0x8664
                    or not flags & 2 or flags & 0x2000 or size < 136
                    or image[optional:optional + 2] != b"\x0b\x02"
                    or not count or sections + 40 * count > len(image)):
                raise ValueError("expected an x64 PE32+ executable")
            if version is not None:
                resource = version_resource(image, optional, sections, count)
                blocks = [resource]
                for key in ("VS_VERSION_INFO", "StringFileInfo", None):
                    blocks = [children for block in blocks
                              for name, _, children in version_blocks(block) if key is None or name == key]
                    if not blocks:
                        raise ValueError("missing version strings")
                for table in blocks:
                    values = {k: v.decode("utf-16-le").rstrip("\0") for k, v, _ in version_blocks(table)}
                    for key in ("FileVersion", "ProductVersion"):
                        if values.get(key) != version:
                            raise ValueError(f"{key} {values.get(key)!r} must match Cargo version {version}")
            return hashlib.sha256(image).hexdigest()
    except (struct.error, ValueError) as error:
        raise SystemExit(f"Invalid {path.name}: {error}") from error


root = Path(__file__).resolve().parent.parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("output", type=Path, help="New .zip path (refuses overwrite)")
parser.add_argument("--release", action="store_true", help="Require matching release notes, as for CI tags")
args = parser.parse_args()
exe = root / "target/x86_64-pc-windows-msvc/release/plico.exe"
checksum_path = args.output.with_suffix(args.output.suffix + ".sha256")
for output in (args.output, checksum_path):
    if os.path.lexists(output):
        raise SystemExit(f"Refusing to overwrite {output}")
metadata = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
     "--filter-platform", "x86_64-pc-windows-msvc"], cwd=root,
))
helper = exe.with_name("plico-askpass.exe")
editor = exe.with_name("plico-editor.exe")
version = next(p["version"] for p in metadata["packages"] if p["name"] == "plico")
tagged = os.environ.get("IS_TAG", "").lower() == "true"
if tagged and os.environ.get("RELEASE_TAG") != f"v{version}":
    raise SystemExit(f"Tag must match Cargo package version v{version}")
prerelease = version.partition("+")[0].partition("-")[2]
if not prerelease:
    kind, label = "release", "正式版"
elif prerelease.split(".")[0] == "rc":
    kind, label = "release-candidate", "候选版"
else:
    kind, label = "development-preview", "预览版"
archive_root = f"Plico-{version}"
notes = root / f"docs/releases/v{version}.md"
if (args.release or tagged) and not notes.is_file():
    raise SystemExit(f"Missing release notes: {notes}")
exe_hash = verify_binary(exe, version)
helper_hash = verify_binary(helper)
editor_hash = verify_binary(editor)
readme = (root / "docs/WINDOWS-PREVIEW.txt").read_text(encoding="utf-8")
files = {"Plico.exe": exe, "plico-askpass.exe": helper, "plico-editor.exe": editor, "LICENSE.txt": root / "LICENSE",
         "THIRD-PARTY.txt": root / "docs/THIRD-PARTY.txt",
         "NOTICE.txt": root / "NOTICE", "LICENSING.md": root / "docs/LICENSING.md"}
if notes.is_file():
    files["RELEASE-NOTES.md"] = notes
for directory in ["fonts", "icons", "themes", "branding", "search"]:
    for path in (root / "assets" / directory).glob("*.txt"):
        files[f"licenses/assets/{directory}/{path.name}"] = path

# Some .crate archives omit the upstream repository's license files. Keep a
# versioned, offline supplement and require a fresh review if the pin changes.
supplements = root / "assets/crate-licenses"
sources = supplements / "index.json"
files["licenses/sources.json"] = sources
index = json.loads(sources.read_bytes())
records = {(r["name"], r["version"]): r for r in index["packages"]}
if index["format"] != 1 or len(records) != len(index["packages"]):
    raise SystemExit("Unsupported or duplicate crate license records")
with (root / "Cargo.lock").open("rb") as stream:
    checksums = {(p["name"], p["version"], p.get("source")): p.get("checksum")
                 for p in tomllib.load(stream)["package"]}


def add_supplement(prefix, entry):
    digest, name = entry["sha256"], entry["name"]
    if not re.fullmatch(r"[0-9a-f]{64}", digest) or not re.fullmatch(r"[A-Za-z][\w.-]*", name):
        raise SystemExit(f"Invalid license record for {prefix}")
    path = supplements / "texts" / f"{digest}.txt"
    destination = prefix + name
    if destination in files or hashlib.sha256(path.read_bytes()).hexdigest() != digest:
        raise SystemExit(f"Duplicate or damaged license file: {destination}")
    files[destination] = path
    return destination


packages = []
for package in metadata["packages"]:
    folder = Path(package["manifest_path"]).parent
    key = package["name"], package["version"]
    prefix = f"licenses/crates/{key[0]}-{key[1]}/"
    package_files = []
    for path in sorted(folder.iterdir()):
        if path.is_file() and path.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE")):
            destination = prefix + path.name
            files[destination] = path
            package_files.append(destination)
    details = {"name": package["name"], "version": package["version"],
               "license": package["license"], "repository": package["repository"],
               "included_license_files": package_files}
    record = records.pop(key, None)
    if record is not None:
        checksum = checksums.get((*key, package["source"]))
        if not checksum or checksum != record["checksum"] or package["license"] != record["license"]:
            raise SystemExit(f"License source does not match Cargo.lock or metadata: {prefix}")
        vcs = folder / ".cargo_vcs_info.json"
        if vcs.is_file():
            info = json.loads(vcs.read_bytes())
            if (info["git"]["sha1"] != record["revision"]
                    or info["git"].get("dirty", False) != record["vcs_dirty"]
                    or info.get("path_in_vcs", "") != record["path_in_vcs"]):
                raise SystemExit(f"Crate source revision does not match license record: {prefix}")
        elif not record.get("revision_evidence"):
            raise SystemExit(f"Missing crate source revision for {prefix}")
        details["license_provenance"] = record["provenance"]
        if record["provenance"] == "declaration-only":
            # A statement of terms must not count as a full license text.
            details["included_declaration"] = add_supplement(prefix, record["declaration"])
        elif record["provenance"] in ("release-tree", "explicit-retroactive"):
            package_files.extend(add_supplement(prefix, entry) for entry in record["files"])
        else:
            raise SystemExit(f"Unknown license provenance for {prefix}")
    if not package_files and "included_declaration" not in details:
        raise SystemExit(f"Missing license materials for {prefix}. Review {sources}")
    packages.append(details)
if records:
    raise SystemExit(f"Unused crate license records: {sorted(records)}")
manifest = {"format": 1, "kind": kind, "target": "x86_64-pc-windows-msvc",
            "executable_sha256": exe_hash,
            "askpass_sha256": helper_hash,
            "editor_sha256": editor_hash,
            "version": version,
            "source_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
            "dependencies": packages}
args.output.parent.mkdir(parents=True, exist_ok=True)
with zipfile.ZipFile(args.output, "x", compression=zipfile.ZIP_DEFLATED, strict_timestamps=False) as archive:
    for name, path in sorted(files.items()):
        archive.write(path, f"{archive_root}/{name}")
    archive.writestr(f"{archive_root}/README.txt", f"Plico {version} · {label}\n\n{readme}")
    archive.writestr(f"{archive_root}/manifest.json", json.dumps(manifest, indent=2))
with zipfile.ZipFile(args.output) as archive:
    if archive.testzip() is not None:
        raise SystemExit("Archive validation failed")
checksum = hashlib.sha256(args.output.read_bytes()).hexdigest()
with checksum_path.open("x", encoding="utf-8") as sidecar:
    sidecar.write(f"{checksum}  {args.output.name}\n")
print(json.dumps({"archive": str(args.output), "bytes": args.output.stat().st_size,
                  "executable_sha256": manifest["executable_sha256"]}))
