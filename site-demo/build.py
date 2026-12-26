#!/usr/bin/env python3
"""Compile the actual egui game plugins to a self-contained static WASM demo."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
from assets import prepare

ROOT = Path(__file__).resolve().parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT.parent / "site/demo")
    parser.add_argument("--wasm-bindgen", default=os.environ.get("WASM_BINDGEN", "wasm-bindgen"))
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    version = re.search(r'(?m)^name = "wasm-bindgen"\nversion = "([^"\n]+)"', (ROOT / "Cargo.lock").read_text(encoding="utf-8")).group(1)
    actual = subprocess.check_output([args.wasm_bindgen, "--version"], text=True).strip()
    if actual != f"wasm-bindgen {version}":
        raise SystemExit(f"Requires wasm-bindgen-cli {version}; found {actual}")
    assets = prepare(ROOT / "target/demo-assets", args.offline)
    env = dict(os.environ, BUDDY_DEMO_ASSETS=str(assets.resolve()))
    common = ["--locked"] + (["--offline"] if args.offline else [])
    subprocess.run(["cargo", "build", "--manifest-path", str(ROOT/"Cargo.toml"), "--release", "--target", "wasm32-unknown-unknown", *common], cwd=ROOT, env=env, check=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", str(ROOT/"target")))
    if not target.is_absolute():
        target = ROOT / target
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    subprocess.run([args.wasm_bindgen, "--target", "web", "--no-typescript", "--out-name", "demo", "--out-dir", str(out), str(target/"wasm32-unknown-unknown/release/buddy_site_demo.wasm")], check=True)
    revision = hashlib.sha256()
    for name in ("demo.js", "demo_bg.wasm"):
        revision.update((out/name).read_bytes())
    (out/"index.html").write_text((ROOT/"index.html").read_text(encoding="utf-8").replace("__DEMO_BUILD__",revision.hexdigest()[:16]),encoding="utf-8")
    (out/"ready.json").write_text(json.dumps({"schema":1,"demo":True})+"\n",encoding="utf-8")
    print(f"Buddy demo ready: {out}")

if __name__ == "__main__":
    main()
