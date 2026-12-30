"""Stage desktop branding from the same SDK checkout as the host."""
from pathlib import Path
import shutil

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "app/assets"


def steam(stage):
    artwork = stage / "artwork"
    artwork.mkdir()
    for name in ("portrait.jpg", "landscape.jpg", "hero.jpg"):
        shutil.copy2(ASSETS / "steam" / name, artwork / name)
    shutil.copy2(ASSETS / "buddy.png", artwork / "icon.png")
    shutil.copy2(ROOT / "packaging/host/buddy_art.py", stage / "buddy_art.py")
