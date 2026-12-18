#!/usr/bin/env python3
"""Smoke-test the Clatterforge CLI commands and the Spark MCP adapter.

Runs against a throwaway CLATTERFORGE_STATE directory and a disposable Git repository to
verify multi-name invocation parity, read-only doctor checks, completions, empty status,
and strict state isolation. Spark uses a real enrollment against a disposable loopback forge.
"""

from __future__ import annotations

import argparse
import json
import os
import queue
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path


BIN_NAMES = ("clatterforge", "clforge", "clatter")


def resolve_binary(bin_dir: Path, name: str) -> Path:
    suffix = ".exe" if (os.name == "nt" or sys.platform == "win32") else ""
    candidate = bin_dir / f"{name}{suffix}"
    if not candidate.is_file():
        raise FileNotFoundError(f"Missing CLI binary: {candidate}")
    return candidate


def isolated_env(home_root: Path, state_dir: Path | None = None) -> dict[str, str]:
    env = os.environ.copy()
    for var in (
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "CONDUCTOR_STATE",
        "CLATTERFORGE_TOKEN",
    ):
        env.pop(var, None)
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    env["GIT_CONFIG_SYSTEM"] = os.devnull
    env["GIT_TERMINAL_PROMPT"] = "0"
    env["HOME"] = str(home_root)
    env["USERPROFILE"] = str(home_root)
    env["APPDATA"] = str(home_root / "AppData" / "Roaming")
    env["LOCALAPPDATA"] = str(home_root / "AppData" / "Local")
    env["XDG_CONFIG_HOME"] = str(home_root / ".config")
    env["XDG_DATA_HOME"] = str(home_root / ".local" / "share")
    env["CLATTERFORGE_CONFIG"] = str(home_root / "nonexistent-cli.toml")
    if state_dir is not None:
        env["CLATTERFORGE_STATE"] = str(state_dir)
    else:
        env.pop("CLATTERFORGE_STATE", None)
    return env


def run_cli(
    exe: Path, args: list[str], cwd: Path, state_dir: Path, home_root: Path
) -> subprocess.CompletedProcess[str]:
    env = isolated_env(home_root, state_dir)
    return subprocess.run(
        [str(exe), *args],
        cwd=str(cwd),
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
        timeout=30,
    )


def init_disposable_repo(repo_dir: Path, home_root: Path) -> None:
    repo_dir.mkdir(parents=True, exist_ok=True)
    env = isolated_env(home_root, None)
    subprocess.run(["git", "init", "-q"], cwd=str(repo_dir), env=env, check=True)
    subprocess.run(
        ["git", "config", "core.autocrlf", "false"], cwd=str(repo_dir), env=env, check=True
    )
    subprocess.run(
        ["git", "config", "user.name", "Clatterforge Smoke"],
        cwd=str(repo_dir),
        env=env,
        check=True,
    )
    subprocess.run(
        ["git", "config", "user.email", "smoke@example.invalid"],
        cwd=str(repo_dir),
        env=env,
        check=True,
    )
    (repo_dir / "README.md").write_text("# Smoke Repo\n", encoding="utf-8")
    subprocess.run(["git", "add", "README.md"], cwd=str(repo_dir), env=env, check=True)
    subprocess.run(
        [
            "git",
            "-c",
            "core.hooksPath=",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "initial",
        ],
        cwd=str(repo_dir),
        env=env,
        check=True,
    )


def verify_binary(
    exe: Path,
    name: str,
    repo_dir: Path,
    state_dir: Path,
    home_root: Path,
    expected_version: str | None = None,
) -> None:
    ver = run_cli(exe, ["--version"], repo_dir, state_dir, home_root)
    if ver.returncode != 0 or not ver.stdout.strip():
        raise RuntimeError(f"{name} --version failed ({ver.returncode}): {ver.stderr}")
    if expected_version:
        target = expected_version.lstrip("v").strip()
        tokens = ver.stdout.strip().split()
        if target not in tokens:
            raise RuntimeError(
                f"{name} --version mismatch: expected {target!r} in {ver.stdout.strip()!r}"
            )

    help_res = run_cli(exe, ["--help"], repo_dir, state_dir, home_root)
    if help_res.returncode != 0:
        raise RuntimeError(f"{name} --help failed ({help_res.returncode}): {help_res.stderr}")
    for token in ("new", "status", "approve", "run", "review", "doctor", "completions"):
        if token not in help_res.stdout:
            raise RuntimeError(f"{name} --help missing command '{token}'")

    doc = run_cli(exe, ["doctor", "--json"], repo_dir, state_dir, home_root)
    if doc.returncode != 0:
        raise RuntimeError(f"{name} doctor --json failed ({doc.returncode}): {doc.stderr}")
    report = json.loads(doc.stdout)
    if report.get("command") != name:
        raise RuntimeError(f"Expected doctor command '{name}', got {report.get('command')!r}")
    if Path(report["state"]["path"]) != state_dir:
        raise RuntimeError(
            f"Expected resolved state path {state_dir}, got {report['state']['path']}"
        )
    if not report["git"].get("cwd_repo"):
        raise RuntimeError(f"{name} doctor did not detect disposable Git checkout")

    status = run_cli(exe, ["status", "--json"], repo_dir, state_dir, home_root)
    if status.returncode != 0:
        raise RuntimeError(f"{name} status --json failed ({status.returncode}): {status.stderr}")
    rows = json.loads(status.stdout)
    if rows != []:
        raise RuntimeError(f"Expected empty board [] on fresh state, got {rows!r}")

    for shell in ("bash", "powershell"):
        comp = run_cli(
            exe, ["completions", shell, "--alias", "forge"], repo_dir, state_dir, home_root
        )
        if comp.returncode != 0:
            raise RuntimeError(
                f"{name} completions {shell} failed ({comp.returncode}): {comp.stderr}"
            )
        if name not in comp.stdout or "forge" not in comp.stdout:
            raise RuntimeError(f"{name} completions {shell} output missing binary or alias")

    if (repo_dir / ".clatterforge").exists() or (repo_dir / ".conductor").exists():
        raise RuntimeError(f"{name} polluted disposable target repository with state folder")


def verify_spark(bin_dir: Path, root: Path, expected_version: str | None) -> None:
    forge = resolve_binary(bin_dir, "clatterforge")
    spark = resolve_binary(bin_dir, "clatterforge-edge")
    state = root / "forge"
    home = root / "home"
    client_dir = root / "spark-client"
    client_dir.mkdir()
    version = run_cli(spark, ["--version"], client_dir, client_dir / "state", client_dir)
    version.check_returncode()
    name, _, spark_version = version.stdout.strip().partition(" ")
    if name != "clatterforge-edge" or not spark_version or (
        expected_version and spark_version != expected_version.lstrip("v").strip()
    ):
        raise RuntimeError(f"Unexpected Spark version: {version.stdout.strip()!r}")
    # Keep the credential file private through the enclosing temporary directory.
    token_file = root / "spark enrollment.token"
    created = run_cli(
        forge, ["--local", "--by", "smoke", "--json", "spark", "create",
                "--display-name", "Smoke Spark", "--operations", "inspect",
                "--token-file", str(token_file)], root, state, home,
    )
    created.check_returncode()
    client_id = json.loads(created.stdout)["enrollment"]["client_id"]

    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    server = subprocess.Popen(
        [str(forge), "--local", "serve", "--port", str(port)],
        cwd=root, env=isolated_env(home, state), stdout=subprocess.DEVNULL,
    )
    try:
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            if server.poll() is not None:
                raise RuntimeError(f"Disposable forge exited with status {server.returncode}")
            if (state / "serve-token").is_file():
                break
            time.sleep(0.05)
        else:
            raise RuntimeError("Disposable forge did not become ready")

        env = isolated_env(client_dir, client_dir / "state")
        env["NO_PROXY"] = "127.0.0.1"
        env["CONDUCTOR_EDGE_TOKEN"] = "ignored-because-token-file-takes-precedence"
        env.pop("CF_ACCESS_CLIENT_ID", None)
        env.pop("CF_ACCESS_CLIENT_SECRET", None)
        with subprocess.Popen(
            [str(spark), "--main-url", f"http://127.0.0.1:{port}", "--token-file",
             str(token_file), "--timeout-ms", "3000"],
            cwd=client_dir, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            text=True, encoding="utf-8",
        ) as process:
            assert process.stdin is not None and process.stdout is not None
            replies = queue.Queue()

            def read_stdout() -> None:
                for line in process.stdout:
                    replies.put(line)
                replies.put("")

            reader = threading.Thread(target=read_stdout, daemon=True)
            reader.start()

            def send(method: str, params: dict | None = None, request_id: int | None = None) -> dict:
                message = {"jsonrpc": "2.0", "method": method}
                if params is not None:
                    message["params"] = params
                if request_id is not None:
                    message["id"] = request_id
                process.stdin.write(json.dumps(message) + "\n")
                process.stdin.flush()
                if request_id is None:
                    return {}
                try:
                    line = replies.get(timeout=15)
                except queue.Empty:
                    raise RuntimeError(f"Spark timed out responding to {method}") from None
                if not line:
                    raise RuntimeError(f"Spark closed stdout during {method}")
                reply = json.loads(line)
                if reply.get("id") != request_id:
                    raise RuntimeError(f"Unexpected Spark reply to {method}: {reply!r}")
                return reply

            try:
                handshake = send("initialize", {
                    "protocolVersion": "2024-11-05", "capabilities": {},
                    "clientInfo": {"name": "release-smoke", "version": "1"},
                }, 1)["result"]
                info = handshake["serverInfo"]
                if info["name"] != name or info["version"] != spark_version:
                    raise RuntimeError(f"Unexpected Spark server identity: {info!r}")
                send("notifications/initialized")
                tools = send("tools/list", {}, 2)["result"]["tools"]
                if "conductor_list_tasks" not in {tool["name"] for tool in tools}:
                    raise RuntimeError("Spark did not advertise conductor_list_tasks")
                call = {"name": "conductor_list_tasks", "arguments": {"request_id": "spark-smoke"}}
                result = send("tools/call", call, 3)["result"]["structuredContent"]
                if result != {"tasks": [], "request_id": "spark-smoke"}:
                    raise RuntimeError(f"Unexpected result from disposable forge: {result!r}")
                run_cli(forge, ["--local", "--by", "smoke", "spark", "revoke", client_id,
                                "--reason", "release smoke"], root, state, home).check_returncode()
                denied = send("tools/call", call, 4)
                if "was revoked" not in denied.get("error", {}).get("message", ""):
                    raise RuntimeError(f"Spark did not propagate the forge's revocation: {denied!r}")
                process.stdin.close()
                if process.wait(timeout=10):
                    raise RuntimeError(f"Spark did not exit cleanly: {process.returncode}")
            finally:
                if process.poll() is None:
                    process.kill()
                process.wait()
                reader.join()
    finally:
        if server.poll() is None:
            server.terminate()
        server.wait(timeout=10)

    if any(client_dir.iterdir()):
        raise RuntimeError("Spark wrote files to its client directory")
    print("[ok] Spark completed MCP initialization, forwarded an authenticated call, and propagated revocation")


def main() -> int:
    parser = argparse.ArgumentParser(description="Smoke-test Clatterforge CLI binaries.")
    parser.add_argument(
        "bin_dir",
        nargs="?",
        default="target/debug",
        help="Directory containing the Clatterforge CLI and Spark executables",
    )
    parser.add_argument(
        "--expected-version",
        help="Fail unless `<binary> --version` reports this version string",
    )
    args = parser.parse_args()
    bin_dir = Path(args.bin_dir).resolve()

    with tempfile.TemporaryDirectory(prefix="clatterforge-cli-smoke-") as tmp:
        tmp_path = Path(tmp).resolve()
        home_root = tmp_path / "home"
        home_root.mkdir(parents=True, exist_ok=True)
        repo_dir = tmp_path / "repo"
        init_disposable_repo(repo_dir, home_root)
        for idx, name in enumerate(BIN_NAMES):
            exe = resolve_binary(bin_dir, name)
            state_dir = tmp_path / f"state-{idx}"
            verify_binary(
                exe,
                name,
                repo_dir,
                state_dir,
                home_root,
                expected_version=args.expected_version,
            )
            print(f"[ok] {name} ({exe.name}) passed smoke checks")
        verify_spark(bin_dir, tmp_path, args.expected_version)

    return 0


if __name__ == "__main__":
    sys.exit(main())
