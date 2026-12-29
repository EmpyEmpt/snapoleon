"""Package only the embedded Sokol reader's credits and linked dependencies."""

import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile


root = Path(__file__).resolve().parents[2]
output = Path(sys.argv[1]).resolve()
arch = sys.argv[2] if len(sys.argv) > 2 else os.getenv("SNAPOLEON_WINDOWS_ARCH")
if arch:
    target = {"x64": "x86_64", "arm64": "aarch64"}[arch] + "-pc-windows-msvc"
else:
    info = subprocess.check_output(["rustc", "-vV"], text=True)
    target = next(line.split()[1] for line in info.splitlines() if line.startswith("host:"))

# The upstream collector parses cargo tree output. CI normally forces ANSI colors.
os.environ["CARGO_TERM_COLOR"] = "never"
metadata = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
    cwd=root,
))
sokol, = (Path(p["manifest_path"]).parent for p in metadata["packages"] if p["name"] == "sokol-ocr")
tools = runpy.run_path(str(sokol / "tools/macos_resources.py"))

with tempfile.TemporaryDirectory() as work:
    notices = Path(work) / "Notices"
    # Use the pinned collector without staging Core ML models or external packs.
    tools["notices"](notices, [target], runtime_only=True)
    training = sokol / "models/PrimaryTraining"
    for name in tools["primary_credits"](training, tools["read"](sokol / "models/cpu.json")):
        dest = notices / "Primary" / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(training / name, dest)
    tools["cargo_notices"](root, "sokol-ocr", [target], notices)
    print(shutil.make_archive(str(output / "Sokol-Notices"), "zip", notices))
