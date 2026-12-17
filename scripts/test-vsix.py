"""Run the real editor worker tests with only assets from a packaged VSIX."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import zipfile

if len(sys.argv) != 2:
    raise SystemExit("usage: python3 scripts/test-vsix.py extension/microlite-VERSION.vsix")

suite = Path(__file__).resolve().parents[1] / "extension/test/worker.mjs"
with tempfile.TemporaryDirectory() as directory, zipfile.ZipFile(sys.argv[1]) as archive:
    for name in archive.namelist():
        if name.startswith("extension/") and not name.startswith("extension/test/"):
            archive.extract(name, directory)
    test = Path(directory) / "extension/test/worker.mjs"
    test.parent.mkdir()
    shutil.copyfile(suite, test)
    subprocess.run(["node", "--test", test], cwd=directory, check=True)
