"""Collect notices from the exact Cargo dependency versions in the WASM build."""

import json
from pathlib import Path
import subprocess
import sys

cargo, destination = sys.argv[1:]
target = "wasm32-wasip1"
tree = subprocess.check_output(
    [cargo, "tree", "--locked", "--target", target, "--edges", "normal",
     "--prefix", "none", "--format", "{p}"], text=True,
)
packages = json.loads(subprocess.check_output(
    [cargo, "metadata", "--locked", "--filter-platform", target, "--format-version", "1"],
    text=True,
))["packages"]
used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}

with Path(destination).open("w", encoding="utf-8") as notices:
    for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
        name, version = package["name"], package["version"]
        if not package["source"] or (name, f"v{version}") not in used:
            continue
        root = Path(package["manifest_path"]).parent
        print(f"\n{name} {version} · {package['license']}", file=notices)
        print(package["repository"] or f"https://crates.io/crates/{name}/{version}", file=notices)
        files = set()
        for pattern in ("LICENSE*", "COPYING*", "COPYRIGHT*", "NOTICE*"):
            files.update(root.glob(pattern))
        if package["license_file"]:
            files.add(root / package["license_file"])
        if name == "lcms2-sys":
            files.add(root / "vendor/LICENSE")
        for notice in sorted(files):
            if notice.is_file():
                print(f"\n{notice.relative_to(root)}\n", file=notices)
                print(notice.read_text(encoding="utf-8"), file=notices)
