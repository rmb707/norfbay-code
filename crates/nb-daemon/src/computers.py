"""How busy a computer is and which coding agents it has, as one line of JSON. NB Code runs it here, and over SSH on the
computers its agents may use. It puts `AGENTS`, their commands, in front."""

import json
import os
import re
import shutil
import subprocess
import sys
import time


def said(*command):
    return subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=10).stdout.decode()


def ticks():
    with open("/proc/stat") as file:
        count = [int(it) for it in file.readline().split()[1:]]
    # The fourth is doing nothing, and the fifth is waiting for a disk.
    return sum(count[:8]), sum(count[3:5])


def measured():
    if sys.platform == "darwin":
        # The second line is about the last second. Three averages of the load come after what the processors did.
        busy = 100 - int(said("iostat", "-n", "0", "-c", "2", "-w", "1").split("\n")[-2].split()[2])
        pages = dict(re.findall(r"Pages (free|inactive|speculative|purgeable): +(\d+)", said("vm_stat")))
        free = sum(map(int, pages.values())) * os.sysconf("SC_PAGE_SIZE")
        memory = int(said("sysctl", "-n", "hw.memsize"))
    else:
        (before, idle), _, (after, later) = ticks(), time.sleep(1), ticks()
        busy = round(100 - 100 * (later - idle) / max(1, after - before))
        with open("/proc/meminfo") as file:
            kept = {row.split(":")[0]: int(row.split()[1]) * 1024 for row in file if row.endswith("kB\n")}
        memory, free = kept["MemTotal"], kept.get("MemAvailable", kept["MemFree"])
    return {"cores": os.cpu_count(), "cpu_percent": busy, "memory_gb": round(memory / 2**30), "memory_free_gb": round(free / 2**30, 1)}


# What Linux sees in a virtual machine isn't how busy the computer is. Its owner can put a program there that knows better.
own = shutil.which("nb-load")
if len(sys.argv) > 1:
    # NB Code itself knows best which agents it can start here.
    print(json.dumps(measured()))
    sys.exit()
if own:
    done = subprocess.run([own], stdout=subprocess.PIPE)
    if done.returncode:
        sys.exit(done.returncode)
    about = json.loads(done.stdout)
else:
    about = measured()
print(json.dumps({**about, "coding_agents": [it for it in AGENTS if shutil.which(it)]}))
