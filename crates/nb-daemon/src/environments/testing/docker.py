#!/usr/bin/env python3
"""Runs commands on this computer instead of in containers, for tests. A container has every path of this computer."""

import contextlib
import json
import os
import shutil
import signal
import subprocess
import sys

ALL = os.path.join(os.path.dirname(os.path.abspath(__file__)), "containers")
os.makedirs(ALL, exist_ok=True)
job, args = sys.argv[1], sys.argv[2:]


def about(name):
    return os.path.join(ALL, name + ".json")


def read(name):
    """What it was started with, and whether it runs."""
    try:
        with open(about(name)) as file:
            return json.load(file)
    except (OSError, ValueError):
        missing(name)


def write(name, args, runs):
    with open(about(name), "w") as file:
        json.dump({"args": args, "runs": runs}, file)


def label(args, name):
    return next((it.split("=", 1)[1] for it in args if it.startswith(name + "=")), "")


def missing(name):
    sys.stderr.write(f"Error: No such container: {name}\n")
    sys.exit(1)


def end_all(name):
    """Nothing in a container outlives it."""
    folder = os.path.join(ALL, name + ".works")
    for pid in map(int, os.listdir(folder) if os.path.isdir(folder) else []):
        try:
            os.killpg(pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
    shutil.rmtree(folder, ignore_errors=True)


if job == "version":
    print("29.0.0")
elif job == "build":
    open(os.path.join(ALL, args[args.index("-t") + 1] + ".image"), "w").close()
elif job == "images":
    names = [file.removesuffix(".image") for file in os.listdir(ALL) if file.endswith(".image")]
    print("\n".join(name.split(":", 1)[1] for name in names if f"reference={name.split(':', 1)[0]}" in args))
elif job == "image" and args[0] == "rm":
    try:
        os.remove(os.path.join(ALL, args[1] + ".image"))
    except FileNotFoundError:
        sys.stderr.write(f"Error response from daemon: No such image: {args[1]}\n")
        sys.exit(1)
elif job in ("image", "pull", "port"):
    print("ok" if job == "image" else "")
elif job == "container":
    found = read(args[-1])
    labels = [label(found["args"], f"nb-code.{name}") for name in ("chosen", "file", "changes")]
    print(str(found["runs"]).lower(), *labels)
elif job == "run":
    write(args[args.index("--name") + 1], args, True)
elif job in ("start", "stop"):
    last = os.path.join(ALL, args[-1] + ".last")
    if job == "stop" and os.path.exists(last):
        with open(last) as file:
            command = file.read()
        os.remove(last)
        subprocess.run([sys.executable, __file__, "exec", args[-1], "sh", "-c", command], check=True)
    if job == "stop":
        end_all(args[-1])
    write(args[-1], read(args[-1])["args"], job == "start")
elif job == "ps":
    wanted = args[args.index("--filter") + 1].removeprefix("label=")
    for file in os.listdir(ALL):
        if not file.endswith(".json"):
            continue
        try:
            started = json.load(open(os.path.join(ALL, file)))
        except (OSError, ValueError):
            continue
        if wanted in started["args"] and (started["runs"] or "-a" in args):
            print(file.removesuffix(".json"), label(started["args"], "nb-code.thread"))
elif job == "rename":
    for end in (".json", ".git", ".works"):
        if os.path.exists(os.path.join(ALL, args[0] + end)):
            os.rename(os.path.join(ALL, args[0] + end), os.path.join(ALL, args[1] + end))
elif job == "rm":
    read(args[-1])
    if os.path.exists(os.path.join(ALL, args[-1] + ".stuck")):
        sys.stderr.write("Error response from daemon: cannot remove container: device or resource busy\n")
        sys.exit(1)
    end_all(args[-1])
    os.remove(about(args[-1]))
    shutil.rmtree(os.path.join(ALL, args[-1] + ".git"), ignore_errors=True)
elif job == "exec":
    env, folder = dict(os.environ), "/"
    while args[0].startswith("-"):
        option = args.pop(0)
        if option == "-e":
            name, value = args.pop(0).split("=", 1)
            env[name] = value
        elif option == "-w":
            folder = args.pop(0)
        elif option == "-u":
            args.pop(0)
    name = args.pop(0)
    started = read(name)
    if not started["runs"]:
        sys.stderr.write(f"Error response from daemon: container {name} is not running\n")
        sys.exit(1)
    for mount in started["args"]:
        # The one folder that has another name in there.
        if mount.startswith("type=bind,") and mount.endswith(f",target={folder}"):
            folder = mount.split("source=", 1)[1].split(",", 1)[0]
        # Git's folder of a container is its own, but in the same place.
        if mount.startswith("type=bind,") and mount.endswith("/.git,readonly"):
            copy = os.path.dirname(mount.split("source=", 1)[1].split(",", 1)[0])
            with open(os.path.join(copy, ".git")) as file:
                outside = file.read().removeprefix("gitdir:").strip()
            inside = os.path.join(ALL, name + ".git")
            args = [inside if it == outside else it for it in args]
            env.update(GIT_DIR=inside, GIT_WORK_TREE=copy)
    env.update(it.split("=", 1) for it in started["args"] if it.startswith("GIT_CONFIG_"))
    env["PATH"] = os.path.join(os.path.dirname(ALL), "bin") + ":" + env["PATH"]
    # A login would set the path again.
    args = ["-c" if it == "-lc" else it for it in args]
    # Stopping `docker exec` doesn't stop what it started.
    work = subprocess.Popen(args, cwd=folder if os.path.isdir(folder) else "/", env=env, start_new_session=True)
    if os.name == "nt":
        sys.exit(work.wait())
    note = os.path.join(ALL, name + ".works", str(work.pid))
    os.makedirs(os.path.dirname(note), exist_ok=True)
    open(note, "w").close()
    code = work.wait()
    try:
        # What it left there goes on until the container ends.
        os.killpg(work.pid, 0)
    except ProcessLookupError:
        with contextlib.suppress(FileNotFoundError):
            os.remove(note)
    except PermissionError:
        pass
    sys.exit(code)
