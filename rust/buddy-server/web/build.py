"""Build the private viewer with Buddy's reports-web browser bootstrap."""
import hashlib
import os
from pathlib import Path
import subprocess
import sys

here = Path(__file__).resolve().parent
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)
target = Path(os.environ.get("CARGO_TARGET_DIR", here / "target")).resolve()
subprocess.run(["cargo", "build", "--release", "--locked", "--target", "wasm32-unknown-unknown",
                "--manifest-path", str(here / "Cargo.toml"), "--target-dir", str(target)], check=True)
wasm = target / "wasm32-unknown-unknown/release/buddy_library_web.wasm"
subprocess.run([os.environ.get("WASM_BINDGEN", "wasm-bindgen"), "--target", "web",
                "--no-typescript", "--out-name", "reports", "--out-dir", str(out), str(wasm)], check=True)
html = (here.parents[1] / "reports-web/index.html").read_text()
html = html.replace("dk2b · Reports", "Buddy · Run History").replace("dk2b match reports", "Run History")
html = html.replace("Report Server", "Run History").replace(">D.</div>", ">◆</div>")
(out / "index.html").write_text(html.replace("__REPORT_BUILD__", hashlib.sha256(wasm.read_bytes()).hexdigest()[:16]))
