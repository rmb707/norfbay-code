"""Run by install.ps1. `runtime`: the private Python is the pinned one and loads nothing from elsewhere.
`writes <result> <folder>...`: a program without administrator rights can't write to these folders."""
import json
import os
from pathlib import Path
import subprocess
import sys


def runtime():
    import PIL
    from PIL import ImageGrab  # noqa: F401 (the worker needs it)
    root = Path(__file__).resolve().parent
    manifest = json.loads((root / "runtime-manifest.json").read_text())
    assert sys.version.split()[0] == manifest["python"]["version"], sys.version
    assert PIL.__version__ == manifest["pillow"]["version"], PIL.__version__
    assert "site" not in sys.modules, "the site module is loaded"
    assert all(Path(path).resolve().is_relative_to(root) for path in sys.path), sys.path


def writes(result, folders):
    whoami = str(Path(os.environ["SystemRoot"]) / "System32/whoami.exe")
    writable = []
    for folder in folders:
        probe = Path(folder) / f"nb-probe-{os.getpid()}"
        try:
            probe.write_text("probe")
            probe.unlink()
            writable.append(folder)
        except PermissionError:
            pass
    # S-1-16-8192 is the level of a program that was started without administrator rights.
    limited = "S-1-16-8192" in subprocess.check_output([whoami, "/groups"], text=True)
    part = Path(result + ".part")
    part.write_text(json.dumps({"limited": limited, "writable": writable}), encoding="utf-8")
    part.replace(result)


if __name__ == "__main__":
    if sys.argv[1] == "runtime":
        runtime()
    else:
        writes(sys.argv[2], sys.argv[3:])
