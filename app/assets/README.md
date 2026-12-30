The Grimoire is the standalone Buddy identity. Use `buddy.png` for the runtime and Linux, `buddy.ico` for Windows, `AppIcon.icns` for macOS and `site/grimoire.png` for the website.

Known game fallbacks are only for legacy/missing artwork: the Dota 2 emblem from the installed game (Valve game art), and Ravenswatch plugin's published `data/app-icon.png`. Valid plugin-supplied `buddy-icon.png` always takes precedence. The host adds a small Grimoire badge to the lower-right corner of every active plugin window/taskbar/Dock icon. Plugin artwork and manager cards remain unbadged; the standalone Buddy icon is not decorated.

Standalone installers use the host checkout's `scripts/buddy_artwork.py`.
Call `buddy_artwork.steam(stage)` to bundle the offline Steam artwork and
`buddy_art.py`. After resolving a shortcut ID, call
`buddy_art.sync(config, app, appid)` with the Steam account configuration
folder and installed app directory. Only checksums of shipped defaults
belong in the legacy list. Pass `remove=True` to remove matching files.
