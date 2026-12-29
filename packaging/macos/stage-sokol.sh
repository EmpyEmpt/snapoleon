#!/usr/bin/env bash
# Stage the same Sokol readers and notices for bundle.sh and the universal DMG.
# Run after building the requested Rust targets, before signing.
set -euo pipefail

if (( $# < 2 )) || [[ -z "$1" ]]; then
  echo "Usage: $0 RESOURCES TARGET [TARGET ...]" >&2
  exit 2
fi
resources="$1"
shift

# Resolve the exact source chosen by Cargo, including its matching packaging
# tool. The models are independent of architecture, so only one query is needed.
root="$(cd "$(dirname "$0")/../.." && pwd -P)"
sokol_root="$(
  cargo metadata --manifest-path "$root/Cargo.toml" --locked --format-version 1 --filter-platform "$1" |
    python3 -I -c '
import json, sys
from pathlib import Path
matches = [Path(p["manifest_path"]).parent for p in json.load(sys.stdin)["packages"] if p["name"] == "sokol-ocr"]
if len(matches) != 1:
    sys.exit("Expected exactly one locked sokol-ocr dependency")
print(matches[0])
'
)"

# Unset selects the release readers. An explicit empty setting selects only
# the embedded model and its notices.
helper="$sokol_root/tools/macos_resources.py"
SOKOL_PACKS_DIR="${SNAPOLEON_SOKOL_PACKS-$sokol_root/models/v4/SokolPacks}" \
  python3 -I "$helper" --runtime-only sokol-ocr "$resources" "$@"

# objc2 publishes the license texts at the monorepo level.
cp "$root/LICENSE-APACHE" "$root/LICENSE-MIT" \
  "$root/assets/fonts/Inter-LICENSE.txt" "$root/assets/fonts/JetBrainsMono-OFL.txt" \
  "$root/crates/snap-ui/assets/Phosphor-LICENSE.txt" \
  "$root/packaging/macos/notices/objc2-0.5-MIT.txt" "$root/packaging/macos/notices/objc2-0.6-LICENSE.md" \
  "$resources/Notices/"

# The app links a different dependency graph than the standalone Sokol CLI.
# Include the notices for both slices and record the files we actually ship.
python3 -I - "$helper" "$root" "$resources" "$@" <<'PY'
import json
from pathlib import Path
import runpy
import sys

helper, root, resources = map(Path, sys.argv[1:4])
tools = runpy.run_path(str(helper))
notices = resources / "Notices"
tools["cargo_notices"](root, "snapoleon", sys.argv[4:], notices)

digest = tools["sha"]
manifest = resources / "SokolBuild.json"
receipt = json.loads(manifest.read_bytes())
receipt.pop("runtime_only", None)
receipt.update(product="snapoleon", cargo_lock_sha256=digest(root / "Cargo.lock"))
receipt["notices_sha256"] = {
    path.relative_to(resources).as_posix(): digest(path)
    for path in sorted(notices.rglob("*")) if path.is_file()
}
manifest.write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n", encoding="utf-8")
PY
