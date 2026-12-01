#!/usr/bin/env python3
"""Drive the real yuke TUI in a pseudo-terminal, and print the screen that it drew.

The run uses its own XDG folders, so it reads no profile, credential, or session of the user. It removes them after
the run, unless `--state` keeps them. HOME stays, so the TUI shows the home folder as `~`. TERM_PROGRAM and
YUKE_APPNAME go, so the shell of the caller changes nothing; `--env` sets a variable, but not an XDG folder. The driver
stops only its own child.

With `--provider`, a local stub on 127.0.0.1 answers each model request with one short text, and the profile has the
provider `stub` with the model `small` as the saved choice. The output then adds the paths of the model requests and
the sessions of the store.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import re
import select
import shutil
import signal
import struct
import tempfile
import termios
import time
import fcntl
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

WORKSPACE = Path(__file__).resolve().parents[4]

# The key names of `--keys`, as the bytes that a terminal sends without the kitty keyboard protocol.
KEYS = {
    "enter": b"\r",
    "esc": b"\x1b",
    "tab": b"\t",
    "ctrl+c": b"\x03",
    "ctrl+k": b"\x0b",
    "ctrl+q": b"\x11",
}

# The reply of the stub provider: one Anthropic text stream, the same events as `canned_reply` in
# `crates/ai/src/testing.rs`. The wait of `--reply-seconds` goes before the end of the message.
REPLY_HEAD = [
    {"type": "message_start", "message": {"usage": {"input_tokens": 10}}},
    {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}},
    {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Hello from the stub."}},
    {"type": "content_block_stop", "index": 0},
]
REPLY_TAIL = [
    {"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}},
    {"type": "message_stop"},
]


def start_stub(reply_seconds: float) -> tuple[ThreadingHTTPServer, list[str]]:
    """Serve the stub reply on a free port of 127.0.0.1. Give the server and the list of the paths of its requests."""
    paths: list[str] = []

    class Stub(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            self.rfile.read(int(self.headers.get("Content-Length", "0")))
            paths.append(self.path)
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            try:
                self.send_events(REPLY_HEAD)
                time.sleep(reply_seconds)
                self.send_events(REPLY_TAIL)
            except (BrokenPipeError, ConnectionResetError):
                # A cancel or a quit ends the request before the reply ends.
                pass

        def send_events(self, events: list[dict]) -> None:
            for event in events:
                self.wfile.write(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n".encode())
            self.wfile.flush()

        def log_message(self, format: str, *args: object) -> None:
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Stub)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, paths


def write_stub_profile(state: Path, port: int) -> None:
    """Add the provider `stub` to the profile in `state`, and save `stub/small` as the choice of a new session."""
    config = state / "config/yuke"
    config.mkdir(parents=True, exist_ok=True)
    provider = {
        "id": "stub",
        "baseUrl": f"http://127.0.0.1:{port}/v1",
        "endpoints": [{"protocol": "anthropic_messages"}],
        "models": [{"id": "small", "limits": {"contextWindow": 64000, "maxOutputTokens": 4096}}],
    }
    (config / "providers.json").write_text(json.dumps({"providers": [provider]}))
    chat = state / "data/yuke/plugins/chat"
    chat.mkdir(parents=True, exist_ok=True)
    (chat / "choice.json").write_text(json.dumps({"model": {"provider": "stub", "model": "small"}, "reasoning": "default"}))


def stored_sessions(state: Path) -> list[dict]:
    """The sessions of the store in `state`, oldest first: the title, the folder, and the count of events."""
    folder = state / "data/yuke"
    index = folder / "sessions.jsonl"
    if not index.exists():
        return []
    # The newest `meta` of a session wins. A last line without a newline is a write in progress.
    metas: dict[str, dict] = {}
    for line in index.read_text().split("\n")[:-1]:
        entry = json.loads(line)
        if entry.get("deleted"):
            metas.pop(entry["id"], None)
        elif "meta" in entry:
            metas[entry["id"]] = entry["meta"]
    # A version 7 session id starts with its creation time, so the order of the ids is the order of creation.
    return [
        {
            "title": meta.get("title"),
            "folder": meta["folder"],
            "events": (folder / "sessions" / session_id.replace("-", "") / "events.jsonl").read_text().count("\n"),
        }
        for session_id, meta in sorted(metas.items())
    ]


# CSI with its parameters and final byte, OSC up to its end, and the other escapes that yuke writes.
ESCAPE = re.compile(r"(\x1b\[[0-9;:?<>= ]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[=>78])")


def screen(output: bytes, columns: int, rows: int) -> list[str]:
    """The rows that `output` leaves on a screen of `columns` x `rows`. It knows cursor moves and text, and it skips
    styles. Each character takes one cell, which holds for the ASCII and the box characters of the bar."""
    grid = [[" "] * columns for _ in range(rows)]
    row = column = 0
    for token in ESCAPE.split(output.decode("utf-8", "replace")):
        if token.startswith("\x1b["):
            if token.endswith("H"):
                parts = token[2:-1].split(";")
                row = max(0, int(parts[0] or 1) - 1) if parts and parts[0].isdigit() else 0
                column = max(0, int(parts[1] or 1) - 1) if len(parts) > 1 and parts[1].isdigit() else 0
            elif token.endswith("J") and token[2:-1] in ("2", "3"):
                grid = [[" "] * columns for _ in range(rows)]
            continue
        if token.startswith("\x1b"):
            continue
        for character in token:
            if character == "\r":
                column = 0
            elif character == "\n":
                row += 1
            elif character >= " " and row < rows and column < columns:
                grid[row][column] = character
                column += 1
    return ["".join(line).rstrip() for line in grid]


def run(
    binary: Path,
    cwd: Path,
    columns: int,
    rows: int,
    steps: list[tuple[float, bytes]],
    limit: float,
    state: Path,
    variables: dict[str, str],
) -> tuple[bytes, list[int]]:
    """Run `binary` in `cwd` on a pseudo-terminal with the profile in `state`, and send each step after its wait. Give
    the output, and the length of the output before each step. The quit draws a blank frame, so the screen of the run is
    the one before the last key. `variables` go into the environment of the child."""
    # YUKE_APPNAME renames the profile folder, which the stub profile and the session read expect as `yuke`.
    env = {key: value for key, value in os.environ.items() if key not in ("TERM_PROGRAM", "YUKE_APPNAME")}
    env["TERM"] = "xterm-256color"
    env.update(variables)
    for variable, name in (("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache")):
        env[variable] = str(state / name)
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        try:
            os.execve(binary, [str(binary)], env)
        except BaseException:
            # The child must not go on in the code of the driver, which removes the state and stops the stub.
            os._exit(127)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))
    output = bytearray()

    def read_for(seconds: float) -> None:
        end = time.monotonic() + seconds
        while (left := end - time.monotonic()) > 0:
            ready, _, _ = select.select([fd], [], [], min(left, 0.05))
            if ready:
                try:
                    output.extend(os.read(fd, 65536))
                except OSError:
                    return

    seen: list[int] = []
    try:
        for wait, data in steps:
            read_for(wait)
            seen.append(len(output))
            os.write(fd, data)
        # The last step quits. A child that still runs at the limit gets SIGTERM, then SIGKILL.
        deadline = time.monotonic() + limit
        while time.monotonic() < deadline:
            read_for(0.1)
            if os.waitpid(pid, os.WNOHANG)[0] == pid:
                pid = 0
                break
        if pid != 0:
            os.kill(pid, signal.SIGTERM)
            read_for(1)
            if os.waitpid(pid, os.WNOHANG)[0] != pid:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)
            raise SystemExit(f"yuke did not quit within {limit} s after the last key; the driver stopped it")
    finally:
        os.close(fd)
    return bytes(output), seen


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=WORKSPACE / "target/debug/yuke")
    parser.add_argument("--cwd", type=Path, default=WORKSPACE)
    parser.add_argument("--size", default="100x20", help="COLUMNSxROWS")
    parser.add_argument(
        "--keys",
        default="2:ctrl+q",
        help="Comma-separated WAIT:KEY steps; the last key must quit. Keys: one character, or " + ", ".join(KEYS),
    )
    parser.add_argument("--limit", type=float, default=5, help="Seconds to wait for the exit after the last key")
    parser.add_argument("--config", help='The text of config.json, such as \'{"plugins": ["/path/to/plugin"]}\'')
    parser.add_argument("--env", action="append", default=[], help="KEY=VALUE for the child, such as TERM_PROGRAM=x")
    parser.add_argument("--screens", action="store_true", help="Print the screen before each step, not only the last")
    parser.add_argument("--provider", action="store_true", help="Serve the stub provider and save it as the choice")
    parser.add_argument(
        "--state", type=Path, help="Keep the profile in this new or kept folder, so a later run sees its sessions"
    )
    parser.add_argument("--reply-seconds", type=float, default=0, help="The wait of the stub before its reply ends")
    args = parser.parse_args()
    try:
        columns, rows = (int(part) for part in args.size.split("x"))
        steps = []
        for step in args.keys.split(","):
            wait, key = step.split(":", 1)
            if key == "":
                raise ValueError(f"the step {step!r} has no key")
            # A key that is no name, such as `v` after `ctrl+k` or `/new`, sends its text.
            steps.append((float(wait), KEYS[key] if key in KEYS else key.encode()))
        variables = dict(entry.split("=", 1) for entry in args.env)
    except ValueError as error:
        parser.error(f"--size takes COLUMNSxROWS, --keys WAIT:KEY steps, and --env KEY=VALUE: {error}")
    if not args.binary.is_file():
        parser.error(f"no binary at {args.binary}: run `mise exec -- cargo build -p yuke`")
    # yuke takes a relative XDG folder for an unset one, and then it uses the profile of the user.
    state = args.state.resolve() if args.state else Path(tempfile.mkdtemp(prefix="yuke-tui-state-"))
    state.mkdir(parents=True, exist_ok=True)
    server = None
    try:
        if args.config is not None:
            (state / "config/yuke").mkdir(parents=True, exist_ok=True)
            (state / "config/yuke/config.json").write_text(args.config)
        if args.provider:
            server, requests = start_stub(args.reply_seconds)
            write_stub_profile(state, server.server_address[1])
        output, seen = run(args.binary, args.cwd, columns, rows, steps, args.limit, state, variables)
        result: dict = {"rows": screen(output[: seen[-1]], columns, rows)}
        if args.screens:
            result["screens"] = [screen(output[:end], columns, rows) for end in seen]
        if server is not None:
            result["requests"] = requests
            result["sessions"] = stored_sessions(state)
    finally:
        if server is not None:
            server.shutdown()
            server.server_close()
        if args.state is None:
            shutil.rmtree(state)
    print(json.dumps(result, indent=1, ensure_ascii=False))


if __name__ == "__main__":
    main()
