#!/usr/bin/env python3
"""Exercise the actual stdio proxy and isolated app server without a GUI."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[4]


def run(kind: str) -> None:
    base = Path(tempfile.gettempdir()) / "handshaker-verify"
    base.mkdir(exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix=f"mcp-{kind}-", dir=base))
    evidence = work / "evidence"
    evidence.mkdir()
    print(f"evidence: {evidence}", flush=True)
    if os.name == "posix":
        link = work / "current"
        link.symlink_to(work, target_is_directory=True)
        link.replace(base / "mcp-current")

    def cargo(log: str, *args: str, **env: str) -> str:
        result = subprocess.run(
            ["cargo", *args, "--locked"],
            cwd=ROOT,
            env={**os.environ, **env},
            stdout=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        (evidence / log).write_text(result.stdout, encoding="utf-8")
        if result.returncode:
            print(result.stdout)
            result.check_returncode()
        if args[0] == "test":
            print(result.stdout, end="")
            if " ... ok" not in result.stdout:
                raise SystemExit("No verification tests ran")
        return result.stdout

    if kind == "doctor":
        cargo("doctor.log", "test", "-p", "handshaker-mcp", "--test", "tools")
    else:
        cargo("proxy.log", "test", "-p", "handshaker-mcp")
        # Obtain the exact executable, including any target-dir or triple override.
        output = cargo("build.jsonl", "build", "-p", "handshaker-mcp",
                       "--message-format=json-render-diagnostics")
        binary, = (
            item["executable"] for item in map(json.loads, output.splitlines())
            if item["reason"] == "compiler-artifact"
            and item["target"]["name"] == "handshaker-mcp" and item["executable"]
        )
        result = cargo("app.log", "test", "-p", "handshaker", "--lib", "agent_ipc::",
                       HANDSHAKER_MCP_TEST_BINARY=binary)
        if "mcp_round_trip_through_the_live_app ... ok" not in result:
            raise SystemExit("The app did not exercise the stdio proxy")
    print("ok")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["doctor", "drive", "cleanup"])
    command = parser.parse_args().command
    if command == "cleanup":
        print("The test harness closes its own subprocesses. Evidence is retained.")
    else:
        run(command)
