#!/usr/bin/env python3
"""Reaches folders of this computer instead of other computers, for tests."""

import os
import shutil
import subprocess
import sys

ALL = os.path.join(os.path.dirname(os.path.abspath(__file__)), "hosts")
args = sys.argv[1:]
host = args[args.index("--") + 1]
folder = os.path.join(ALL, host)
if "-O" in args:
    sys.exit(0)
if os.path.exists(os.path.join(folder, "unreachable")):
    sys.stderr.write(f"ssh: connect to host {host} port 22: Connection refused\n")
    sys.exit(255)
home = os.path.join(folder, "home")
if not os.path.isdir(home):
    os.makedirs(os.path.join(home, ".ssh"))
    os.makedirs(os.path.join(home, "bin"))
    with open(os.path.join(home, ".ssh", "config"), "w") as file:
        file.write("# theirs\n")
    shutil.copy(os.path.join(os.path.dirname(ALL), "claude"), os.path.join(home, "bin", "claude"))
    with open(os.path.join(home, ".profile"), "w") as file:
        file.write('export PATH="$HOME/bin:/usr/bin:/bin:/usr/sbin:/sbin"\n')
        # As Windows with Cygwin does at a login.
        file.write('if [ -n "$CHERE_INVOKING" ]; then unset CHERE_INVOKING; else cd "$HOME"; fi\n')
env = {name: value for name, value in os.environ.items() if not name.startswith(("NB_", "CLAUDE_"))}
sys.exit(subprocess.call(["sh", "-c", args[-1]], env={**env, "HOME": home}))
