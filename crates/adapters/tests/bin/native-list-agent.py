"""只处理原生会话发现，记录请求和进程号以检查清理。"""

import json
import os
import signal
import sys
import time
from pathlib import Path

kind = sys.argv[1]
log = Path(os.environ["NATIVE_LIST_LOG"])
for line in sys.stdin:
    r = json.loads(line)
    method, params = r["method"], r.get("params", {})
    with log.open("a") as f:
        f.write(json.dumps({"pid": os.getpid(), "method": method, "params": params}) + "\n")
    if "id" not in r:
        continue
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities":
                  {"sessionCapabilities": {"list": {}, "resume": {}}}}
    elif method in ("thread/list", "session/list"):
        if os.environ.get("NATIVE_LIST_HANG") == "1":
            signal.signal(signal.SIGINT, signal.SIG_IGN)
            time.sleep(60)
        cwd, cursor = params["cwd"], params.get("cursor")
        if kind == "codex":
            def entry(id_, updated, **overrides):
                return {"id": id_, "cwd": cwd, "name": "Title", "preview": "A" * 250,
                        "source": "cli", "createdAt": 7, "updatedAt": updated, **overrides}
            result = {"data": [entry("older", 8)]} if cursor else {
                "data": [entry("newer", 9), entry("wrong-cwd", 12, cwd=str(Path(cwd) / ".anycon/worktrees/test")),
                         entry("child", 12, source={"subAgent": "review"}), entry("ephemeral", 12, ephemeral=True)],
                "nextCursor": "codex-next"}
        else:
            def entry(id_, updated, **overrides):
                return {"sessionId": id_, "title": id_, "cwd": cwd, "updatedAt": updated, **overrides}
            result = {"sessions": [entry("newer", "2026-01-02T00:01:01.250Z"), entry("unknown", None)]} if cursor else {
                "sessions": [entry("older", "2026-01-01T00:00:00Z"),
                             entry("wrong-cwd", None, cwd=str(Path(cwd) / ".anycon/worktrees/test"))],
                "nextCursor": "acp-next"}
    else:
        raise AssertionError(method)
    print(json.dumps({"jsonrpc": "2.0", "id": r["id"], "result": result}), flush=True)
