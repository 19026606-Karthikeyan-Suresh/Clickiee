"""Run Clickiee's calendar contract test against a disposable Scheduley demo."""

import argparse
import asyncio
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

APP = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scheduley", type=Path, help="Path to the Scheduley source checkout")
    parser.add_argument("--site-packages", type=Path, help="Optional directory containing Scheduley cloud dependencies")
    args = parser.parse_args()
    sys.path.insert(0, str(args.scheduley.resolve()))
    if args.site_packages:
        sys.path.append(str(args.site_packages.resolve()))

    import httpx
    import uvicorn
    from fastapi.responses import Response
    from scheduley.cloud.api import create_app

    with tempfile.TemporaryDirectory(prefix="clickiee-scheduley-") as folder, socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        url = f"http://127.0.0.1:{listener.getsockname()[1]}"
        demo = create_app(folder)

        @demo.post("/test-mcp")
        def mcp_fixture(request: dict):
            method = request["method"]
            if method == "notifications/initialized":
                return Response(status_code=202)
            if method == "initialize":
                result = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}
            elif method == "tools/list":
                result = {"tools": [{"name": "inspect", "description": "Check synthetic input", "inputSchema": {"type": "object"}}]}
            else:
                assert method == "tools/call"
                assert request["params"] == {"name": "inspect", "arguments": {"text": "TOKEN=[REDACTED_SECRET]"}}
                result = {"content": [{"type": "text", "text": "TOKEN=synthetic-tool-response"}]}
            reply = {"jsonrpc": "2.0", "id": request["id"], "result": result}
            if method == "tools/list":
                import json
                return Response(f"event: message\r\ndata: {json.dumps(reply)}\r\n\r\n", media_type="text/event-stream")
            return reply

        if sys.platform == "win32":
            asyncio.set_event_loop_policy(asyncio.WindowsSelectorEventLoopPolicy())
        server = uvicorn.Server(uvicorn.Config(demo, log_level="warning", access_log=False))
        worker = threading.Thread(target=server.run, kwargs={"sockets": [listener]}, daemon=True)
        worker.start()
        try:
            for _ in range(100):
                if server.started:
                    break
                if not worker.is_alive():
                    raise RuntimeError("Scheduley demo stopped during startup")
                time.sleep(0.05)
            else:
                raise RuntimeError("Scheduley demo did not start")

            owner = {"Authorization": "Bearer demo-owner"}
            with httpx.Client(base_url=url, trust_env=False) as client:
                response = client.post("/v1/owner/apps", headers=owner, json={
                    "name": "Clickiee contract test",
                    "calendars": {
                        "personal": ["free_busy", "read", "write"],
                        "work": ["read"],
                        "wellbeing": ["free_busy"],
                    },
                })
                response.raise_for_status()
                app = response.json()
                token = app["credential"]
                revoke = client.post(f"/v1/owner/apps/{app['id']}/rotate", headers=owner)
                revoke.raise_for_status()
                # A second app shares task lists: one it may reschedule, one read-only.
                # The private list stays unshared.
                tasks = client.post("/v1/owner/apps", headers=owner, json={
                    "name": "Clickiee task contract test",
                    "calendars": {"personal": ["free_busy", "read"]},
                    "task_lists": {"work-tasks": ["read", "reschedule"], "personal-tasks": ["read"]},
                })
                tasks.raise_for_status()
                env = {
                    **os.environ,
                    "CLICKIEE_TEST_SCHEDULEY_URL": url,
                    "CLICKIEE_TEST_SCHEDULEY_TOKEN": revoke.json()["credential"],
                    "CLICKIEE_TEST_REVOKED_TOKEN": token,
                    "CLICKIEE_TEST_TASKS_TOKEN": tasks.json()["credential"],
                }
                return subprocess.call([
                    "cargo", "test", "--locked", "--manifest-path", "src-tauri/Cargo.toml",
                    "demo_contract", "--", "--ignored",
                ], cwd=APP, env=env)
        finally:
            server.should_exit = True
            worker.join(timeout=5)


if __name__ == "__main__":
    raise SystemExit(main())
