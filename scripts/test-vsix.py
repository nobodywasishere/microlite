"""Run the real editor worker tests with only assets from a packaged VSIX."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import zipfile

if len(sys.argv) != 2:
    raise SystemExit("usage: python3 scripts/test-vsix.py extension/microlite-VERSION.vsix")

root = Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory() as directory, zipfile.ZipFile(sys.argv[1]) as archive:
    for name in archive.namelist():
        if name.startswith("extension/") and not name.startswith("extension/test/"):
            archive.extract(name, directory)
    suite = "extension/test/worker.mjs"
    for name in (suite, "tests/read-order.json"):
        target = Path(directory) / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(root / name, target)
    subprocess.run(["node", "--test", suite], cwd=directory, check=True)
