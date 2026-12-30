"""Verify offline installation and preservation of personal artwork."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

import buddy_artwork


class SteamArtwork(unittest.TestCase):
    def test_offline_shortcut(self):
        with tempfile.TemporaryDirectory() as work:
            app = Path(work)
            buddy_artwork.steam(app)
            spec = importlib.util.spec_from_file_location("buddy_art", app / "buddy_art.py")
            art = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(art)
            art.sync(app, app, 123)
            grid = app / "grid"
            for name, suffix in art.ART.items():
                dest = grid / f"123{suffix}"
                expected = (app / "artwork" / name).read_bytes()
                self.assertEqual(dest.read_bytes(), expected)
                dest.write_bytes(b"personal")
                art.sync(app, app, 123)
                self.assertEqual(dest.read_bytes(), b"personal")
                dest.write_bytes(expected)
            (grid / "123.jpg").write_bytes(b"personal")
            art.sync(app, app, 123, remove=True)
            self.assertEqual(list(grid.iterdir()), [grid / "123.jpg"])
