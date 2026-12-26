#!/usr/bin/env python3
"""nb: use NB Code from any machine. Python 3.8+, no packages.

  python3 nb.py tools                          list the tools
  python3 nb.py call <tool> ['{"json":"args"}']  call one; '-' reads the JSON from stdin
  python3 nb.py mcp                            stdio MCP server for agents that can't use HTTP MCP

Pictures from `call` are saved under ./nb-media (or $NB_MEDIA) and printed as paths.

NB_CODE_URL  NB Code's address. Default: __NB_CODE_URL__
NB_CODE_SSH  Reach it through an SSH host on the tailnet, e.g. NB_CODE_SSH=my-server on a cloud VM.
"""
import base64
import concurrent.futures
import http.client
import json
import os
import pathlib
import socket
import ssl
import subprocess
import sys
import threading
import time
import urllib.parse

URL = os.environ.get("NB_CODE_URL", "__NB_CODE_URL__").rstrip("/")
TIMEOUT = 900


def key_headers(host):
    """On NB Code's own computer its programs show a key, which stays there. Elsewhere its owner allows the machine."""
    folder = pathlib.Path(os.environ.get("NB_CODE_HOME") or pathlib.Path.home() / ".nb-code")
    if host not in ("127.0.0.1", "localhost", "::1"):
        return {}
    try:
        return {"X-NB-Key": json.loads((folder / "access-key.json").read_text())}
    except OSError:
        return {}


class Tunnel:
    """`ssh -L` to NB Code, open for the life of this process. TLS still checks the real host name."""

    def __init__(self, ssh_host, host, port):
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            self.port = probe.getsockname()[1]
        self.process = subprocess.Popen(
            ["ssh", "-N", "-o", "BatchMode=yes", "-o", "ExitOnForwardFailure=yes",
             "-L", f"127.0.0.1:{self.port}:{host}:{port}", ssh_host],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        for _ in range(100):
            if self.process.poll() is not None:
                raise SystemExit(f"nb: could not open a tunnel through {ssh_host}")
            try:
                socket.create_connection(("127.0.0.1", self.port), 1).close()
                return
            except OSError:
                time.sleep(0.1)
        self.close()
        raise SystemExit(f"nb: the tunnel through {ssh_host} did not open")

    def close(self):
        self.process.terminate()


class Client:
    def __init__(self):
        parsed = urllib.parse.urlsplit(URL)
        self.secure = parsed.scheme == "https"
        self.host = parsed.hostname
        self.port = parsed.port or (443 if self.secure else 80)
        self.authority = parsed.netloc
        ssh_host = os.environ.get("NB_CODE_SSH")
        self.tunnel = Tunnel(ssh_host, self.host, self.port) if ssh_host else None
        self.running = {}

    def close(self):
        if self.tunnel:
            self.tunnel.close()

    def connect(self):
        """Waits a little when nothing answers, because NB Code may be restarting after an update."""
        address = ("127.0.0.1", self.tunnel.port) if self.tunnel else (self.host, self.port)
        deadline = time.monotonic() + 10
        while True:
            try:
                return socket.create_connection(address, 15)
            except ConnectionRefusedError:
                if time.monotonic() > deadline:
                    raise RuntimeError(f"nothing answers at {URL}. Start NB Code, then try again") from None
                time.sleep(0.3)

    def cancel(self, request_id):
        """Closing the connection stops the work in NB Code."""
        stream = self.running.pop(json.dumps(request_id), None)
        if stream:
            stream.shutdown(socket.SHUT_RDWR)

    def rpc(self, message):
        connection = http.client.HTTPConnection(self.host, self.port, timeout=TIMEOUT)
        stream = self.connect()
        stream.settimeout(TIMEOUT)
        if self.secure:
            stream = ssl.create_default_context().wrap_socket(stream, server_hostname=self.host)
        connection.sock = stream
        key = json.dumps(message.get("id")) if isinstance(message, dict) else None
        self.running[key] = stream
        try:
            connection.request("POST", "/api/mcp", json.dumps(message).encode(),
                               {"Content-Type": "application/json", "Host": self.authority, **key_headers(self.host)})
            response = connection.getresponse()
            body = response.read()
        finally:
            self.running.pop(key, None)
            connection.close()
        if response.status == 202:
            return None
        if response.status != 200:
            raise RuntimeError(f"HTTP {response.status}: {body.decode('utf-8', 'replace')[:400]}")
        return json.loads(body)


def result_of(client, method, params=None):
    reply = client.rpc({"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}})
    if "error" in reply:
        raise RuntimeError(reply["error"].get("message", "unknown error"))
    return reply["result"]


def call(client, name, arguments):
    result = result_of(client, "tools/call", {"name": name, "arguments": arguments})
    for index, block in enumerate(result["content"]):
        if block["type"] == "text":
            print(block["text"])
        elif block["type"] == "image":
            folder = pathlib.Path(os.environ.get("NB_MEDIA", "nb-media")).resolve()
            folder.mkdir(parents=True, exist_ok=True)
            suffix = "png" if block["mimeType"].endswith("png") else "jpg"
            path = folder / f"{name}-{int(time.time() * 1000)}-{index}.{suffix}"
            path.write_bytes(base64.b64decode(block["data"]))
            print(f"picture: {path}")
    return 1 if result.get("isError") else 0


def serve_stdio(client):
    """Requests run side by side, so a long wait doesn't hold up the next call."""
    lock = threading.Lock()

    def send(reply):
        with lock:
            print(json.dumps(reply), flush=True)

    def failure(request_id, code, text):
        return {"jsonrpc": "2.0", "id": request_id, "error": {"code": code, "message": text}}

    cancelled = set()

    def answer(message):
        request_id = message.get("id") if isinstance(message, dict) else None
        try:
            reply = client.rpc(message)
        except (OSError, RuntimeError, ValueError, http.client.HTTPException) as error:
            reply = failure(request_id, -32000, f"NB Code is unreachable: {error}")
        if reply is not None and json.dumps(request_id) not in cancelled:
            send(reply)

    with concurrent.futures.ThreadPoolExecutor(16) as pool:
        for line in sys.stdin.buffer:
            if not line.strip():
                continue
            try:
                message = json.loads(line)
            except ValueError as error:
                send(failure(None, -32700, f"Parse error: {error}"))
                continue
            if isinstance(message, dict) and message.get("method") == "notifications/cancelled":
                request_id = message.get("params", {}).get("requestId")
                cancelled.add(json.dumps(request_id))
                client.cancel(request_id)
            else:
                pool.submit(answer, message)
    return 0


def main(argv):
    command = argv[0] if argv else "help"
    if command not in ("tools", "call", "mcp") or (command == "call" and len(argv) < 2):
        print(__doc__)
        return 0 if command in ("help", "-h", "--help") else 2
    # A Windows console would otherwise refuse some characters.
    sys.stdout.reconfigure(encoding="utf-8")
    client = Client()
    try:
        if command == "mcp":
            return serve_stdio(client)
        if command == "tools":
            for tool in result_of(client, "tools/list")["tools"]:
                print(f"{tool['name']:<24} {tool['description'].splitlines()[0][:150]}")
            return 0
        raw = argv[2] if len(argv) > 2 else "{}"
        return call(client, argv[1], json.loads(sys.stdin.buffer.read() if raw == "-" else raw))
    except (OSError, RuntimeError, ValueError) as error:
        print(f"nb: {error}", file=sys.stderr)
        return 1
    finally:
        client.close()


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
