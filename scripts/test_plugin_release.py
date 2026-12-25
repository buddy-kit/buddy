"""Local and CI regression tests for the publication contract, with no network."""
from __future__ import annotations

from argparse import Namespace
import copy
import pathlib
import stat
import subprocess
import sys
import tempfile
import unittest
import zipfile

import catalog
import plugin_release as release


META = {
    "id": "dota2", "name": "Dota 2", "version": "0.1.0", "api": 1,
    "author": "Buddy contributors", "description": "A game integration", "homepage": "https://example.com/dota",
}
REPO = "buddy-kit/mod-dota"


def make_asset(meta, package):
    return {"name": release.archive_name(meta, package["target"]), "state": "uploaded", "size": 500,
            "browser_download_url": package["url"], "digest": "sha256:" + package["sha256"]}


def matching_doc(version="0.1.0"):
    meta = {**META, "version": version}
    tag = "v" + version
    packages = [{"target": target, "entrypoint": "plugin.exe" if "windows" in target else "plugin",
                 "url": release.release_url(REPO, tag, release.archive_name(meta, target)), "sha256": "a" * 64}
                for target in release.TARGETS]
    document = {**meta, "packages": packages}
    github = {"tag_name": tag, "draft": False, "prerelease": release.is_prerelease(version),
              "assets": [make_asset(meta, p) for p in packages]}
    return github, document


class BundleTest(unittest.TestCase):
    def test_package_and_collect(self):
        with tempfile.TemporaryDirectory() as root:
            root = pathlib.Path(root)
            for i, target in enumerate(release.TARGETS):
                stage = root / str(i)
                stage.mkdir()
                entrypoint = "plugin.exe" if "windows" in target else "plugin"
                (stage / entrypoint).write_bytes(b"mock executable")
                (stage / "assets").mkdir()
                (stage / "assets" / "illustration.txt").write_text("mock assets")
                archive = release.package(stage, META, target, entrypoint, root / "dist", probe=False)
                manifest = release.read_bundle(archive)
                self.assertEqual(manifest, {**META, "target": target, "entrypoint": entrypoint})
                with zipfile.ZipFile(archive) as z:
                    self.assertEqual(z.getinfo(entrypoint).external_attr >> 16 & 0o777, 0o755)
            output = root / "dist" / "plugin-release.json"
            release.collect(Namespace(assets=root / "dist", output=output, plugin_id="dota2", repository=REPO, tag="v0.1.0"))
            doc = release.read_json(output)
            self.assertEqual(len(doc["packages"]), 4)
            for package in doc["packages"]:
                self.assertEqual(package["sha256"], release.sha256(root / "dist" / release.archive_name(META, package["target"])))
            with self.assertRaisesRegex(ValueError, "tag does not match"):
                release.collect(Namespace(assets=root / "dist", output=output, plugin_id="dota2", repository=REPO, tag="v0.1.1"))
            (root / "dist" / release.archive_name(META, release.TARGETS[0])).unlink()
            with self.assertRaisesRegex(ValueError, "incomplete release"):
                release.collect(Namespace(assets=root / "dist", output=output, plugin_id="dota2", repository=REPO, tag="v0.1.0"))

    def test_unsafe_bundle_paths(self):
        for name in ("../escape", "/etc/passwd", "C:/evil", "dir\\file", "dir/../evil", "x//y", "AUX.txt", "foo. "):
            with self.subTest(name=name), self.assertRaises(ValueError):
                release.safe_relative(name)
        with tempfile.TemporaryDirectory() as root:
            archive = pathlib.Path(root) / release.archive_name(META, release.TARGETS[1])
            with zipfile.ZipFile(archive, "w") as z:
                z.writestr("../evil", "escape")
            with self.assertRaisesRegex(ValueError, "unsafe path"):
                release.read_bundle(archive)

    def test_metadata_checks(self):
        for version in ("1.0.0", "0.1.0-rc2", "1.2.3-beta.1+build.2"):
            self.assertTrue(release.semver(version))
        for version in ("v0.1.0", "1.0", "01.0.0", "0.1.0-beta.01", "0.1.0+"):
            self.assertFalse(release.semver(version))
        with self.assertRaisesRegex(ValueError, "invalid plugin API"):
            release.info({**META, "api": True})
        with self.assertRaisesRegex(ValueError, "HTTPS"):
            release.info({**META, "homepage": "http://example.com/"})


class CatalogTest(unittest.TestCase):
    def test_accepts_stable_and_prerelease(self):
        stable, stable_doc = matching_doc()
        rc, rc_doc = matching_doc("0.2.0-rc1")
        draft, draft_doc = matching_doc("0.2.0")
        draft["draft"] = True
        older = {"tag_name": "0.0.1", "draft": False}
        sources = {stable["tag_name"]: stable_doc, rc["tag_name"]: rc_doc, draft["tag_name"]: draft_doc}
        output = catalog.catalog("buddy-kit", {"schema": 1, "plugins": [{"id": "dota2", "repo": "mod-dota"}]},
                                 release_source=lambda repo: [stable, rc, draft, older],
                                 manifest_source=lambda repo, rel: sources.get(rel["tag_name"]))
        self.assertEqual(output["schema"], 1)
        self.assertEqual({(p["version"], p["prerelease"]) for p in output["plugins"]}, {("0.1.0", False), ("0.2.0-rc1", True)})
        for item in output["plugins"]:
            self.assertEqual(item["api"], 1)
            self.assertEqual(item["repository"], REPO)
            self.assertEqual(len(item["packages"]), 4)

    def test_rejects_bad_asset(self):
        gh, doc = matching_doc()
        variants = [
            ("noncanonical download", lambda g,d: d["packages"][0].update(url="https://evil.example/plug.zip")),
            ("digest mismatch", lambda g,d: g["assets"][0].update(digest="sha256:" + "b" * 64)),
            ("missing or incomplete", lambda g,d: g["assets"].pop()),
            ("duplicate target", lambda g,d: d["packages"].__setitem__(1, copy.deepcopy(d["packages"][0]))),
            ("tag and metadata", lambda g,d: g.update(tag_name="v2.0.0")),
            ("prerelease flag", lambda g,d: g.update(prerelease=True)),
            ("every supported target", lambda g,d: d["packages"].pop()),
            ("invalid package SHA", lambda g,d: d["packages"][0].update(sha256="garbage")),
        ]
        for pattern, edit in variants:
            g, d = copy.deepcopy(gh), copy.deepcopy(doc)
            edit(g, d)
            with self.subTest(pattern=pattern), self.assertRaisesRegex(ValueError, pattern):
                catalog.validate_release(REPO, "dota2", g, d)

    def test_empty_allowlist_is_valid_but_external_repo_rejected(self):
        empty = catalog.catalog("buddy-kit", {"schema":1,"plugins":[]}, release_source=lambda _: [])
        self.assertEqual(empty["plugins"], [])
        with self.assertRaisesRegex(ValueError, "organization"):
            catalog.catalog("buddy-kit", {"schema":1,"plugins":[{"id":"evil","repo":"other/repo"}]}, release_source=lambda _: [])


if __name__ == "__main__":
    unittest.main()
