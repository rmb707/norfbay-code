#!/usr/bin/env python3
"""Speaks like Claude Code. It does what comes after `run:` in a message and answers with what that printed. When its
settings say so, it asks before that. A command that ends with 75 has used up the plan."""

import json
import os
import subprocess
import sys

args = sys.argv[1:]
session = args[args.index("--resume") + 1] if "--resume" in args else f"session-{os.getpid()}"
settings = json.loads(args[args.index("--settings") + 1]) if "--settings" in args else {}
asks = "Bash" in settings.get("permissions", {}).get("ask", [])
log = os.path.join(os.environ.get("CLAUDE_CONFIG_DIR", os.path.expanduser("~/.claude")), "projects", "copy", session + ".jsonl")


def say(**event):
    print(json.dumps({"session_id": session, **event}), flush=True)


say(type="system", subtype="init", model="m")
for line in sys.stdin:
    event = json.loads(line)
    if event.get("type") != "user":
        continue
    content = event["message"]["content"]
    text = content if isinstance(content, str) else content[-1]["text"]
    os.makedirs(os.path.dirname(log), exist_ok=True)
    before = open(log).read().count("\n") if os.path.exists(log) else 0
    with open(log, "a") as file:
        file.write(json.dumps({"heard": text}) + "\n")
    command = text.split("run: ", 1)[-1].split("\n")[0]
    if asks:
        wish = {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": command}}
        say(type="control_request", request_id="1", request=wish)
        if json.loads(sys.stdin.readline())["response"]["response"]["behavior"] != "allow":
            command = "echo refused"
    done = subprocess.run(["bash", "-c", command], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
    answer = f"{before} before. {done.stdout.decode().strip()}"
    if done.returncode == 75:
        say(type="result", subtype="success", is_error=True, result="You've hit your session limit · resets 3:30pm (UTC)")
        sys.exit(1)
    say(type="assistant", message={"content": [{"type": "text", "text": answer}]})
    say(type="result", subtype="success", is_error=False, result=answer, usage={"input_tokens": 1, "output_tokens": 1})
    break
