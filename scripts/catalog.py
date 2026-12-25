#!/usr/bin/env python3
"""Build the public Buddy catalog from explicitly allowlisted GitHub repositories."""
from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import sys
from urllib.error import HTTPError
from urllib.parse import quote, unquote, urlsplit
from urllib.request import Request, urlopen

from plugin_release import TARGETS, SHA256, archive_name, info, is_prerelease, require, safe_relative, write_json

MAX_MANIFEST = 1024 * 1024


def same_asset_url(url: str, repository: str, tag: str, filename: str) -> bool:
    if not isinstance(url, str):
        return False
    p = urlsplit(url)
    if (p.scheme, p.netloc, p.query, p.fragment) != ("https", "github.com", "", ""):
        return False
    expected = f"/{repository}/releases/download/{tag}/{filename}"
    # GitHub canonicalizes repository casing independently of this config.
    return unquote(p.path).split("/releases/download/", 1)[0].casefold() == ("/" + repository).casefold() and unquote(p.path).partition("/releases/download/")[2] == expected.partition("/releases/download/")[2]


def verify_digest(asset: dict, expected: str) -> None:
    digest = asset.get("digest")
    if digest is not None:
        require(isinstance(digest, str) and digest.lower() == f"sha256:{expected}", f"GitHub asset digest mismatch: {asset.get('name')}")


def validate_release(repository: str, plugin_id: str, release: dict, document: dict) -> dict:
    """Matching actual release assets is mandatory; no arbitrary download URLs."""
    meta = info(document)
    require(meta["id"] == plugin_id, f"release id differs from allowlist: {repository}")
    tag = release.get("tag_name")
    require(tag == f"v{meta['version']}", "tag and metadata version mismatch")
    require(not release.get("draft", False), "draft releases must never enter the catalog")
    require(type(release.get("prerelease")) is bool and release["prerelease"] == is_prerelease(meta["version"]), "GitHub prerelease flag differs from SemVer tag")
    assets = {}
    for asset in release.get("assets", []):
        name = asset.get("name")
        require(name not in assets, f"duplicate asset {name}")
        assets[name] = asset
    packages = document.get("packages")
    require(isinstance(packages, list) and len(packages) == len(TARGETS), "release does not include every supported target")
    seen = set()
    valid = []
    for package in packages:
        require(isinstance(package, dict), "invalid package")
        target = package.get("target")
        require(target in TARGETS and target not in seen, f"unsupported or duplicate target {target}")
        seen.add(target)
        entrypoint = safe_relative(package.get("entrypoint"))
        digest = package.get("sha256")
        require(isinstance(digest, str) and SHA256.fullmatch(digest) is not None, "invalid package SHA-256")
        filename = archive_name(meta, target)
        require(same_asset_url(package.get("url"), repository, tag, filename), f"noncanonical download URL for {filename}")
        asset = assets.get(filename)
        require(asset is not None and asset.get("state") == "uploaded" and asset.get("size", 0) > 0, f"missing or incomplete release asset {filename}")
        url = asset.get("browser_download_url")
        require(same_asset_url(url, repository, tag, filename), f"asset URL mismatch {filename}")
        verify_digest(asset, digest)
        valid.append({"target": target, "url": url, "sha256": digest, "entrypoint": entrypoint})
    require(seen == set(TARGETS), "incomplete release target matrix")
    return {**meta, "packages": sorted(valid, key=lambda x: x["target"]), "prerelease": release["prerelease"],
            "repository": repository, "release_url": f"https://github.com/{repository}/releases/tag/{quote(tag, safe='')}"}


def request_json(url: str) -> list | dict:
    require(urlsplit(url).netloc == "api.github.com" and urlsplit(url).scheme == "https", "invalid GitHub API URL")
    headers = {"Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28", "User-Agent": "Buddy-Catalog/1"}
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token}"
    with urlopen(Request(url, headers=headers), timeout=45) as response:
        return json.load(response)


def fetch_releases(repository: str):
    # Bound pagination, but fail rather than silently erase old compatible versions.
    for page in range(1, 21):
        try:
            data = request_json(f"https://api.github.com/repos/{repository}/releases?per_page=100&page={page}")
        except HTTPError as exc:
            if page == 1 and exc.code == 404:
                # Repository not public yet or intentionally withdrawn: the
                # landing still works, while no unavailable release is offered.
                print(f"::warning::No public releases repository reachable: {repository}", file=sys.stderr)
                return
            raise
        require(isinstance(data, list), "GitHub releases response is not a list")
        yield from data
        if len(data) < 100:
            return
    raise ValueError(f"Too many releases to enumerate safely: {repository}")


def fetch_manifest(repository: str, release: dict) -> dict | None:
    assets = [x for x in release.get("assets", []) if x.get("name") == "plugin-release.json"]
    require(len(assets) <= 1, "duplicate plugin-release.json")
    if not assets:
        return None  # pre-Buddy release, not eligible
    asset = assets[0]
    url = asset.get("browser_download_url")
    require(same_asset_url(url, repository, release["tag_name"], "plugin-release.json"), "unexpected manifest URL")
    require(asset.get("state") == "uploaded" and 0 < asset.get("size", 0) <= MAX_MANIFEST, "invalid manifest asset size/state")
    # Never send the workflow secret to download URLs or their redirects.
    with urlopen(Request(url, headers={"User-Agent": "Buddy-Catalog/1"}), timeout=45) as response:
        data = response.read(MAX_MANIFEST + 1)
    require(len(data) <= MAX_MANIFEST and len(data) == asset["size"], "manifest size mismatch")
    verify_digest(asset, hashlib.sha256(data).hexdigest())
    return json.loads(data)


def catalog(owner: str, allowlist: dict, *, release_source=fetch_releases, manifest_source=fetch_manifest) -> dict:
    require(owner != "" and all(c.isascii() and (c.isalnum() or c in "-_") for c in owner), "invalid GitHub organization")
    require(allowlist.get("schema") == 1 and isinstance(allowlist.get("plugins"), list), "invalid allowlist schema")
    plugins = []
    identifiers = set()
    repos = set()
    seen = set()
    for source in allowlist["plugins"]:
        repo, plugin_id = source["repo"], source["id"]
        require(isinstance(repo, str) and all(c.isascii() and (c.isalnum() or c in "-_.") for c in repo) and repo not in ("", ".", ".."), "allowlist repo must name a repository in the owner organization")
        require(plugin_id not in identifiers and repo.casefold() not in repos, "duplicate allowlist entry")
        identifiers.add(plugin_id)
        repos.add(repo.casefold())
        repository = f"{owner}/{repo}"
        for release in release_source(repository):
            if release.get("draft"):
                continue
            document = manifest_source(repository, release)
            if document is None:
                continue
            meta = validate_release(repository, plugin_id, release, document)
            key = (meta["id"], meta["version"])
            require(key not in seen, f"duplicate catalog version: {key}")
            seen.add(key)
            plugins.append(meta)
    # Host chooses by SemVer and supported API/target, not list order.
    plugins.sort(key=lambda m: (m["id"], m["version"]))
    return {"schema": 1, "plugins": plugins,
            "generated_at": dt.datetime.now(dt.timezone.utc).isoformat(timespec="seconds")}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner", required=True)
    parser.add_argument("--allowlist", type=Path, default=Path("catalog-plugins.json"))
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        data = catalog(args.owner, json.loads(args.allowlist.read_text(encoding="utf-8-sig")))
        write_json(args.output, data)
        print(f"Catalog: {len(data['plugins'])} compatible release manifests")
    except (ValueError, KeyError, OSError) as exc:
        parser.exit(1, f"catalog error: {exc}\n")


if __name__ == "__main__":
    main()
