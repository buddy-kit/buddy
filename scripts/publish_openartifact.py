#!/usr/bin/env python3
"""Back up the exact public Buddy release files to immutable versioned raw paths."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import time
from urllib.error import HTTPError
from urllib.parse import quote, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

SERVER = "https://repo.hexor.cy"
BASE = SERVER + "/repos/raw/binaries"
OWNER = "buddy-kit"
VERSION = r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)(?:-[0-9A-Za-z]+(?:[.-][0-9A-Za-z]+)*)?(?:\+[0-9A-Za-z]+(?:[.-][0-9A-Za-z]+)*)?"
ASSET = r"[A-Za-z0-9][A-Za-z0-9._+-]{0,255}"
REPO = r"(?:buddy|mod-[a-z0-9][a-z0-9-]{0,62})"


class NoRedirect(HTTPRedirectHandler):
    """Never forward a GitHub/OIDC token to another URL after a redirect."""

    def redirect_request(self, *args, **kwargs):
        return None


OPEN = build_opener(NoRedirect()).open


def valid_release(repository, tag):
    owner, sep, repo = repository.partition("/")
    repo = repo.lower()
    if not sep or owner.lower() != OWNER.lower() or not re.fullmatch(REPO, repo):
        raise ValueError(f"Not an approved Buddy repository: {repository!r}")
    if not re.fullmatch(VERSION, tag or ""):
        raise ValueError("Only exact semver-tagged releases can be archived")
    return repo


def release_assets(directory):
    files = sorted(directory.iterdir(), key=lambda p: p.name)
    if not files:
        raise ValueError("No release artifacts to back up")
    if any(not p.is_file() or p.is_symlink() or not re.fullmatch(ASSET, p.name) for p in files):
        raise ValueError("Release artifacts must be regular files with simple, flat filenames")
    return files


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def oidc_token(policy):
    url = os.environ["ACTIONS_ID_TOKEN_REQUEST_URL"]
    parts = urlsplit(url)
    host = parts.hostname or ""
    if parts.scheme != "https" or parts.username or not host.endswith(".actions.githubusercontent.com"):
        raise ValueError("Expected the GitHub-hosted Actions OIDC request URL")
    request = Request(url + ("&" if "?" in url else "?") + "audience=" + quote(SERVER, safe=""),
                      headers={"Authorization": "Bearer " + os.environ["ACTIONS_ID_TOKEN_REQUEST_TOKEN"]})
    with OPEN(request, timeout=30) as response:
        jwt = json.load(response)["value"]
    print("::add-mask::" + jwt, flush=True)
    request = Request(SERVER + "/api/v1/auth/oidc/exchange",
                      data=json.dumps({"policy": policy, "token": jwt}).encode(),
                      headers={"Content-Type": "application/json"})
    with OPEN(request, timeout=30) as response:
        token = json.load(response)["access_token"]
    if not token or any(c in token for c in '\r\n"\\'):
        raise ValueError("Invalid OpenArtifact deploy token")
    print("::add-mask::" + token, flush=True)
    return token


def verify_existing(url, token, expected):
    request = Request(url, headers={"Authorization": "Bearer " + token})
    try:
        with OPEN(request, timeout=180) as response:
            actual = hashlib.file_digest(response, "sha256").hexdigest()
    except HTTPError as error:
        error.close()
        if error.code == 404:
            return False
        raise
    if actual != expected:
        raise ValueError("Backup path already exists with different bytes; use a different release version")
    return True


def upload(path, url, token):
    expected = digest(path)
    if verify_existing(url, token, expected):
        return "already verified"
    # Curl sends a file stream, not a byte copy in process memory. Header comes via
    # stdin to keep the deploy token out of command-line arguments and CI logs.
    result = subprocess.run([
        "curl", "--config", "-", "--http1.1", "--silent", "--show-error", "--fail-with-body",
        "--retry", "4", "--retry-all-errors", "--retry-delay", "3", "--connect-timeout", "30",
        "--max-time", "600", "--header", "Expect: 100-continue", "--header", "Content-Type: application/octet-stream",
        "--upload-file", str(path), url,
    ], input=f'header = "Authorization: Bearer {token}"\n', text=True, capture_output=True)
    if result.returncode:
        # A disconnect after commit can make curl retry an already-uploaded path.
        if verify_existing(url, token, expected):
            return "already verified"
        detail = (result.stderr + "\n" + result.stdout).replace(token, "[masked]")
        raise RuntimeError(f"Upload failed for {path.name}: {detail[:1000]}")
    if json.loads(result.stdout).get("sha256") != expected:
        raise ValueError(f"OpenArtifact upload checksum mismatch: {path.name}")
    return "uploaded and verified"


def publish(repository, tag, dist_dir):
    repo = valid_release(repository, tag)
    # The existing raw binaries repository is public. Do not copy private
    # release files there accidentally. CI supplies the event repository flag.
    if os.environ.get("GITHUB_REPOSITORY_PRIVATE", "").lower() != "false":
        raise ValueError("Public release required for the public OpenArtifact binaries repository")
    if os.environ.get("GITHUB_REPOSITORY", "").lower() != repository.lower():
        raise ValueError("Repository must match the calling GitHub Actions repository")
    if os.environ.get("GITHUB_REF") != f"refs/tags/{tag}":
        raise ValueError("Tag must match the triggering GitHub Actions ref")
    files = release_assets(dist_dir)
    policy = f"github-buddy-kit-{repo}-backup"
    token = ""
    acquired_at = 0
    for path in files:
        # The registry issues 15-minute tokens; refresh before starting another
        # transfer if the previous one used more than half of that lifetime.
        if not token or time.monotonic() - acquired_at > 300:
            token = oidc_token(policy)
            acquired_at = time.monotonic()
        url = f"{BASE}/buddy-kit/{repo}/{quote(tag, safe='')}/{quote(path.name, safe='')}"
        status = upload(path, url, token)
        print(f"{path.name}: {status} -> {url}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repository", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--dist-dir", type=Path, required=True)
    args = parser.parse_args()
    try:
        publish(args.repository, args.tag, args.dist_dir)
    except Exception as error:
        # Don't print HTTP headers/tokens or potentially multiline annotations.
        message = str(error).replace("\r", " ").replace("\n", " ")[:1500]
        print(f"::warning::OpenArtifact backup failed: {message}", flush=True)
        raise SystemExit(1) from None


if __name__ == "__main__":
    main()
