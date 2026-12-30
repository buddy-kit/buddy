"""Install bundled Steam artwork without replacing personal choices."""
import hashlib
import shutil

LEGACY = {
    "hero.jpg": {
        "d193b1392478ff7fa1ccf3195aefcafa2762b98af1ff80afda4f35a362c24989",
        "3c5271c53e91afcd60961a20173d49d7ebbb98435c214ae6d198b5115d1140a3",
        "a2aa7eddb0e7779c484de56ca72f9b8b29dc5bf8462a4fc55a2460c70ce6f801",
    },
    "landscape.jpg": {
        "ab1aa8818ad0f053ad1d9e2a5751d8ec9f5006f713b207f7c3b28763a5d6b044",
        "664770e5970248c8cbb6d15ad16277fbe2d273a4fd0a026306ca91cdab849656",
    },
    "portrait.jpg": {
        "965fbc50ce41ab1cdd8ce1f0d62f721cd46be6bf09dce5bc89db3a821f9e4da3",
        "ce6a4e69bbb2c9af77bd9600c5a020ebebafd9ee8647111a69f2dabe24d20cc1",
    },
    "icon.png": {
        "77d6a3a943dbce7188d78e4f998f3c823dc01c3cc55291321c51175af3f58bc7",
        "8feac7dbf77272131db406078d9d45e3ed77a677996c1e1b18d7453d0c896687",
    },
}
ART = {"portrait.jpg": "p.jpg", "landscape.jpg": ".jpg", "hero.jpg": "_hero.jpg",
       "icon.png": "_icon.png"}


def sync(config, app, appid, remove=False):
    grid = config / "grid"
    if not remove:
        grid.mkdir(exist_ok=True)
    for source, suffix in ART.items():
        dest = grid / f"{appid}{suffix}"
        src = app / "artwork" / source
        if remove:
            if dest.is_file() and src.exists() and dest.read_bytes() == src.read_bytes():
                dest.unlink()
        elif (dest.is_file() and not dest.is_symlink()
              and hashlib.sha256(dest.read_bytes()).hexdigest() in LEGACY[source]):
            shutil.copyfile(src, dest)
        elif not any(dest.with_suffix(ext).exists() for ext in (".png", ".jpg", ".jpeg", ".webp")):
            # Do not replace custom artwork.
            shutil.copyfile(src, dest)
