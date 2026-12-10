"""Opt-in real Claude test fixture. Record init frames and bridge MCP to the test WorkspaceCaller."""
import json
import os
import socket
import subprocess
import sys
import threading

mode, *args = sys.argv[1:]

if mode == "claude":
    with subprocess.Popen(args, stdin=sys.stdin, stdout=subprocess.PIPE) as cli:
        for line in cli.stdout:
            try:
                msg = json.loads(line)
            except ValueError:
                msg = {}
            if msg.get("type") == "system" and msg.get("subtype") == "init":
                with open(os.environ["ANYCON_TEST_CLAUDE_INIT"], "a", encoding="utf-8") as log:
                    log.write(json.dumps({key: msg.get(key) for key in ("tools", "agents", "model")}) + "\n")
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()
        sys.exit(cli.wait())

tools = json.loads(os.environ["ANYCON_TEST_WORKSPACE_TOOLS"])
pending = {}
lock = threading.Lock()


def reply(request_id, result):
    print(json.dumps({"jsonrpc": "2.0", "id": request_id, "result": result}), flush=True)


def call(request_id, params, conn):
    try:
        with conn, conn.makefile("rb") as wire:
            conn.sendall(json.dumps(params).encode() + b"\n")
            line = wire.readline()
            with lock:
                if pending.pop(request_id, None) is not None and line:
                    reply(request_id, json.loads(line))
    except OSError:
        with lock:
            pending.pop(request_id, None)


for line in sys.stdin:
    msg = json.loads(line)
    method, request_id, params = msg.get("method"), msg.get("id"), msg.get("params", {})
    if method == "initialize":
        with lock:
            reply(request_id, {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                               "serverInfo": {"name": "workspace", "version": "1"}})
    elif method == "tools/list":
        with lock:
            reply(request_id, {"tools": tools})
    elif method == "tools/call":
        conn = socket.create_connection(("127.0.0.1", int(os.environ["ANYCON_TEST_WORKSPACE_PORT"])), timeout=5)
        conn.settimeout(None)
        with lock:
            pending[request_id] = conn
        threading.Thread(target=call, args=(request_id, params, conn), daemon=True).start()
    elif method == "notifications/cancelled":
        with lock:
            conn = pending.pop(params["requestId"], None)
            if conn is not None:
                conn.shutdown(socket.SHUT_RDWR)
    elif method == "ping":
        with lock:
            reply(request_id, {})
