"""Rents folders of this computer instead of machines, for tests."""

import datetime
import glob
import json
import os
import shutil
import subprocess
import sys
import time

ALL = os.path.join(os.path.dirname(os.path.abspath(__file__)), "machines")
job, args = sys.argv[1], sys.argv[2:]


def about(name):
    return os.path.join(ALL, name, "about.json")


def option(name):
    return args[args.index(name) + 1]


def later():
    until = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(hours=2)
    return until.isoformat().replace("+00:00", "Z")


if job == "list":
    print(json.dumps({"hosts": [json.load(open(path)) for path in glob.glob(about("*"))]}))
elif job == "limits":
    print(json.dumps({"remainingHours": 100}))
elif job == "create":
    home = os.path.join(ALL, args[0], "home")
    os.makedirs(home)
    with open(about(args[0]) + ".new", "w") as file:
        json.dump({"task": args[0], "parent": option("--parent"), "phase": "active"}, file)
    os.rename(about(args[0]) + ".new", about(args[0]))
    print(json.dumps({"task": args[0], "auto_stop_utc": later()}))
elif job == "connect":
    home = os.path.join(ALL, args[0], "home")
    os.makedirs(os.path.join(home, "bin"), exist_ok=True)
    shutil.copy(os.path.join(os.path.dirname(ALL), "claude"), os.path.join(home, "bin", "claude"))
    with open(os.path.join(home, ".profile"), "w") as file:
        file.write('export PATH="$HOME/bin:/usr/bin:/bin:/usr/sbin:/sbin" ANTHROPIC_BASE_URL=MODELS ANTHROPIC_AUTH_TOKEN=theirs\n')
    print("{}")
elif job == "extend":
    print(json.dumps({"task": args[0], "auto_stop_utc": later()}))
elif job == "stop":
    shutil.rmtree(os.path.join(ALL, args[0]))
    print("{}")
elif job == "ssh":
    folder = os.path.join(ALL, args[0])
    if not os.path.isdir(folder) or os.path.exists(os.path.join(folder, "unreachable")):
        sys.stderr.write("ssh: connect to host: Connection refused\n")
        sys.exit(255)
    env = {**os.environ, "HOME": os.path.join(folder, "home"), "NB_AWAY_ROOT": os.path.join(folder, "root")}
    # On another computer nobody here can find or end what runs, so it isn't started below this program.
    done = os.path.join(folder, f"code-{os.getpid()}")
    if not os.fork():
        if not os.fork():
            os.setsid()
            code = subprocess.call(["sh", "-c", args[-1]], env=env)
            with open(done + ".new", "w") as file:
                file.write(str(code))
            os.rename(done + ".new", done)
        os._exit(0)
    os.wait()
    # A test makes this file to cut the connection. What runs there only notices by itself.
    cut = os.path.join(folder, "root", "cut")
    while not os.path.exists(done):
        if os.path.exists(cut):
            os.remove(cut)
            sys.exit(255)
        if not os.path.isdir(folder):
            sys.exit(255)
        time.sleep(0.02)
    sys.exit(int(open(done).read()))
