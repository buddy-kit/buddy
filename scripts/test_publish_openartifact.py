import importlib.util
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch, call

spec = importlib.util.spec_from_file_location("backup", Path(__file__).with_name("publish_openartifact.py"))
backup = importlib.util.module_from_spec(spec)
spec.loader.exec_module(backup)


class BackupTests(unittest.TestCase):
    def test_exact_repository_and_semver_tag(self):
        self.assertEqual(backup.valid_release("buddy-kit/mod-dota", "v0.1.2-rc2"), "mod-dota")
        self.assertEqual(backup.valid_release("buddy-kit/buddy", "v1.0.0-beta.1+build.2"), "buddy")
        for repository, tag in [("other/Buddy", "v1.0.0"), ("buddy-kit/unrelated", "v1.0.0"),
                                ("buddy-kit/buddy", "main"), ("buddy-kit/buddy", "v1.0.0/secret")]:
            with self.assertRaises(ValueError):
                backup.valid_release(repository, tag)

    def test_all_flat_assets_use_same_repo_policy_and_version_path(self):
        with tempfile.TemporaryDirectory() as temp:
            dist = Path(temp)
            paths = [dist / "buddy-plugin-dota2-1.0.0-linux.zip", dist / "plugin-release.json"]
            for path in paths:
                path.write_bytes(b"asset fixture")
            env = {"GITHUB_REPOSITORY_PRIVATE": "false", "GITHUB_REPOSITORY": "buddy-kit/mod-dota",
                   "GITHUB_REF": "refs/tags/v1.0.0"}
            with patch.dict(os.environ, env, clear=True), patch.object(backup, "oidc_token", return_value="test-token") as oidc, patch.object(backup, "upload", return_value="verified") as upload:
                backup.publish("buddy-kit/mod-dota", "v1.0.0", dist)
                oidc.assert_called_once_with("github-buddy-kit-mod-dota-backup")
                self.assertEqual(upload.call_args_list, [call(p, backup.BASE + "/buddy-kit/mod-dota/v1.0.0/" + p.name, "test-token") for p in paths])

    def test_private_or_wrong_ref_never_authenticates(self):
        for private, ref in [("true", "refs/tags/v1.0.0"), ("", "refs/tags/v1.0.0"),
                             ("false", "refs/heads/main")]:
            with patch.dict(os.environ, {"GITHUB_REPOSITORY_PRIVATE": private, "GITHUB_REF": ref,
                                         "GITHUB_REPOSITORY": "buddy-kit/buddy"}, clear=True), patch.object(backup, "oidc_token") as oidc:
                with self.assertRaises(ValueError):
                    backup.publish("buddy-kit/buddy", "v1.0.0", Path("unused"))
                oidc.assert_not_called()

    def test_empty_or_nested_release_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            dist = Path(temp)
            with self.assertRaises(ValueError):
                backup.release_assets(dist)
            (dist / "nested").mkdir()
            with self.assertRaises(ValueError):
                backup.release_assets(dist)

    def test_retries_do_not_replace_existing_bytes(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "fixture.zip"
            path.write_bytes(b"release bytes")
            with patch.object(backup, "verify_existing", return_value=True), patch.object(backup.subprocess, "run") as run:
                self.assertEqual(backup.upload(path, "fixture-url", "token"), "already verified")
                run.assert_not_called()
            with patch.object(backup, "verify_existing", side_effect=ValueError("different")), patch.object(backup.subprocess, "run") as run:
                with self.assertRaisesRegex(ValueError, "different"):
                    backup.upload(path, "fixture-url", "token")
                run.assert_not_called()

    def test_received_checksum_must_match(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "fixture.zip"
            path.write_bytes(b"release bytes")
            from types import SimpleNamespace
            with patch.object(backup, "verify_existing", return_value=False), patch.object(backup.subprocess, "run", return_value=SimpleNamespace(returncode=0, stdout='{"sha256":"incorrect"}')):
                with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                    backup.upload(path, "fixture-url", "token")


if __name__ == "__main__":
    unittest.main()
