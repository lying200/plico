#!/usr/bin/env python3
"""Package an existing Windows release build; does not build or publish it."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tomllib
import zipfile

root = Path(__file__).resolve().parent.parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("output", type=Path, help="New .zip path (refuses overwrite)")
args = parser.parse_args()
exe = root / "target/x86_64-pc-windows-msvc/release/plico.exe"
if not exe.is_file() or exe.read_bytes()[:2] != b"MZ":
    raise SystemExit("Build the Windows release executable first")
checksum_path = args.output.with_suffix(args.output.suffix + ".sha256")
for output in (args.output, checksum_path):
    if output.exists():
        raise SystemExit(f"Refusing to overwrite {output}")
metadata = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
     "--filter-platform", "x86_64-pc-windows-msvc"], cwd=root,
))
helper = exe.with_name("plico-askpass.exe")
if not helper.is_file() or helper.read_bytes()[:2] != b"MZ":
    raise SystemExit("Build the Windows AskPass helper first")
editor = exe.with_name("plico-editor.exe")
if not editor.is_file() or editor.read_bytes()[:2] != b"MZ":
    raise SystemExit("Build the Windows editor helper first")
version = next(p["version"] for p in metadata["packages"] if p["name"] == "plico")
prerelease = version.partition("+")[0].partition("-")[2]
if not prerelease:
    kind, label = "release", "正式版"
elif prerelease.split(".")[0] == "rc":
    kind, label = "release-candidate", "候选版"
else:
    kind, label = "development-preview", "预览版"
archive_root = f"Plico-{version}"
notes = root / f"docs/releases/v{version}.md"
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
            "executable_sha256": hashlib.sha256(exe.read_bytes()).hexdigest(),
            "askpass_sha256": hashlib.sha256(helper.read_bytes()).hexdigest(),
            "editor_sha256": hashlib.sha256(editor.read_bytes()).hexdigest(),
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
checksum_path.write_text(
    f"{checksum}  {args.output.name}\n", encoding="utf-8")
print(json.dumps({"archive": str(args.output), "bytes": args.output.stat().st_size,
                  "executable_sha256": manifest["executable_sha256"]}))
