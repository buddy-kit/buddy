#!/usr/bin/env python3
"""Buddy's shared release bundle contract. Dependency-free; run on native targets."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import stat
import subprocess
import sys
import tempfile
from urllib.parse import quote
import zipfile

API = 1
TARGETS = (
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
)
ID = re.compile(r"[a-z][a-z0-9-]{0,62}\Z")
VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?\Z")
SHA256 = re.compile(r"[0-9a-f]{64}\Z")
INFO_KEYS = ("id", "name", "version", "api", "description", "author", "homepage")


def require(condition: bool, message: str) -> None:
    if not condition:
        raise ValueError(message)


def semver(version: str) -> bool:
    if not isinstance(version, str) or not (match := VERSION.fullmatch(version)):
        return False
    return not any(x.isdigit() and len(x) > 1 and x.startswith("0") for x in (match[4] or "").split("."))


def is_prerelease(version: str) -> bool:
    require(semver(version), f"Invalid SemVer: {version}")
    return bool(VERSION.fullmatch(version)[4])


def safe_relative(value: str) -> str:
    require(isinstance(value, str) and value != "", "empty archive path")
    require("\\" not in value and ":" not in value and "\x00" not in value, f"unportable path: {value!r}")
    require(not value.startswith("/") and all(part not in {"", ".", ".."} for part in value.split("/")), f"unsafe path: {value!r}")
    # Windows normalizes trailing spaces/dots and reserves device names.
    require(all(not part.endswith((" ", ".")) and not re.fullmatch(r"(?:CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\..*)?", part, re.I) for part in value.split("/")), f"reserved path: {value!r}")
    return PurePosixPath(value).as_posix()


def info(meta: dict) -> dict:
    require(isinstance(meta, dict), "metadata must be an object")
    require(isinstance(meta.get("id"), str) and ID.fullmatch(meta["id"]) is not None, "invalid id")
    require(semver(meta.get("version")), "invalid SemVer version")
    require(type(meta.get("api")) is int and meta["api"] >= 1, "invalid plugin API")
    for key in ("name", "description", "author", "homepage"):
        require(isinstance(meta.get(key), str) and bool(meta[key].strip()), f"missing {key}")
        require(len(meta[key]) <= 4096, f"{key} too long")
    require(meta["homepage"].startswith("https://"), "homepage must use HTTPS")
    result = {key: meta[key] for key in INFO_KEYS}
    if "game_processes" in meta:
        names = meta["game_processes"]
        require(isinstance(names, list) and len(names) <= 16 and all(
            isinstance(name, str) and 0 < len(name) <= 128 and
            not any(c in name for c in "/\\:\x00") for name in names
        ), "invalid game process name")
        result["game_processes"] = names
    return result


def archive_name(meta: dict, target: str) -> str:
    require(target in TARGETS, f"unsupported target {target}")
    return f"buddy-plugin-{meta['id']}-{meta['version']}-{target}.zip"


def write_json(path: Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def read_json(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8-sig"))


def sha256(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def native_probe(executable: Path, meta: dict) -> None:
    require(executable.is_file() and not executable.is_symlink(), f"missing executable {executable}")
    result = subprocess.run([str(executable.resolve()), "--buddy-plugin-info"], cwd=executable.parent,
                            capture_output=True, check=True, timeout=30, encoding="utf-8")
    actual = json.loads(result.stdout)
    require(isinstance(actual, dict), "plugin handshake was not a JSON object")
    for key in ("id", "version", "api"):
        require(type(actual.get(key)) is type(meta[key]) and actual.get(key) == meta[key], f"plugin handshake mismatch: {key}: {actual.get(key)!r} != {meta[key]!r}")


def package(stage: Path, meta: dict, target: str, entrypoint: str, output: Path, *, probe: bool = True) -> Path:
    base = info(meta)
    require(base["api"] == API, f"SDK requires API {API}")
    require(target in TARGETS, f"unsupported target {target}")
    entrypoint = safe_relative(entrypoint)
    require(target != "x86_64-pc-windows-msvc" or entrypoint.lower().endswith(".exe"), "Windows entrypoint must end in .exe")
    executable = stage / entrypoint
    require(executable.is_file() and not executable.is_symlink(), f"missing entrypoint {entrypoint}")
    require(not (stage / "manifest.json").exists(), "build hook must not create manifest.json")
    if probe:
        native_probe(executable, base)
    write_json(stage / "manifest.json", {**base, "target": target, "entrypoint": entrypoint})
    output.mkdir(parents=True, exist_ok=True)
    archive = output / archive_name(base, target)
    names = set()
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=6, allowZip64=True) as z:
        for path in sorted(stage.rglob("*")):
            require(not path.is_symlink(), f"symlink in staging dir: {path}")
            if path.is_dir():
                continue
            require(path.is_file(), f"unsupported staging file: {path}")
            rel = safe_relative(path.relative_to(stage).as_posix())
            require(rel.casefold() not in names, f"case-colliding path: {rel}")
            names.add(rel.casefold())
            mode = 0o755 if rel == entrypoint or path.stat().st_mode & stat.S_IXUSR else 0o644
            zi = zipfile.ZipInfo(rel, (1980, 1, 1, 0, 0, 0))
            zi.create_system = 3
            zi.external_attr = (stat.S_IFREG | mode) << 16
            zi.compress_type = zipfile.ZIP_DEFLATED
            with path.open("rb") as src, z.open(zi, "w", force_zip64=True) as dst:
                while chunk := src.read(1024 * 1024):
                    dst.write(chunk)
    # Verify the exact archive downloaded by Buddy, not just staging files.
    read_bundle(archive)
    print(f"{archive.name}: sha256 {sha256(archive)}")
    return archive


def build(args: argparse.Namespace) -> None:
    metadata = read_json(args.metadata)
    require(info(metadata)["id"] == args.plugin_id, "caller plugin_id and metadata differ")
    require(args.target in TARGETS, f"unsupported target {args.target}")
    require(info(metadata)["api"] == API, "incompatible SDK API")
    require(isinstance(metadata.get("entrypoints"), dict), "entrypoints must be a target map")
    entrypoint = safe_relative(metadata["entrypoints"][args.target])
    with tempfile.TemporaryDirectory(prefix="buddy-plugin-") as temporary:
        stage = Path(temporary) / "stage"
        stage.mkdir()
        subprocess.run([sys.executable, str(args.build_script.resolve()), "--target", args.target,
                        "--stage", str(stage.resolve())], check=True)
        package(stage, metadata, args.target, entrypoint, args.output)


def read_bundle(path: Path) -> dict:
    with zipfile.ZipFile(path, "r") as z:
        names = set()
        for zi in z.infolist():
            require(not zi.is_dir(), f"explicit directory in archive: {zi.filename}")
            rel = safe_relative(zi.filename)
            require(rel.casefold() not in names, f"duplicate/case-colliding zip entry: {rel}")
            names.add(rel.casefold())
            require(stat.S_IFMT(zi.external_attr >> 16) in (0, stat.S_IFREG), f"unsupported zip entry type: {rel}")
        require("manifest.json" in z.namelist(), "manifest.json missing")
        require(z.getinfo("manifest.json").file_size <= 64 * 1024, "manifest too large")
        manifest = json.loads(z.read("manifest.json"))
        meta = info(manifest)
        require(meta["api"] == API, "manifest API differs from SDK")
        require(manifest.get("target") in TARGETS, "unknown manifest target")
        entrypoint = safe_relative(manifest.get("entrypoint"))
        require(entrypoint in z.namelist(), "entrypoint missing in archive")
        require(z.getinfo(entrypoint).file_size > 0, "empty entrypoint")
        require(z.getinfo(entrypoint).external_attr >> 16 & 0o111 != 0, "entrypoint not executable")
        require(path.name == archive_name(meta, manifest["target"]), "archive name differs from manifest")
        require(z.testzip() is None, "corrupt zip entry")
    return manifest


def release_url(repository: str, tag: str, filename: str) -> str:
    require(re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository) is not None, "invalid repo")
    return f"https://github.com/{repository}/releases/download/{quote(tag, safe='')}/{quote(filename, safe='')}"


def collect(args: argparse.Namespace) -> None:
    packages = []
    base = None
    seen = set()
    for path in sorted(args.assets.rglob("*.zip")):
        manifest = read_bundle(path)
        entry = info(manifest)
        require(entry["id"] == args.plugin_id, "plugin id mismatch while collecting")
        require(args.tag == f"v{entry['version']}", "tag does not match plugin version (expected v<VERSION>)")
        require(base is None or base == entry, "inconsistent release metadata")
        base = entry
        target = manifest["target"]
        require(target not in seen, f"duplicate package for target {target}")
        seen.add(target)
        packages.append({"target": target, "url": release_url(args.repository, args.tag, path.name),
                         "sha256": sha256(path), "entrypoint": manifest["entrypoint"]})
    require(base is not None and seen == set(TARGETS), f"incomplete release; missing {set(TARGETS) - seen}")
    write_json(args.output, {**base, "packages": sorted(packages, key=lambda p: p["target"])})


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(required=True, dest="command")
    b = sub.add_parser("build")
    b.add_argument("--plugin-id", required=True)
    b.add_argument("--target", required=True, choices=TARGETS)
    b.add_argument("--metadata", type=Path, default=Path("plugin.json"))
    b.add_argument("--build-script", type=Path, default=Path("scripts/build-plugin.py"))
    b.add_argument("--output", type=Path, required=True)
    c = sub.add_parser("collect")
    c.add_argument("--plugin-id", required=True)
    c.add_argument("--assets", type=Path, required=True)
    c.add_argument("--repository", required=True)
    c.add_argument("--tag", required=True)
    c.add_argument("--output", type=Path, required=True)
    args = p.parse_args()
    try:
        (build if args.command == "build" else collect)(args)
    except (ValueError, KeyError, OSError, subprocess.SubprocessError, zipfile.BadZipFile) as error:
        p.exit(1, f"release error: {error}\n")


if __name__ == "__main__":
    main()
