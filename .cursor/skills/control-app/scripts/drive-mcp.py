#!/usr/bin/env python3
"""Drive the handshaker-mcp stdio server over real MCP JSON-RPC.

The server is the compiled `handshaker-mcp` binary. This script builds it
when needed, gives it an isolated data directory, and speaks newline-delimited
JSON-RPC on its stdin/stdout. It does not open the Tauri window.

    .cursor/skills/control-app/scripts/drive-mcp.py doctor
    .cursor/skills/control-app/scripts/drive-mcp.py drive
    .cursor/skills/control-app/scripts/drive-mcp.py cleanup

`doctor` handshakes, checks `serverInfo`, `instructions`, and `tools/list`,
and checks that a missing `mcp_config.json` refuses `list_requests` with
`isError: true` without creating the file.
`drive` runs the allowlist, redaction, truncation, live-reload, history,
bundle, cancellation, and (when the echo example is built) reflection
scenarios. Refusals are `isError: true` tool results.
`cleanup` signals processes recorded in `/tmp/handshaker-verify/mcp-current`
whose `/proc` cmdline still contains `handshaker-mcp` or `echo_server`.

Evidence stays under the run directory printed as `evidence: ...`.
The symlink `/tmp/handshaker-verify/mcp-current` points at the latest run.
"""

from __future__ import annotations

import argparse
import json
import os
import signal
import socket
import subprocess
import sys
import threading
import time
import uuid
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

VERIFY_ROOT = Path("/tmp/handshaker-verify")
PROTOCOL_VERSION = "2025-11-25"
ECHO_BODY = "0123456789HELLO"
SECRETS = (
    "env-secret-value",
    "stage-secret-value",
    "collection-secret-value",
    "header-secret",
    "response-secret",
    "cookie-secret",
    "api-secret",
    "proxy-secret",
    "custom-secret",
    "bundle-secret-value",
)

# crates/handshaker-core/src/mcp.rs — environment_id is UUID v5 of the name
# under UUID v5 of NAMESPACE_URL + "https://handshaker.app/mcp-env".
_ENV_NAMESPACE = uuid.uuid5(uuid.NAMESPACE_URL, "https://handshaker.app/mcp-env")

CHILDREN: list[subprocess.Popen] = []
CHILD_LOCK = threading.Lock()


def environment_id(name: str) -> str:
    return str(uuid.uuid5(_ENV_NAMESPACE, name))


def uid(n: int) -> str:
    return str(uuid.UUID(int=n))


def repo_root() -> Path:
    for parent in Path(__file__).resolve().parents:
        if (parent / "crates" / "handshaker-mcp" / "Cargo.toml").is_file():
            return parent
    sys.exit("drive-mcp: cannot find the handshaker repo root")


ROOT = repo_root()


def target_dir() -> Path:
    override = os.environ.get("CARGO_TARGET_DIR", "").strip()
    return Path(override) if override else ROOT / "target"


def fail(message: str) -> None:
    print(f"drive-mcp: {message}", file=sys.stderr)
    sys.exit(1)


class ToolFailure(Exception):
    def __init__(self, message: str, code: int | None) -> None:
        super().__init__(message)
        self.code = code


class Checks:
    def __init__(self) -> None:
        self.passed: list[str] = []
        self.failed: list[str] = []

    def add(self, name: str, ok: bool, detail: str = "") -> None:
        if ok:
            self.passed.append(name)
            return
        self.failed.append(f"{name}: {detail}" if detail else name)

    def ok(self) -> bool:
        return not self.failed


def dumped(value: object) -> str:
    return json.dumps(value, ensure_ascii=False)


def no_secrets(value: object) -> str | None:
    text = dumped(value)
    for secret in SECRETS:
        if secret in text:
            return secret
    return None


def envelope(data: object) -> dict:
    return {"schema_version": 1, "data": data}


def write_json(path: Path, value: object) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")
    os.replace(tmp, path)


def row(key: str, value: str, enabled: bool = True) -> dict:
    return {"key": key, "value": value, "enabled": enabled}


def http_item(request_id: str, name: str, url: str, body: str) -> dict:
    return {
        "type": "request",
        "id": request_id,
        "name": name,
        "last_used_at": None,
        "use_count": 0,
        "protocol": "http",
        "method": "POST",
        "url_template": url,
        "query": [row("page", "1")],
        "headers": [
            row("Authorization", "Bearer header-secret"),
            row("x-trace", "keep-me"),
        ],
        "body": {"kind": "json", "text": body},
        "auth": {"kind": "none"},
    }


def grpc_item(request_id: str, name: str, address: str, method: str) -> dict:
    return {
        "type": "request",
        "id": request_id,
        "name": name,
        "last_used_at": None,
        "use_count": 0,
        "protocol": "grpc",
        "address_template": address,
        "tls_override": False,
        "service": "test.Echo",
        "method": method,
        "body_template": '{"id":"saved"}',
        "metadata": [
            row("Authorization", "Bearer header-secret"),
            row("x-trace", "keep-me"),
        ],
        "auth": {"kind": "none"},
    }


def collection(collection_id: str, name: str, items: list[dict]) -> dict:
    return {
        "id": collection_id,
        "name": name,
        "items": items,
        "variables": {"collection_secret": "collection-secret-value"},
        "auth": {"kind": "none"},
        "default_tls": False,
        "skip_tls_verify": False,
        "pinned": False,
        "description": None,
        "created_at": 0,
        "expanded": False,
        "links": [],
    }


def environment(name: str, variables: dict[str, str]) -> dict:
    return {"name": name, "variables": variables, "color": None}


def write_config(
    data_dir: Path,
    *,
    enabled: bool,
    env_ids: list[str],
    request_ids: list[str],
    timeout_ms: int = 15_000,
    max_bytes: int = 8,
) -> None:
    write_json(
        data_dir / "mcp_config.json",
        envelope(
            {
                "enabled": enabled,
                "allowed_env_ids": env_ids,
                "allowed_request_ids": request_ids,
                "default_timeout_ms": timeout_ms,
                "max_response_bytes": max_bytes,
                "extra_redacted_headers": ["X-Custom"],
            }
        ),
    )


def history_record(
    record_id: str,
    request_id: str | None,
    collection_id: str,
    started_at_ms: float,
) -> dict:
    origin = None
    if request_id is not None:
        origin = {"collection_id": collection_id, "request_id": request_id}
    return {
        "id": record_id,
        "started_at_ms": started_at_ms,
        "origin": origin,
        "elapsed_ms": 5,
        "request": {
            "protocol": "http",
            "method": "POST",
            "url_template": "http://example.test/items",
            "query": [],
            "headers": [row("Authorization", "Bearer header-secret")],
            "body": {"kind": "none"},
            "auth": {"kind": "none"},
        },
        "outcome": {
            "type": "response",
            "response": {
                "status": 200,
                "reason": "OK",
                "headers": [
                    {"name": "Set-Cookie", "value": "sid=cookie-secret"},
                    {"name": "X-Trace", "value": "from-server"},
                ],
                "body": {"type": "text", "text": ECHO_BODY},
                "size_bytes": len(ECHO_BODY),
                "elapsed_ms": 5,
            },
        },
    }


def fingerprint(directory: Path) -> dict[str, bytes]:
    found: dict[str, bytes] = {}
    if not directory.exists():
        return found
    for path in sorted(directory.rglob("*")):
        if path.is_file():
            found[str(path.relative_to(directory))] = path.read_bytes()
    return found


def cmdline(pid: int) -> str:
    try:
        raw = Path(f"/proc/{pid}/cmdline").read_bytes()
    except OSError:
        return ""
    return raw.replace(b"\0", b" ").decode("utf-8", "replace")


def kill_pid(pid: int, token: str) -> None:
    if pid <= 0:
        return
    text = cmdline(pid)
    if token not in text:
        return
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    for _ in range(20):
        if not Path(f"/proc/{pid}").exists():
            return
        time.sleep(0.05)
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return


def stop_process(proc: subprocess.Popen | None) -> None:
    if proc is None:
        return
    if proc.poll() is None and proc.stdin is not None:
        try:
            proc.stdin.close()
        except OSError:
            pass
    try:
        if proc.wait(timeout=2) is not None:
            return
    except subprocess.TimeoutExpired:
        pass
    if proc.poll() is None:
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except ProcessLookupError:
            return
        try:
            proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                return
            proc.wait(timeout=2)


def track(proc: subprocess.Popen) -> subprocess.Popen:
    with CHILD_LOCK:
        CHILDREN.append(proc)
    return proc


def stop_tracked() -> None:
    with CHILD_LOCK:
        procs = list(CHILDREN)
        CHILDREN.clear()
    for proc in procs:
        stop_process(proc)


def leftover(token: str) -> list[str]:
    listed = subprocess.run(
        ["pgrep", "-a", "-f", token],
        check=False,
        capture_output=True,
        text=True,
    )
    lines = []
    for line in listed.stdout.splitlines():
        # pgrep matches the python driver too when the token is in argv.
        if "drive-mcp.py" in line:
            continue
        lines.append(line)
    return lines


class RpcClient:
    """Newline-delimited JSON-RPC. rmcp 3.13 frames stdio as one JSON value per line."""

    def __init__(self, proc: subprocess.Popen, transcript: Path) -> None:
        self.proc = proc
        self.transcript = transcript
        self._write_lock = threading.Lock()
        self._cv = threading.Condition()
        self._inbox: dict[int, dict] = {}
        self._next_id = 1
        self._closed = False
        self._thread = threading.Thread(target=self._read, name="mcp-stdout", daemon=True)
        self._thread.start()

    def _log(self, direction: str, payload: object) -> None:
        with self.transcript.open("a", encoding="utf-8") as handle:
            handle.write(json.dumps({"dir": direction, "msg": payload}, ensure_ascii=False) + "\n")

    def _send(self, payload: dict) -> None:
        if self.proc.stdin is None:
            raise ToolFailure("mcp stdin is closed", None)
        line = (json.dumps(payload, separators=(",", ":")) + "\n").encode()
        with self._write_lock:
            self.proc.stdin.write(line)
            self.proc.stdin.flush()
        self._log(">", payload)

    def _read(self) -> None:
        assert self.proc.stdout is not None
        for raw in self.proc.stdout:
            text = raw.decode("utf-8", "replace").strip()
            if not text:
                continue
            try:
                msg = json.loads(text)
            except json.JSONDecodeError:
                self._log("<", text)
                continue
            self._log("<", msg)
            if isinstance(msg, dict) and "method" in msg and "id" in msg:
                self._answer_server(msg)
                continue
            if isinstance(msg, dict) and "id" in msg:
                with self._cv:
                    self._inbox[msg["id"]] = msg
                    self._cv.notify_all()
        with self._cv:
            self._closed = True
            self._cv.notify_all()

    def _answer_server(self, msg: dict) -> None:
        method = msg.get("method")
        if method == "ping":
            result: object = {}
            error = None
        else:
            result = None
            error = {"code": -32601, "message": f"method not found: {method}"}
        reply: dict = {"jsonrpc": "2.0", "id": msg["id"]}
        if error is None:
            reply["result"] = result
        else:
            reply["error"] = error
        self._send(reply)

    def request(self, method: str, params: dict, timeout: float) -> dict:
        with self._cv:
            msg_id = self._next_id
            self._next_id += 1
        self._send({"jsonrpc": "2.0", "id": msg_id, "method": method, "params": params})
        deadline = time.monotonic() + timeout
        with self._cv:
            while msg_id not in self._inbox:
                if self._closed:
                    raise ToolFailure(f"mcp exited while waiting for {method}", None)
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise ToolFailure(f"timeout waiting for {method}", None)
                self._cv.wait(timeout=remaining)
            return self._inbox.pop(msg_id)

    def notify(self, method: str, params: dict | None = None) -> None:
        payload: dict = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            payload["params"] = params
        self._send(payload)

    def begin(self, method: str, params: dict) -> int:
        with self._cv:
            msg_id = self._next_id
            self._next_id += 1
        self._send({"jsonrpc": "2.0", "id": msg_id, "method": method, "params": params})
        return msg_id

    def initialize(self) -> dict:
        response = self.request(
            "initialize",
            {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "handshaker-verify", "version": "0"},
            },
            timeout=10,
        )
        if "error" in response:
            raise ToolFailure(str(response["error"]), response["error"].get("code"))
        self.notify("notifications/initialized")
        return response["result"]

    def tool(self, name: str, arguments: dict, timeout: float = 10) -> dict:
        response = self.request(
            "tools/call",
            {"name": name, "arguments": arguments},
            timeout=timeout,
        )
        if "error" in response:
            err = response["error"]
            raise ToolFailure(str(err.get("message", err)), err.get("code"))
        result = response.get("result") or {}
        if result.get("isError"):
            parts = []
            for block in result.get("content") or []:
                if isinstance(block, dict) and block.get("type") == "text":
                    parts.append(str(block.get("text") or ""))
            raise ToolFailure("\n".join(parts) or dumped(result), None)
        if "structuredContent" not in result:
            raise ToolFailure(f"no structuredContent in {dumped(result)}", None)
        content = result["structuredContent"]
        if not isinstance(content, dict):
            raise ToolFailure(f"structuredContent is not an object: {dumped(content)}", None)
        return content


def spawn_mcp(
    binary: Path,
    data_dir: Path,
    log_path: Path,
    bundle: Path | None = None,
) -> tuple[subprocess.Popen, RpcClient]:
    log_path.parent.mkdir(parents=True, exist_ok=True)
    stderr = log_path.open("w", encoding="utf-8")
    command = [str(binary), "--data-dir", str(data_dir)]
    if bundle is not None:
        command.extend(["--bundle", str(bundle)])
    proc = track(
        subprocess.Popen(
            command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=stderr,
            start_new_session=True,
        )
    )
    transcript = log_path.with_suffix(".jsonl")
    return proc, RpcClient(proc, transcript)


def ensure_built(log: Path) -> tuple[Path, Path]:
    log.parent.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["CARGO_TERM_COLOR"] = "never"
    with log.open("w", encoding="utf-8") as handle:
        built = subprocess.run(
            [
                "cargo",
                "build",
                "-p",
                "handshaker-mcp",
                "--bin",
                "handshaker-mcp",
                "-p",
                "handshaker-core",
                "--example",
                "echo_server",
            ],
            cwd=ROOT,
            stdout=handle,
            stderr=subprocess.STDOUT,
            env=env,
            check=False,
        )
    binary = target_dir() / "debug" / "handshaker-mcp"
    echo = target_dir() / "debug" / "examples" / "echo_server"
    if built.returncode != 0 or not binary.is_file():
        tail = log.read_text(encoding="utf-8", errors="replace")[-2000:]
        fail(f"cargo build failed (exit {built.returncode}).\n{tail}")
    return binary, echo


def new_run(kind: str) -> Path:
    VERIFY_ROOT.mkdir(parents=True, exist_ok=True)
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    run = VERIFY_ROOT / f"mcp-{kind}-{stamp}-{os.getpid()}"
    for name in ("evidence", "logs", "data"):
        (run / name).mkdir(parents=True)
    current = VERIFY_ROOT / "mcp-current"
    if current.is_symlink() or current.is_file():
        current.unlink()
    elif current.exists():
        fail(f"{current} exists and is not a symlink")
    current.symlink_to(run)
    (run / "session.json").write_text(
        json.dumps({"run": str(run), "mcpPids": [], "echoPids": []}, indent=2) + "\n",
        encoding="utf-8",
    )
    return run


def remember_pid(run: Path, key: str, pid: int) -> None:
    path = run / "session.json"
    data = json.loads(path.read_text(encoding="utf-8"))
    data.setdefault(key, []).append(pid)
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def header_map(headers: list[dict]) -> dict[str, str]:
    found: dict[str, str] = {}
    for header in headers:
        name = str(header.get("name", header.get("key", ""))).lower()
        found[name] = str(header.get("value", ""))
    return found


def package_version() -> str:
    for line in (ROOT / "crates" / "handshaker-mcp" / "Cargo.toml").read_text(
        encoding="utf-8"
    ).splitlines():
        stripped = line.strip()
        if stripped.startswith("version"):
            return stripped.split("=", 1)[1].strip().strip('"')
    fail("handshaker-mcp Cargo.toml has no version")


def expect_tool_error(checks: Checks, name: str, fn, needle: str) -> None:
    """A refusal is a tool result with isError, not a JSON-RPC error object."""
    try:
        value = fn()
    except ToolFailure as err:
        checks.add(
            name,
            err.code is None and needle in str(err),
            f"message={err} code={err.code}",
        )
        return
    checks.add(name, False, f"expected isError {needle!r}, got {dumped(value)}")


def check_server_info(checks: Checks, initialized: dict) -> None:
    info = initialized.get("serverInfo") or {}
    checks.add(
        "serverInfo identity",
        info.get("name") == "handshaker-mcp"
        and info.get("title") == "Handshaker MCP"
        and info.get("version") == package_version(),
        dumped(info),
    )
    instructions = initialized.get("instructions") or ""
    checks.add(
        "instructions",
        all(
            part in instructions
            for part in (
                "Call list_requests first",
                "UUIDs returned by list_requests",
                "describe_method before send_request",
                "body_override replaces the entire request body",
                "not isError",
                "Settings -> MCP",
                "do not retry",
            )
        ),
        instructions,
    )
    checks.add(
        "tools capability",
        "tools" in (initialized.get("capabilities") or {}),
        dumped(initialized.get("capabilities")),
    )


def check_tools(checks: Checks, client: RpcClient, evidence: Path) -> None:
    listed = client.request("tools/list", {}, timeout=10)
    if "error" in listed:
        checks.add("tools/list", False, dumped(listed["error"]))
        return
    tools = listed["result"]["tools"]
    (evidence / "tools.json").write_text(
        json.dumps(tools, indent=2) + "\n", encoding="utf-8"
    )
    names = sorted(tool["name"] for tool in tools)
    checks.add(
        "tools/list names",
        names
        == [
            "describe_method",
            "get_history",
            "get_request",
            "list_requests",
            "send_request",
        ],
        dumped(names),
    )
    by_name = {tool["name"]: tool for tool in tools}
    for name in (
        "list_requests",
        "get_request",
        "describe_method",
        "get_history",
    ):
        annotations = (by_name.get(name) or {}).get("annotations") or {}
        checks.add(
            f"{name} readOnlyHint",
            annotations.get("readOnlyHint") is True,
            dumped(annotations),
        )
        schema = (by_name.get(name) or {}).get("outputSchema") or {}
        checks.add(f"{name} outputSchema object", schema.get("type") == "object", dumped(schema))
    send = by_name.get("send_request") or {}
    annotations = send.get("annotations") or {}
    checks.add(
        "send_request destructiveHint",
        annotations.get("destructiveHint") is True,
        dumped(annotations),
    )
    checks.add(
        "send_request openWorldHint",
        annotations.get("openWorldHint") is True,
        dumped(annotations),
    )
    describe = (by_name.get("describe_method") or {}).get("annotations") or {}
    checks.add(
        "describe_method openWorldHint",
        describe.get("openWorldHint") is True,
        dumped(describe),
    )
    for name in ("list_requests", "get_request", "get_history"):
        closed = (by_name.get(name) or {}).get("annotations") or {}
        checks.add(
            f"{name} openWorldHint closed",
            closed.get("openWorldHint") is False,
            dumped(closed),
        )
    titles = {
        "list_requests": "List allowed requests",
        "get_request": "Get request",
        "describe_method": "Describe gRPC method",
        "send_request": "Send request",
        "get_history": "Get call history",
    }
    for name, title in titles.items():
        checks.add(
            f"{name} title",
            (by_name.get(name) or {}).get("title") == title,
            dumped((by_name.get(name) or {}).get("title")),
        )
    for name in ("get_request", "describe_method", "send_request"):
        properties = ((by_name.get(name) or {}).get("inputSchema") or {}).get("properties") or {}
        description = (properties.get("request_id") or {}).get("description")
        checks.add(
            f"{name} request_id description",
            description == "UUID from list_requests",
            dumped(description),
        )
    checks.add(
        "send_request is not read-only",
        annotations.get("readOnlyHint") is not True,
        dumped(annotations),
    )
    properties = (send.get("inputSchema") or {}).get("properties") or {}
    for key in ("request_id", "env", "body_override", "query_override", "timeout_ms"):
        checks.add(f"send_request accepts {key}", key in properties, dumped(sorted(properties)))
    for key in ("target", "method", "headers", "auth", "metadata", "address"):
        checks.add(f"send_request rejects {key}", key not in properties, dumped(sorted(properties)))
    output = send.get("outputSchema") or {}
    checks.add("send_request outputSchema object", output.get("type") == "object", dumped(output))


def read_echo_log(path: Path) -> list[dict]:
    if not path.exists():
        return []
    rows = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.strip():
            rows.append(json.loads(line))
    return rows


class RecordingHandler(BaseHTTPRequestHandler):
    log_path: Path
    log_lock = threading.Lock()

    def log_message(self, fmt: str, *args) -> None:
        return

    def _handle(self) -> None:
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        split = urllib.parse.urlsplit(self.path)
        entry = {
            "method": self.command,
            "path": split.path,
            "query": urllib.parse.parse_qs(split.query, keep_blank_values=True),
            "headers": {key: value for key, value in self.headers.items()},
            "body": body.decode("utf-8", "replace"),
        }
        with self.log_lock:
            self.log_path.parent.mkdir(parents=True, exist_ok=True)
            with self.log_path.open("a", encoding="utf-8") as handle:
                handle.write(json.dumps(entry, ensure_ascii=False) + "\n")
        if split.path != "/v1/echo":
            payload = b"unexpected"
            self.send_response(404)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return
        payload = ECHO_BODY.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("authorization", "Bearer response-secret")
        self.send_header("cookie", "session=cookie-secret")
        self.send_header("set-cookie", "sid=cookie-secret")
        self.send_header("x-api-key", "api-secret")
        self.send_header("proxy-authorization", "proxy-secret")
        self.send_header("x-custom", "custom-secret")
        self.send_header("x-trace", "from-server")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self) -> None:
        self._handle()

    def do_POST(self) -> None:
        self._handle()

    def do_PUT(self) -> None:
        self._handle()

    def do_DELETE(self) -> None:
        self._handle()


def start_http(log_path: Path) -> tuple[ThreadingHTTPServer, int]:
    RecordingHandler.log_path = log_path
    server = ThreadingHTTPServer(("127.0.0.1", 0), RecordingHandler)
    thread = threading.Thread(target=server.serve_forever, name="http-echo", daemon=True)
    thread.start()
    return server, server.server_address[1]


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def start_echo(binary: Path, log_path: Path, run: Path) -> tuple[subprocess.Popen, int] | None:
    if not binary.is_file():
        return None
    port = free_port()
    log_path.parent.mkdir(parents=True, exist_ok=True)
    stderr = log_path.open("w", encoding="utf-8")
    proc = track(
        subprocess.Popen(
            [str(binary), "--port", str(port), "--count", "1", "--delay-ms", "0"],
            stdout=subprocess.PIPE,
            stderr=stderr,
            start_new_session=True,
        )
    )
    remember_pid(run, "echoPids", proc.pid)
    assert proc.stdout is not None
    deadline = time.monotonic() + 10
    seen = ""
    while time.monotonic() < deadline:
        line = proc.stdout.readline().decode("utf-8", "replace")
        if not line:
            if proc.poll() is not None:
                return None
            break
        seen += line
        if "listening on" in line:
            return proc, port
    log_path.write_text(seen, encoding="utf-8")
    stop_process(proc)
    return None


def secrets_check(checks: Checks, name: str, value: object) -> None:
    leaked = no_secrets(value)
    checks.add(name, leaked is None, f"leaked {leaked}")


def drive_main_session(
    checks: Checks,
    client: RpcClient,
    data_dir: Path,
    ids: dict[str, str],
    echo_log: Path,
    evidence: Path,
    grpc_ready: bool,
) -> None:
    check_tools(checks, client, evidence)
    for name, args in (
        ("list_requests", {}),
        ("get_request", {"request_id": ids["http"]}),
        ("describe_method", {"request_id": ids["http"]}),
        ("send_request", {"request_id": ids["http"], "env": ids["prod_env"]}),
        ("get_history", {}),
    ):
        expect_tool_error(
            checks,
            f"disabled {name}",
            lambda name=name, args=args: client.tool(name, args, timeout=10),
            "Settings -> MCP -> Enable MCP",
        )

    write_config(
        data_dir,
        enabled=True,
        env_ids=[ids["prod_env"]],
        request_ids=[ids["http"], ids["grpc"], ids["closed"]],
        max_bytes=8,
    )
    listed = client.tool("list_requests", {})
    (evidence / "list_requests.json").write_text(
        json.dumps(listed, indent=2) + "\n", encoding="utf-8"
    )
    names = [item["name"] for item in listed["requests"]]
    checks.add(
        "list_requests allowlist",
        names == ["Closed port", "Grpc echo", "Http echo"],
        dumped(names),
    )
    checks.add(
        "list_requests hides the other environment",
        [env["name"] for env in listed["environments"]] == ["prod"]
        and listed["environments"][0]["id"] == ids["prod_env"]
        and listed["environments"][0]["variable_keys"] == ["token"],
        dumped(listed["environments"]),
    )
    secrets_check(checks, "list_requests redacts env values", listed)

    got = client.tool("get_request", {"request_id": ids["http"]})
    (evidence / "get_request.json").write_text(json.dumps(got, indent=2) + "\n", encoding="utf-8")
    headers = header_map(got["headers"])
    checks.add(
        "get_request template",
        got["protocol"] == "http"
        and got["method"] == "POST"
        and got["body_kind"] == "json"
        and got["body_template"] == '{"n":1}'
        and got["auth_kind"] == "inherit"
        and got["query"] == [row("page", "1")]
        and headers.get("authorization") == "***"
        and headers.get("x-trace") == "keep-me",
        dumped(got),
    )
    secrets_check(checks, "get_request redacts header secrets", got)

    sent = client.tool(
        "send_request",
        {
            "request_id": ids["http"],
            "env": ids["prod_env"],
            "body_override": '{"n":2}',
            "query_override": [{"key": "page", "value": "2"}],
        },
        timeout=20,
    )
    (evidence / "send_request.json").write_text(
        json.dumps(sent, indent=2) + "\n", encoding="utf-8"
    )
    sent_headers = header_map(sent["headers"])
    checks.add(
        "send_request truncates and redacts",
        sent["protocol"] == "http"
        and sent["status_code"] == 200
        and sent["body"] == ECHO_BODY[:8]
        and sent["truncated"] is True
        and sent["total_bytes"] == len(ECHO_BODY)
        and sent["tls_used"] is None
        and sent_headers.get("authorization") == "***"
        and sent_headers.get("cookie") == "***"
        and sent_headers.get("set-cookie") == "***"
        and sent_headers.get("x-api-key") == "***"
        and sent_headers.get("proxy-authorization") == "***"
        and sent_headers.get("x-custom") == "***"
        and sent_headers.get("x-trace") == "from-server",
        dumped(sent),
    )
    secrets_check(checks, "send_request result hides secrets", sent)
    wire = read_echo_log(echo_log)
    wire_headers = {key.lower(): value for key, value in (wire[0]["headers"].items() if wire else [])}
    checks.add(
        "send_request wire override",
        len(wire) == 1
        and wire[0]["method"] == "POST"
        and wire[0]["path"] == "/v1/echo"
        and wire[0]["query"].get("page") == ["2"]
        and wire[0]["body"] == '{"n":2}'
        and wire_headers.get("authorization") == "Bearer header-secret",
        dumped(wire),
    )

    def tool_error(check: str, args: dict, needle: str, timeout: float = 10) -> None:
        before = len(read_echo_log(echo_log))
        expect_tool_error(
            checks,
            check,
            lambda: client.tool("send_request", args, timeout=timeout),
            needle,
        )
        checks.add(
            f"{check} does not hit the echo",
            len(read_echo_log(echo_log)) == before,
            dumped(read_echo_log(echo_log)),
        )

    tool_error(
        "blocked request",
        {"request_id": ids["hidden"], "env": ids["prod_env"]},
        "is not allowed",
    )
    tool_error(
        "blocked environment",
        {"request_id": ids["http"], "env": ids["stage_env"]},
        "is not allowed",
    )
    before_unknown = len(read_echo_log(echo_log))
    try:
        unknown = client.tool(
            "send_request",
            {
                "request_id": ids["http"],
                "env": ids["prod_env"],
                "target": "http://evil.test",
            },
        )
        checks.add("unknown send field", False, dumped(unknown))
    except ToolFailure as err:
        # rmcp reports a `deny_unknown_fields` failure as isError text, and
        # handler refusals are isError too. Neither is a JSON-RPC error.
        checks.add(
            "unknown send field",
            err.code is None
            and "failed to deserialize parameters" in str(err)
            and "unknown field" in str(err)
            and "`target`" in str(err),
            f"message={err} code={err.code}",
        )
    checks.add(
        "unknown send field does not hit the echo",
        len(read_echo_log(echo_log)) == before_unknown,
        dumped(read_echo_log(echo_log)),
    )
    tool_error(
        "timeout above the cap",
        {"request_id": ids["http"], "env": ids["prod_env"], "timeout_ms": 99_999},
        "exceeds the configured limit",
    )
    tool_error(
        "timeout zero",
        {"request_id": ids["http"], "env": ids["prod_env"], "timeout_ms": 0},
        "timeout_ms must be at least 1",
    )
    tool_error(
        "query_override on grpc",
        {
            "request_id": ids["grpc"],
            "env": ids["prod_env"],
            "query_override": [{"key": "q", "value": "1"}],
        },
        "query_override applies to HTTP requests only",
    )

    page = client.tool("get_history", {})
    (evidence / "get_history.json").write_text(json.dumps(page, indent=2) + "\n", encoding="utf-8")
    records = page["records"]
    history_headers = header_map(records[0]["headers"]) if records else {}
    checks.add(
        "get_history is filtered and truncated",
        len(records) == 1
        and records[0]["request_id"] == ids["http"]
        and records[0]["body"] == ECHO_BODY[:8]
        and records[0]["truncated"] is True
        and records[0]["total_bytes"] == len(ECHO_BODY)
        and history_headers.get("authorization") == "***"
        and history_headers.get("set-cookie") == "***"
        and history_headers.get("x-trace") == "from-server",
        dumped(page),
    )
    secrets_check(checks, "get_history redacts secrets", page)

    expect_tool_error(
        checks,
        "describe_method rejects HTTP",
        lambda: client.tool("describe_method", {"request_id": ids["http"]}, timeout=10),
        "describe_method only applies to a gRPC request",
    )
    expect_tool_error(
        checks,
        "bad request id",
        lambda: client.tool("get_request", {"request_id": "not-a-uuid"}, timeout=10),
        "not a UUID",
    )
    if grpc_ready:
        described = client.tool(
            "describe_method",
            {"request_id": ids["grpc"], "env": ids["prod_env"]},
            timeout=20,
        )
        (evidence / "describe_method.json").write_text(
            json.dumps(described, indent=2) + "\n", encoding="utf-8"
        )
        input_fields = [
            field.get("json_name")
            for message in described["input_schema"]["messages"]
            for field in message["fields"]
        ]
        checks.add(
            "describe_method echo schema",
            described["service"] == "test.Echo"
            and described["method"] == "Send"
            and described["client_streaming"] is False
            and described["server_streaming"] is False
            and described["input_schema"]["root"] == "test.Ping"
            and described["output_schema"]["root"] == "test.Pong"
            and "id" in input_fields
            and '"id"' in described["skeleton"],
            dumped(described),
        )
        secrets_check(checks, "describe_method hides secrets", described)
    else:
        checks.add(
            "describe_method echo schema",
            False,
            "echo_server did not start; see logs/echo.txt",
        )

    try:
        client.tool(
            "describe_method",
            {"request_id": ids["closed"], "env": ids["prod_env"]},
            timeout=25,
        )
        checks.add("describe_method closed port errors", False, "call succeeded")
    except ToolFailure as err:
        checks.add(
            "describe_method closed port errors",
            ("transport error" in str(err) or "deadline exceeded" in str(err))
            and err.code is None,
            f"message={err} code={err.code}",
        )
    try:
        still = client.tool("list_requests", {})
        checks.add(
            "process stays up after describe failure",
            len(still["requests"]) == 3,
            dumped(still),
        )
    except ToolFailure as err:
        checks.add("process stays up after describe failure", False, str(err))

    write_config(
        data_dir,
        enabled=True,
        env_ids=[ids["prod_env"]],
        request_ids=[ids["http"], ids["grpc"], ids["closed"]],
        max_bytes=65_536,
    )
    widened = client.tool("get_history", {})
    checks.add(
        "live reload raises the body cap",
        len(widened["records"]) == 1
        and widened["records"][0]["body"] == ECHO_BODY
        and widened["records"][0]["truncated"] is False
        and widened["records"][0]["total_bytes"] == len(ECHO_BODY),
        dumped(widened),
    )
    if grpc_ready:
        grpc_sent = client.tool(
            "send_request",
            {
                "request_id": ids["grpc"],
                "env": ids["prod_env"],
                "body_override": '{"id":"hi"}',
            },
            timeout=20,
        )
        (evidence / "send_grpc.json").write_text(
            json.dumps(grpc_sent, indent=2) + "\n", encoding="utf-8"
        )
        checks.add(
            "send_request grpc body override",
            grpc_sent["protocol"] == "grpc"
            and grpc_sent["status_code"] == 0
            and grpc_sent["tls_used"] is False
            and "echo: hi" in grpc_sent["body"]
            and "echo: saved" not in grpc_sent["body"],
            dumped(grpc_sent),
        )
        secrets_check(checks, "grpc send hides secrets", grpc_sent)

    write_config(
        data_dir,
        enabled=True,
        env_ids=[ids["prod_env"]],
        request_ids=[],
        max_bytes=65_536,
    )
    emptied = client.tool("list_requests", {})
    empty_history = client.tool("get_history", {})
    checks.add(
        "live reload drops the allowlist",
        emptied["requests"] == [] and empty_history["records"] == [],
        dumped({"list": emptied, "history": empty_history}),
    )
    expect_tool_error(
        checks,
        "live reload blocks the old request",
        lambda: client.tool(
            "send_request",
            {"request_id": ids["http"], "env": ids["prod_env"]},
            timeout=10,
        ),
        "is not allowed",
    )
    write_config(
        data_dir,
        enabled=False,
        env_ids=[ids["prod_env"]],
        request_ids=[ids["http"]],
        max_bytes=65_536,
    )
    expect_tool_error(
        checks,
        "live reload disables the server",
        lambda: client.tool("list_requests", {}),
        "Settings -> MCP -> Enable MCP",
    )


def drive_bundle(
    checks: Checks,
    binary: Path,
    run: Path,
) -> None:
    data = run / "bundle-data"
    data.mkdir(parents=True)
    prod = environment_id("prod")
    bundled = uid(0xB1)
    decoy = uid(0xB2)
    write_json(
        data / "collections" / f"{uid(0xC3)}.json",
        envelope(
            collection(
                uid(0xC3),
                "decoy",
                [http_item(decoy, "Decoy", "http://127.0.0.1:9/decoy", "{}")],
            )
        ),
    )
    write_json(
        data / "environments.json",
        envelope([environment("decoy-env", {"token": "stage-secret-value"})]),
    )
    bundle_path = data / "export.json"
    write_json(
        bundle_path,
        envelope(
            {
                "kind": "handshaker-export",
                "collections": [
                    collection(
                        uid(0xC2),
                        "bundled",
                        [
                            http_item(
                                bundled,
                                "Bundled",
                                "http://127.0.0.1:9/bundled",
                                "{}",
                            )
                        ],
                    )
                ],
                "environments": [environment("prod", {"token": "bundle-secret-value"})],
            }
        ),
    )
    write_config(
        data,
        enabled=True,
        env_ids=[prod],
        request_ids=[bundled, decoy],
        max_bytes=64,
    )
    before = fingerprint(data)
    proc, client = spawn_mcp(binary, data, run / "logs" / "mcp-bundle.stderr", bundle_path)
    remember_pid(run, "mcpPids", proc.pid)
    try:
        client.initialize()
        listed = client.tool("list_requests", {})
        (run / "evidence" / "bundle-list.json").write_text(
            json.dumps(listed, indent=2) + "\n", encoding="utf-8"
        )
        checks.add(
            "bundle replaces data-dir collections",
            [item["name"] for item in listed["requests"]] == ["Bundled"]
            and [env["name"] for env in listed["environments"]] == ["prod"]
            and "Decoy" not in dumped(listed)
            and "decoy-env" not in dumped(listed),
            dumped(listed),
        )
        secrets_check(checks, "bundle list hides env values", listed)
    except ToolFailure as err:
        checks.add("bundle replaces data-dir collections", False, str(err))
    finally:
        stop_process(proc)
    after = fingerprint(data)
    changed = sorted(
        name for name in set(before) | set(after) if before.get(name) != after.get(name)
    )
    checks.add(
        "bundle session does not write the data dir",
        changed == [],
        dumped(changed),
    )


def drive_cancellation(checks: Checks, binary: Path, run: Path) -> None:
    """A hung HTTP send must drop its socket when the client cancels it."""
    data = run / "cancel-data"
    data.mkdir(parents=True)
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    port = listener.getsockname()[1]
    outcome: dict = {}

    def hold() -> None:
        try:
            conn, _addr = listener.accept()
        except OSError as err:
            outcome["accept_error"] = str(err)
            return
        outcome["accepted"] = time.monotonic()
        conn.settimeout(0.2)
        deadline = time.monotonic() + 8
        try:
            while time.monotonic() < deadline:
                try:
                    chunk = conn.recv(4096)
                except socket.timeout:
                    continue
                if not chunk:
                    outcome["eof"] = True
                    outcome["closed"] = time.monotonic()
                    return
            outcome["eof"] = False
        finally:
            conn.close()

    thread = threading.Thread(target=hold, name="hang-http", daemon=True)
    thread.start()
    prod = environment_id("prod")
    hang = uid(0xA5)
    write_json(
        data / "collections" / f"{uid(0xC4)}.json",
        envelope(
            collection(
                uid(0xC4),
                "hang",
                [http_item(hang, "Hang", f"http://127.0.0.1:{port}/hang", "{}")],
            )
        ),
    )
    write_json(data / "environments.json", envelope([environment("prod", {})]))
    write_config(
        data,
        enabled=True,
        env_ids=[prod],
        request_ids=[hang],
        timeout_ms=15_000,
        max_bytes=64,
    )
    proc, client = spawn_mcp(binary, data, run / "logs" / "mcp-cancel.stderr")
    remember_pid(run, "mcpPids", proc.pid)
    try:
        client.initialize()
        started = time.monotonic()
        request_id = client.begin(
            "tools/call",
            {
                "name": "send_request",
                "arguments": {"request_id": hang, "env": prod},
            },
        )
        while "accepted" not in outcome and time.monotonic() - started < 5:
            time.sleep(0.05)
        checks.add(
            "cancel target accepted the connection",
            "accepted" in outcome,
            dumped(outcome),
        )
        if "accepted" not in outcome:
            return
        client.notify(
            "notifications/cancelled",
            {"requestId": request_id, "reason": "drive cancelled"},
        )
        cancelled_at = time.monotonic()
        thread.join(timeout=3)
        elapsed = (outcome.get("closed") or time.monotonic()) - cancelled_at
        checks.add(
            "notifications/cancelled aborts the outbound call",
            outcome.get("eof") is True and elapsed < 2.5,
            dumped({**outcome, "elapsed": round(elapsed, 3)}),
        )
        try:
            listed = client.tool("list_requests", {}, timeout=5)
            checks.add(
                "process stays up after cancellation",
                [item["name"] for item in listed["requests"]] == ["Hang"],
                dumped(listed),
            )
        except ToolFailure as err:
            checks.add("process stays up after cancellation", False, str(err))
    except ToolFailure as err:
        checks.add("cancellation session", False, str(err))
    finally:
        try:
            listener.close()
        except OSError:
            pass
        stop_process(proc)


def assert_quiet(checks: Checks) -> None:
    mcp_left = leftover("handshaker-mcp")
    echo_left = leftover("target/debug/examples/echo_server")
    checks.add("no leftover handshaker-mcp", mcp_left == [], dumped(mcp_left))
    checks.add("no leftover echo_server", echo_left == [], dumped(echo_left))


def finish(checks: Checks, evidence: Path, extra: dict | None = None) -> None:
    payload = {
        "ok": checks.ok(),
        "passed": checks.passed,
        "failed": checks.failed,
    }
    if extra:
        payload.update(extra)
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "result.json").write_text(
        json.dumps(payload, indent=2) + "\n", encoding="utf-8"
    )
    print(f"evidence: {evidence}")
    print(f"passed {len(checks.passed)}")
    if checks.failed:
        for item in checks.failed:
            print(f"FAIL {item}", file=sys.stderr)
        print(f"FAIL {len(checks.failed)} check(s)")
        sys.exit(1)
    print("ok")


def command_doctor() -> None:
    run = new_run("doctor")
    evidence = run / "evidence"
    try:
        binary, _echo = ensure_built(run / "logs" / "cargo.txt")
        data = run / "data"
        proc, client = spawn_mcp(binary, data, run / "logs" / "mcp.stderr")
        remember_pid(run, "mcpPids", proc.pid)
        checks = Checks()
        try:
            initialized = client.initialize()
            (evidence / "initialize.json").write_text(
                json.dumps(initialized, indent=2) + "\n", encoding="utf-8"
            )
            checks.add(
                "initialize protocol",
                initialized.get("protocolVersion") == PROTOCOL_VERSION
                and "tools" in (initialized.get("capabilities") or {}),
                dumped(initialized),
            )
            check_server_info(checks, initialized)
            check_tools(checks, client, evidence)
            expect_tool_error(
                checks,
                "missing config refuses list_requests",
                lambda: client.tool("list_requests", {}),
                "Settings -> MCP -> Enable MCP",
            )
            checks.add(
                "missing config is not created",
                not (data / "mcp_config.json").exists(),
                dumped(sorted(p.name for p in data.iterdir())) if data.exists() else "",
            )
        except ToolFailure as err:
            checks.add("doctor session", False, str(err))
        finally:
            stop_process(proc)
        assert_quiet(checks)
        finish(checks, evidence)
    finally:
        stop_tracked()


def command_drive() -> None:
    run = new_run("drive")
    evidence = run / "evidence"
    http_log = evidence / "http-echo.jsonl"
    http: ThreadingHTTPServer | None = None
    try:
        binary, echo_bin = ensure_built(run / "logs" / "cargo.txt")
        http, http_port = start_http(http_log)
        echo = start_echo(echo_bin, run / "logs" / "echo.txt", run)
        grpc_port = echo[1] if echo else None
        ids = {
            "collection": uid(0xC1),
            "http": uid(0xA1),
            "hidden": uid(0xA2),
            "grpc": uid(0xA3),
            "closed": uid(0xA4),
            "prod_env": environment_id("prod"),
            "stage_env": environment_id("stage"),
        }
        data = run / "data"
        items = [
            http_item(ids["http"], "Http echo", f"http://127.0.0.1:{http_port}/v1/echo", '{"n":1}'),
            http_item(ids["hidden"], "Hidden", f"http://127.0.0.1:{http_port}/hidden", '{"n":1}'),
            grpc_item(
                ids["grpc"],
                "Grpc echo",
                f"127.0.0.1:{grpc_port or 1}",
                "Send",
            ),
            grpc_item(ids["closed"], "Closed port", "127.0.0.1:1", "Send"),
        ]
        write_json(
            data / "collections" / f"{ids['collection']}.json",
            envelope(collection(ids["collection"], "payments", items)),
        )
        write_json(
            data / "environments.json",
            envelope(
                [
                    environment("prod", {"token": "env-secret-value"}),
                    environment("stage", {"token": "stage-secret-value"}),
                ]
            ),
        )
        history = data / "history"
        write_json(
            history / f"{uid(9)}.json",
            envelope(history_record(uid(9), ids["http"], ids["collection"], 9)),
        )
        write_json(
            history / f"{uid(8)}.json",
            envelope(history_record(uid(8), ids["hidden"], ids["collection"], 8)),
        )
        write_json(
            history / f"{uid(7)}.json",
            envelope(history_record(uid(7), None, ids["collection"], 7)),
        )
        write_config(
            data,
            enabled=False,
            env_ids=[ids["prod_env"]],
            request_ids=[ids["http"], ids["grpc"], ids["closed"]],
            max_bytes=8,
        )
        before = fingerprint(data)
        proc, client = spawn_mcp(binary, data, run / "logs" / "mcp.stderr")
        remember_pid(run, "mcpPids", proc.pid)
        checks = Checks()
        try:
            initialized = client.initialize()
            checks.add(
                "initialize protocol",
                initialized.get("protocolVersion") == PROTOCOL_VERSION,
                dumped(initialized),
            )
            check_server_info(checks, initialized)
            drive_main_session(
                checks,
                client,
                data,
                ids,
                http_log,
                evidence,
                grpc_ready=grpc_port is not None,
            )
        except ToolFailure as err:
            checks.add("drive session", False, str(err))
        finally:
            stop_process(proc)
        after = fingerprint(data)
        before.pop("mcp_config.json", None)
        after.pop("mcp_config.json", None)
        changed = sorted(
            name
            for name in set(before) | set(after)
            if before.get(name) != after.get(name)
        )
        checks.add(
            "server does not write collections, history, or contracts",
            changed == [],
            dumped(changed),
        )
        drive_bundle(checks, binary, run)
        drive_cancellation(checks, binary, run)
        if http is not None:
            http.shutdown()
            http = None
        if echo is not None:
            stop_process(echo[0])
        assert_quiet(checks)
        finish(
            checks,
            evidence,
            {"grpcEcho": grpc_port is not None, "httpPort": http_port},
        )
    finally:
        if http is not None:
            http.shutdown()
        stop_tracked()


def command_cleanup() -> None:
    current = VERIFY_ROOT / "mcp-current"
    if not current.exists():
        print("drive-mcp: no mcp-current run")
        return
    run = current.resolve()
    path = run / "session.json"
    if not path.is_file():
        print(f"drive-mcp: no session.json in {run}")
        return
    data = json.loads(path.read_text(encoding="utf-8"))
    for pid in data.get("mcpPids") or []:
        kill_pid(int(pid), "handshaker-mcp")
    for pid in data.get("echoPids") or []:
        kill_pid(int(pid), "echo_server")
    print(f"cleaned {run}")


def main() -> None:
    os.environ["PYTHONDONTWRITEBYTECODE"] = "1"
    parser = argparse.ArgumentParser(description="Drive handshaker-mcp over stdio")
    parser.add_argument("command", choices=("doctor", "drive", "cleanup"))
    args = parser.parse_args()
    if args.command == "cleanup":
        command_cleanup()
        return
    if args.command == "doctor":
        command_doctor()
        return
    command_drive()


if __name__ == "__main__":
    main()
