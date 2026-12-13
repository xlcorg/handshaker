#!/usr/bin/env python3
"""Check one agent send and its manual rerun in the current control-app window."""

import json
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import select
import subprocess
import threading
import time

import hsdrv as ui

ADDRESS = ("127.0.0.1", 18765)
TARGET = f"http://{ADDRESS[0]}:{ADDRESS[1]}/control-app"
CLIENT = "control-app"


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def fixture(data, catalog):
    requests, envs = catalog["requests"], catalog["environments"]
    check(len(requests) == len(envs) == 1, "Allow only Agent probe and staging")
    request, env = requests[0], envs[0]
    check(env["name"] == "staging" and request["name"] == "Agent probe", "Unexpected grants")
    # The MCP display URL omits query parameters. Check the exact saved fixture.
    path = data / "collections" / (request["collection_id"] + ".json")
    items = json.loads(path.read_text())["data"]["items"]
    item = next((i for i in items if i["id"] == request["id"]), {})
    expected = dict(protocol="http", method="GET", url_template=TARGET, query=[],
                    headers=[], auth={"kind": "off"}, body={"kind": "none"})
    check(all(item.get(k) == v for k, v in expected.items()), "Use the plain loopback fixture in mcp-server.md")
    return {"request_id": request["id"], "env": env["id"]}


def drive(session, data, evidence, proxy, release, hits):
    def send(method, params, number=None):
        msg = dict(jsonrpc="2.0", method=method, params=params)
        if number is not None:
            msg["id"] = number
        proxy.stdin.write(json.dumps(msg) + "\n")
        proxy.stdin.flush()

    def receive(number):
        check(select.select([proxy.stdout], [], [], 12)[0], "Proxy response timed out")
        reply = json.loads(proxy.stdout.readline())
        check(reply.get("id") == number and "result" in reply, "Unexpected MCP response")
        result = reply["result"]
        check(not result.get("isError"), "MCP refused the call. Check the test profile and grants")
        return result

    def wait(expression):
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            if ui.eval_json(session, "return !!(" + expression + ")"):
                return
            time.sleep(0.08)
        raise RuntimeError(f"Window did not reach {expression}")

    badge = 'document.querySelector("[data-testid=agent-badge]")'
    rows = 'document.querySelectorAll("[data-testid=history-row-open]")'
    mark = 'querySelector("[data-testid=history-agent-badge]")'
    wait(f"!{badge}")
    send("initialize", dict(protocolVersion="2025-11-25", capabilities={},
                            clientInfo=dict(name=CLIENT, version="1")), 1)
    receive(1)
    send("notifications/initialized", {})
    wait(f'{badge}?.dataset.state === "connected"')
    ui.screenshot(session, evidence / "agent-idle.png")
    send("tools/call", {"name": "list_requests", "arguments": {}}, 2)
    args = fixture(data, receive(2)["structuredContent"])
    send("tools/call", {"name": "send_request", "arguments": args}, 3)
    wait(f'{badge}?.dataset.state === "running" && {badge}.querySelector("[data-active=true]")')
    ui.screenshot(session, evidence / "agent-running.png")
    release.set()
    check(receive(3)["structuredContent"]["status"]["code"] == 200, "Expected HTTP 200")
    wait(f'{badge}?.dataset.state === "connected" && {rows}[0]?.{mark}?.title.includes("{CLIENT}")')
    wait(f'{rows}[0].getAttribute("aria-label").includes("{CLIENT}")')
    check(len(hits) == 1, "Expected exactly one agent request")
    proxy.stdin.close()
    check(proxy.wait(timeout=5) == 0, "Proxy failed on EOF")
    wait(f"!{badge}")
    # Select the attributed row itself in case another call arrived on top.
    ui.click(session, (
        'xpath=//li[.//*[@data-testid="history-agent-badge" '
        f'and contains(@title,"{CLIENT}")]][1]//button[@data-testid="history-row-rerun"]'
    ))
    wait(f'!{rows}[0]?.{mark} && {rows}[1]?.{mark}?.title.includes("{CLIENT}")')
    wait(f'{rows}[0].innerText.includes("200")')
    check(hits == ["/control-app", "/control-app"], "Expected one manual rerun")
    ui.screenshot(session, evidence / "agent-history.png")
    print(f"Verified the agent send and manual rerun. Evidence in {evidence}")


def main():
    ui.doctor()
    run, session = ui.load_session()
    data = Path(session["dataDir"]).resolve()
    check(data == run.resolve() / "xdg" / ui.IDENTIFIER, "Expected an isolated profile")
    hits = []
    release = threading.Event()

    class Echo(BaseHTTPRequestHandler):
        def do_GET(self):
            self.close_connection = True
            hits.append(self.path)
            self.send_response(200 if release.wait(12) else 504)
            self.end_headers()

    with HTTPServer(ADDRESS, Echo) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            cmd = [ui.APP.with_name("handshaker-mcp"), "--data-dir", data]
            with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proxy:
                try:
                    drive(session, data, Path(session["evidence"]), proxy, release, hits)
                finally:
                    if proxy.poll() is None:
                        proxy.kill()
        finally:
            release.set()
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
