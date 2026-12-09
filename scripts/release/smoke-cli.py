#!/usr/bin/env python3
"""Smoke-test all three Clatterforge CLI command names (`clatterforge`, `clforge`, `clatter`).

Runs against a throwaway CLATTERFORGE_STATE directory and a disposable Git repository to
verify multi-name invocation parity, read-only doctor checks, completions, empty status,
and strict state isolation (never writes `.clatterforge/` inside the target repository).
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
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


def main() -> int:
    parser = argparse.ArgumentParser(description="Smoke-test Clatterforge CLI binaries.")
    parser.add_argument(
        "bin_dir",
        nargs="?",
        default="target/debug",
        help="Directory containing clatterforge, clforge, and clatter executables",
    )
    parser.add_argument(
        "--expected-version",
        help="Fail unless `<binary> --version` reports this version string",
    )
    args = parser.parse_args()
    bin_dir = Path(args.bin_dir).resolve()

    with tempfile.TemporaryDirectory(prefix="clatterforge-cli-smoke-") as tmp:
        tmp_path = Path(tmp)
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

    return 0


if __name__ == "__main__":
    sys.exit(main())
