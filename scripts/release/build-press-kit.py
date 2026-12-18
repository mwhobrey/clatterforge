#!/usr/bin/env python3
"""Build a local Clatterforge release press kit bundle in dist/press-kit/.

Generates markdown fact sheets, social post drafts with character counts, video
storyboard, brand & screenshot copies, isolated CLI walkthrough transcript,
social cards (Pillow), and CLI walkthrough MP4/GIF video (ffmpeg), then runs
the repository's privacy and retired-claims gates over all generated text.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from datetime import date as dt_date
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import zipfile
from typing import Any


REPO_ROOT = Path(__file__).resolve().parents[2]
TAURI_CONF = REPO_ROOT / "gui" / "src-tauri" / "tauri.conf.json"

DEFAULT_REPO_URL = "https://github.com/<owner>/clatterforge"
DEFAULT_SITE_URL = "https://<owner>.github.io/clatterforge/"

MARK_POLYGON_MAIN = [
    (380, 180), (840, 180), (732, 288), (426, 288), (288, 426),
    (288, 610), (362, 684), (362, 436), (466, 436), (466, 486),
    (700, 486), (612, 574), (466, 574), (466, 706), (736, 706),
    (840, 820), (354, 820), (184, 650), (184, 376),
]
MARK_POLYGON_ACCENT = [
    (446, 348), (816, 348), (724, 436), (362, 436),
]

PALETTE = {
    "ink": (12, 17, 24),
    "ink2": (16, 24, 35),
    "panel": (20, 29, 41),
    "rule": (38, 53, 69),
    "rule2": (52, 71, 90),
    "orange": (255, 117, 79),
    "teal": (102, 216, 206),
    "steel": (141, 157, 173),
    "dim": (122, 139, 156),
    "white": (242, 245, 247),
    "text": (207, 216, 224),
    "grid_coarse": (25, 34, 46),
    "grid_fine": (17, 24, 33),
}


@dataclass
class DemoStep:
    title: str
    command: str
    output: str
    pause_seconds: float = 2.6


@dataclass
class PressKitConfig:
    version: str
    date: str
    headline: str
    summary: str
    highlights: list[str]
    repo_url: str
    site_url: str
    release_url: str
    spotlight_label: str | None = None
    spotlight_url: str | None = None
    spotlight_summary: str | None = None


def default_version() -> str:
    if TAURI_CONF.is_file():
        data = json.loads(TAURI_CONF.read_text(encoding="utf-8"))
        v = str(data.get("version", "")).strip()
        if v:
            return v
    return "0.2.0"


def load_script_module(rel_path: str, mod_name: str):
    path = REPO_ROOT / rel_path
    spec = importlib.util.spec_from_file_location(mod_name, path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"Unable to load gate module: {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def scrub_paths(text: str, replacements: list[tuple[Path, str]]) -> str:
    """Replace temporary host paths (forward, backslash, resolved, and 8.3 forms) with neutral placeholders."""
    candidates: list[tuple[str, str]] = []
    for raw_path, label in replacements:
        variants = {raw_path}
        try:
            variants.add(raw_path.resolve())
        except OSError:
            pass
        for path_obj in variants:
            s = str(path_obj)
            if not s or len(s) < 3:
                continue
            candidates.append((s, label))
            candidates.append((s.replace("\\", "/"), label))
            candidates.append((s.replace("/", "\\"), label))
            if s.startswith("\\\\?\\"):
                trimmed = s[4:]
                candidates.append((trimmed, label))
                candidates.append((trimmed.replace("\\", "/"), label))
    # Replace longest needles first so specific subdirs win over parent temp roots.
    seen: set[str] = set()
    ordered: list[tuple[str, str]] = []
    for needle, label in sorted(candidates, key=lambda kv: len(kv[0]), reverse=True):
        key = needle.lower() if os.name == "nt" else needle
        if key not in seen:
            seen.add(key)
            ordered.append((needle, label))

    out = text
    flags = re.IGNORECASE if os.name == "nt" else 0
    for needle, label in ordered:
        out = re.sub(re.escape(needle), lambda _m, rep=label: rep, out, flags=flags)
    return out


def isolated_env(home_root: Path, state_dir: Path | None, bin_dirs: list[Path]) -> dict[str, str]:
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
        "CLATTERFORGE_REMOTE",
        "CLATTERFORGE_URL",
        "CLATTERFORGE_ACTOR",
    ):
        env.pop(var, None)
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    env["GIT_CONFIG_SYSTEM"] = os.devnull
    env["GIT_TERMINAL_PROMPT"] = "0"
    env["NO_COLOR"] = "1"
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
    unique_dirs: list[str] = []
    for d in bin_dirs:
        s = str(d)
        if s and s not in unique_dirs:
            unique_dirs.append(s)
    if os.name == "nt":
        sys32 = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32")
        if sys32 not in unique_dirs:
            unique_dirs.append(sys32)
    env["PATH"] = os.pathsep.join(unique_dirs)
    return env


def run_checked(cmd: list[str], cwd: Path, env: dict[str, str]) -> str:
    proc = subprocess.run(
        cmd,
        cwd=str(cwd),
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"Command failed ({proc.returncode}): {' '.join(cmd)}\n"
            f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc.stdout


def trim_lines(text: str, max_lines: int) -> str:
    lines = [line.rstrip() for line in text.strip().splitlines()]
    if len(lines) <= max_lines:
        return "\n".join(lines)
    kept = lines[: max_lines - 1]
    kept.append(f"... ({len(lines) - (max_lines - 1)} more lines)")
    return "\n".join(kept)


def format_doctor_excerpt(raw: str) -> str:
    """Keep read-only doctor highlights crisp and fit for a 720p terminal frame."""
    keep: list[str] = []
    for line in raw.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        if any(
            line.startswith(prefix)
            for prefix in (
                "clforge ",
                "clatterforge ",
                "clatter ",
                "[ok]",
                "[info]",
                "[warn]",
                "[fail]",
                "providers:",
                "  [",
            )
        ):
            keep.append(line.rstrip())
    if not keep:
        return trim_lines(raw, 11)
    return trim_lines("\n".join(keep), 13)


def format_detail_excerpt(raw: str, show_verdicts: bool = False) -> str:
    """Keep the concise task status, short digest, and verdicts block readable inside a terminal card."""
    out: list[str] = []
    in_verdicts = False
    for line in raw.splitlines():
        s = line.strip()
        if not s:
            continue
        if line.startswith("fake ") or line.startswith("agent "):
            out.append(line.rstrip())
        elif s.startswith("revision:"):
            out.append(line.split("  (pass ")[0].rstrip())
        elif s.startswith("digest:"):
            parts = line.split("  (pass ")[0].rstrip()
            if len(parts) > 48:
                parts = parts[:44] + "..."
            out.append(parts)
        elif any(s.startswith(p) for p in ("objective:", "repository:", "approved:", "attempts:")):
            out.append(line.rstrip())
        elif s.startswith("- ") and "outcome=" in s:
            out.append(line.rstrip())
        elif show_verdicts and s.startswith("verdicts:"):
            in_verdicts = True
            out.append(line.rstrip())
        elif show_verdicts and in_verdicts and any(s.startswith(p) for p in ("process:", "verification:", "review:")):
            out.append(line.rstrip())
        elif show_verdicts and in_verdicts:
            in_verdicts = False
    if not out:
        return trim_lines(raw, 10)
    return trim_lines("\n".join(out), 14)


def capture_cli_demo(cli_bin: Path, display_version: str) -> list[DemoStep]:
    """Run an isolated disposable fixture workflow using the deterministic fake worker."""
    exe = cli_bin.resolve()
    if not exe.is_file():
        raise FileNotFoundError(f"CLI executable not found: {exe}")

    git_path = shutil.which("git")
    if not git_path:
        raise RuntimeError("git executable is required to capture CLI demo")
    bin_dirs = [exe.parent, Path(git_path).resolve().parent]

    with tempfile.TemporaryDirectory(prefix="clatterforge-presskit-") as tmp:
        tmp_path = Path(tmp)
        home_root = tmp_path / "demo-home"
        repo_dir = tmp_path / "demo-repo"
        state_dir = tmp_path / "clatterforge-state"
        home_root.mkdir(parents=True, exist_ok=True)
        repo_dir.mkdir(parents=True, exist_ok=True)
        state_dir.mkdir(parents=True, exist_ok=True)

        env = isolated_env(home_root, state_dir, bin_dirs)
        git_exe = git_path

        # 1. Disposable git repository (never touches real user repos or git config).
        run_checked([git_exe, "init", "-b", "main"], repo_dir, env)
        run_checked([git_exe, "config", "core.autocrlf", "false"], repo_dir, env)
        run_checked([git_exe, "config", "user.name", "Demo Operator"], repo_dir, env)
        run_checked([git_exe, "config", "user.email", "demo@example.invalid"], repo_dir, env)
        (repo_dir / "README.md").write_text("# Demo Repository\n", encoding="utf-8")
        (repo_dir / "AGENTS.md").write_text(
            "Create only the approved fixture output. Keep verification independent.\n",
            encoding="utf-8",
        )
        run_checked([git_exe, "add", "."], repo_dir, env)
        run_checked(
            [git_exe, "-c", "core.hooksPath=", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "initial"],
            repo_dir,
            env,
        )

        # 2. Register repo & queue one fixture task via store commands.
        reg_out = run_checked([str(exe), "--json", "store", "register", str(repo_dir)], repo_dir, env)
        repo_id = json.loads(reg_out)["id"]

        created_out = run_checked(
            [
                str(exe),
                "--json",
                "store",
                "create",
                repo_id,
                "Add supervised fixture module",
                "--acceptance",
                "Independent host check verifies exact expected output",
                "--contents",
                "// Supervised fixture output\npub fn verified() -> bool { true }\n",
            ],
            repo_dir,
            env,
        )
        created = json.loads(created_out)
        task_id = str(created["task"]["id"])
        short_id = task_id[:8]
        digest = str(created["assignment_digest"])

        replacements = [
            (repo_dir, "~/demo-repo"),
            (state_dir, "~/clatterforge-state"),
            (home_root, "~/demo-home"),
            (exe.parent, "~/bin"),
            (tmp_path, "~/tmp"),
        ]

        def scrub(text: str) -> str:
            cleaned = scrub_paths(text, replacements)
            # Strip trailing temp-workspace identifiers in generated worktree names if needed.
            return cleaned

        steps: list[DemoStep] = []

        # Step 1: doctor
        doc_out = run_checked([str(exe), "--no-color", "doctor"], repo_dir, env)
        steps.append(
            DemoStep(
                title="Read-only environment & transport doctor",
                command="clforge doctor",
                output=format_doctor_excerpt(scrub(doc_out)),
                pause_seconds=2.6,
            )
        )

        # Step 2: status --here
        status_out = run_checked([str(exe), "--no-color", "status", "--here"], repo_dir, env)
        steps.append(
            DemoStep(
                title="Queue filtered to current Git checkout",
                command="clforge status --here",
                output=trim_lines(scrub(status_out), 10),
                pause_seconds=2.3,
            )
        )

        # Step 3: approve bound to revision + digest
        approve_out = run_checked(
            [
                str(exe),
                "--no-color",
                "--by",
                "Demo Operator",
                "approve",
                short_id,
                "--revision",
                "1",
                "--digest",
                digest,
            ],
            repo_dir,
            env,
        )
        steps.append(
            DemoStep(
                title="Digest-bound scope & verifier approval",
                command=f"clforge approve {short_id} --revision 1 --digest {digest[:12]}...",
                output=format_detail_excerpt(scrub(approve_out), show_verdicts=True),
                pause_seconds=2.4,
            )
        )

        # Step 4: supervised run
        run_out = run_checked(
            [str(exe), "--no-color", "run", short_id, "--revision", "2"],
            repo_dir,
            env,
        )
        steps.append(
            DemoStep(
                title="Supervised run in isolated worktree",
                command=f"clforge run {short_id} --revision 2",
                output=format_detail_excerpt(scrub(run_out), show_verdicts=True),
                pause_seconds=2.6,
            )
        )

        # Step 5: diff
        diff_out = run_checked([str(exe), "--no-color", "diff", short_id], repo_dir, env)
        steps.append(
            DemoStep(
                title="Inspect isolated candidate diff",
                command=f"clforge diff {short_id}",
                output=trim_lines(scrub(diff_out), 14),
                pause_seconds=2.8,
            )
        )

        # Step 6: show with separate verdicts
        show_out = run_checked([str(exe), "--no-color", "show", short_id], repo_dir, env)
        steps.append(
            DemoStep(
                title="Separate process, verifier, and review verdicts",
                command=f"clforge show {short_id}",
                output=format_detail_excerpt(scrub(show_out), show_verdicts=True),
                pause_seconds=3.2,
            )
        )

        # Step 7: opt-in `forge` shell completions
        shell_name = "powershell" if os.name == "nt" else "bash"
        comp_out = run_checked(
            [str(exe), "completions", shell_name, "--alias", "forge"],
            repo_dir,
            env,
        )
        steps.append(
            DemoStep(
                title="Opt-in `forge` alias via shell completions",
                command=f"clforge completions {shell_name} --alias forge",
                output=trim_lines(scrub(comp_out), 9),
                pause_seconds=2.4,
            )
        )

        # Verify version banner executes cleanly too.
        ver_out = run_checked([str(exe), "--version"], repo_dir, env).strip()
        if ver_out and display_version:
            steps.insert(
                0,
                DemoStep(
                    title="Three command names: clatterforge, clforge, clatter",
                    command="clforge --version",
                    output=f"{ver_out}  (binaries: clatterforge, clforge, clatter)",
                    pause_seconds=1.9,
                ),
            )
        return steps


def find_font(candidates: list[str], size: int):
    from PIL import ImageFont

    search_dirs: list[Path] = []
    if os.name == "nt":
        win_fonts = Path(os.environ.get("WINDIR", r"C:\Windows")) / "Fonts"
        search_dirs.append(win_fonts)
    else:
        search_dirs.extend(
            [
                Path("/usr/share/fonts"),
                Path("/usr/local/share/fonts"),
                Path("/System/Library/Fonts"),
                Path("/Library/Fonts"),
                Path.home() / ".local" / "share" / "fonts",
            ]
        )

    for name in candidates:
        for base in search_dirs:
            direct = base / name
            if direct.is_file():
                try:
                    return ImageFont.truetype(str(direct), size)
                except OSError:
                    pass
    for name in candidates:
        try:
            return ImageFont.truetype(name, size)
        except OSError:
            continue
    return ImageFont.load_default()


def load_fonts():
    sans_bold = [
        "segoeuib.ttf",
        "arialbd.ttf",
        "bahnschrift.ttf",
        "DejaVuSans-Bold.ttf",
        "LiberationSans-Bold.ttf",
    ]
    sans_reg = [
        "segoeui.ttf",
        "arial.ttf",
        "DejaVuSans.ttf",
        "LiberationSans-Regular.ttf",
    ]
    mono_bold = [
        "CascadiaMono.ttf",
        "consolab.ttf",
        "DejaVuSansMono-Bold.ttf",
        "LiberationMono-Bold.ttf",
    ]
    mono_reg = [
        "CascadiaMono.ttf",
        "consola.ttf",
        "DejaVuSansMono.ttf",
        "LiberationMono-Regular.ttf",
    ]
    return {
        "h1_wide": find_font(sans_bold, 50),
        "h1_sq": find_font(sans_bold, 58),
        "body_wide": find_font(sans_reg, 22),
        "body_sq": find_font(sans_reg, 26),
        "bullet_wide": find_font(sans_reg, 19),
        "bullet_sq": find_font(sans_reg, 23),
        "mono_brand": find_font(mono_bold, 22),
        "mono_badge": find_font(mono_bold, 17),
        "mono_meta": find_font(mono_reg, 15),
        "term_title": find_font(mono_bold, 17),
        "term_sub": find_font(sans_reg, 22),
        "term_code": find_font(mono_reg, 17),
        "term_code_sm": find_font(mono_reg, 14),
        "term_cmd": find_font(mono_bold, 19),
    }


def draw_drafting_sheet(img, draw, margin: int = 32, fine_grid: bool = True) -> None:
    w, h = img.size
    draw.rectangle([0, 0, w, h], fill=PALETTE["ink"])
    if fine_grid:
        for x in range(0, w, 16):
            draw.line([(x, 0), (x, h)], fill=PALETTE["grid_fine"], width=1)
        for y in range(0, h, 16):
            draw.line([(0, y), (w, y)], fill=PALETTE["grid_fine"], width=1)
    for x in range(0, w, 40):
        draw.line([(x, 0), (x, h)], fill=PALETTE["grid_coarse"], width=1)
    for y in range(0, h, 40):
        draw.line([(0, y), (w, y)], fill=PALETTE["grid_coarse"], width=1)

    # Outer engineering sheet frame + double inset hairline
    draw.rectangle([margin, margin, w - margin, h - margin], outline=PALETTE["rule2"], width=2)
    draw.rectangle(
        [margin + 7, margin + 7, w - margin - 7, h - margin - 7],
        outline=PALETTE["rule"],
        width=1,
    )
    # Corner crop marks outside the frame
    m = margin
    cm = 14
    for (cx, cy, dx, dy) in [
        (m - 8, m - 8, -1, -1),
        (w - m + 8, m - 8, 1, -1),
        (m - 8, h - m + 8, -1, 1),
        (w - m + 8, h - m + 8, 1, 1),
    ]:
        draw.line([(cx, cy), (cx + dx * cm, cy)], fill=PALETTE["steel"], width=1)
        draw.line([(cx, cy), (cx, cy + dy * cm)], fill=PALETTE["steel"], width=1)


def draw_brand_mark(draw, x: float, y: float, size: float) -> None:
    scale = size / 1024.0
    main_pts = [(x + px * scale, y + py * scale) for px, py in MARK_POLYGON_MAIN]
    accent_pts = [(x + px * scale, y + py * scale) for px, py in MARK_POLYGON_ACCENT]
    draw.polygon(main_pts, fill=PALETTE["white"])
    draw.polygon(accent_pts, fill=PALETTE["orange"])


def wrap_lines(draw, text: str, font, max_width: int) -> list[str]:
    words = text.split()
    if not words:
        return []
    lines: list[str] = []
    current = words[0]
    for word in words[1:]:
        candidate = f"{current} {word}"
        box = draw.textbbox((0, 0), candidate, font=font)
        if (box[2] - box[0]) <= max_width:
            current = candidate
        else:
            lines.append(current)
            current = word
    lines.append(current)
    return lines


def draw_wrapped(draw, x: int, y: int, text: str, font, max_width: int, fill, line_gap: int = 8) -> int:
    lines = wrap_lines(draw, text, font, max_width)
    cur_y = y
    for line in lines:
        draw.text((x, cur_y), line, font=font, fill=fill)
        box = draw.textbbox((0, 0), "Ag", font=font)
        cur_y += (box[3] - box[1]) + line_gap
    return cur_y


def render_release_card_wide(cfg: PressKitConfig, dest: Path) -> None:
    from PIL import Image, ImageDraw

    w, h = 1280, 640
    img = Image.new("RGB", (w, h), PALETTE["ink"])
    draw = ImageDraw.Draw(img)
    fonts = load_fonts()
    m = 28
    draw_drafting_sheet(img, draw, margin=m)

    inner_x = m + 36
    inner_right = w - m - 36
    max_w = inner_right - inner_x

    # Header bar
    draw_brand_mark(draw, inner_x - 6, m + 22, 54)
    draw.text((inner_x + 56, m + 35), "CLATTERFORGE", font=fonts["mono_brand"], fill=PALETTE["white"])

    pill_text = f"RELEASE v{cfg.version}"
    pbox = draw.textbbox((0, 0), pill_text, font=fonts["mono_badge"])
    pw = (pbox[2] - pbox[0]) + 28
    ph = 34
    px = inner_right - pw
    py = m + 31
    draw.rounded_rectangle([px, py, px + pw, py + ph], radius=4, fill=PALETTE["orange"])
    draw.text((px + 14, py + 7), pill_text, font=fonts["mono_badge"], fill=PALETTE["ink"])

    draw.line([(inner_x, m + 84), (inner_right, m + 84)], fill=PALETTE["rule2"], width=1)

    # Main headline & summary
    y = draw_wrapped(draw, inner_x, m + 102, cfg.headline, fonts["h1_wide"], max_w, PALETTE["white"], line_gap=8)
    y += 6
    y = draw_wrapped(draw, inner_x, y, cfg.summary, fonts["body_wide"], max_w, PALETTE["text"], line_gap=7)
    y += 14

    # Highlights (up to 4, clipped gracefully above footer bar)
    footer_top = h - m - 52
    for item in cfg.highlights[:4]:
        lines = wrap_lines(draw, item, fonts["bullet_wide"], max_w - 26)
        needed = len(lines) * 26 + 6
        if y + needed > footer_top - 8:
            break
        draw.rectangle([inner_x + 2, y + 8, inner_x + 11, y + 17], fill=PALETTE["teal"])
        y = draw_wrapped(draw, inner_x + 24, y, item, fonts["bullet_wide"], max_w - 26, PALETTE["white"], line_gap=5)
        y += 4

    # Drafting title block footer
    draw.rectangle([m + 8, footer_top, w - m - 8, h - m - 8], fill=PALETTE["ink2"])
    draw.line([(m + 8, footer_top), (w - m - 8, footer_top)], fill=PALETTE["rule2"], width=1)
    footer_left = f"DRAWING CF-0002  |  REV v{cfg.version}  |  {cfg.date}"
    footer_right = "WINDOWS  ·  MACOS  ·  LINUX  |  APACHE-2.0  |  ALPHA"
    draw.text((inner_x, footer_top + 13), footer_left, font=fonts["mono_meta"], fill=PALETTE["steel"])
    rbox = draw.textbbox((0, 0), footer_right, font=fonts["mono_meta"])
    draw.text((inner_right - (rbox[2] - rbox[0]), footer_top + 13), footer_right, font=fonts["mono_meta"], fill=PALETTE["teal"])

    dest.parent.mkdir(parents=True, exist_ok=True)
    img.save(dest, format="PNG")


def render_release_card_square(cfg: PressKitConfig, dest: Path) -> None:
    from PIL import Image, ImageDraw

    w, h = 1200, 1200
    img = Image.new("RGB", (w, h), PALETTE["ink"])
    draw = ImageDraw.Draw(img)
    fonts = load_fonts()
    m = 36
    draw_drafting_sheet(img, draw, margin=m)

    inner_x = m + 46
    inner_right = w - m - 46
    max_w = inner_right - inner_x

    # Header
    draw_brand_mark(draw, inner_x - 8, m + 34, 72)
    draw.text((inner_x + 74, m + 44), "CLATTERFORGE", font=fonts["mono_brand"], fill=PALETTE["white"])
    draw.text((inner_x + 74, m + 74), "CONTROL THE CHAOS.", font=fonts["mono_meta"], fill=PALETTE["steel"])

    pill_text = f"v{cfg.version} RELEASE"
    pbox = draw.textbbox((0, 0), pill_text, font=fonts["mono_badge"])
    pw = (pbox[2] - pbox[0]) + 32
    ph = 38
    px = inner_right - pw
    py = m + 48
    draw.rounded_rectangle([px, py, px + pw, py + ph], radius=4, fill=PALETTE["orange"])
    draw.text((px + 16, py + 9), pill_text, font=fonts["mono_badge"], fill=PALETTE["ink"])

    draw.line([(inner_x, m + 126), (inner_right, m + 126)], fill=PALETTE["rule2"], width=1)

    y = draw_wrapped(draw, inner_x, m + 158, cfg.headline, fonts["h1_sq"], max_w, PALETTE["white"], line_gap=10)
    y += 18
    y = draw_wrapped(draw, inner_x, y, cfg.summary, fonts["body_sq"], max_w, PALETTE["text"], line_gap=10)
    y += 30

    draw.line([(inner_x, y), (inner_x + 140, y)], fill=PALETTE["orange"], width=3)
    y += 28

    footer_top = h - m - 88
    for item in cfg.highlights[:4]:
        lines = wrap_lines(draw, item, fonts["bullet_sq"], max_w - 34)
        needed = len(lines) * 32 + 16
        if y + needed > footer_top - 16:
            break
        draw.rectangle([inner_x + 2, y + 10, inner_x + 14, y + 22], fill=PALETTE["teal"])
        y = draw_wrapped(draw, inner_x + 30, y, item, fonts["bullet_sq"], max_w - 34, PALETTE["white"], line_gap=7)
        y += 14

    draw.rectangle([m + 8, footer_top, w - m - 8, h - m - 8], fill=PALETTE["ink2"])
    draw.line([(m + 8, footer_top), (w - m - 8, footer_top)], fill=PALETTE["rule2"], width=1)
    draw.text((inner_x, footer_top + 16), f"DRAWING CF-0002  |  REV v{cfg.version}  |  {cfg.date}", font=fonts["mono_meta"], fill=PALETTE["steel"])
    draw.text((inner_x, footer_top + 44), "WINDOWS · MACOS · LINUX · STANDALONE CLI · APACHE-2.0 · ALPHA", font=fonts["mono_meta"], fill=PALETTE["teal"])

    dest.parent.mkdir(parents=True, exist_ok=True)
    img.save(dest, format="PNG")


def classify_line_color(line: str):
    stripped = line.lstrip()
    if stripped.startswith("+") and not stripped.startswith("+++"):
        return PALETTE["teal"]
    if stripped.startswith("-") and not stripped.startswith("---"):
        return PALETTE["orange"]
    if stripped.startswith("@@") or stripped.startswith("diff ") or stripped.startswith("index "):
        return PALETTE["steel"]
    if "verdicts:" in stripped or "passed" in stripped or "accepted" in stripped or "approved" in stripped:
        return PALETTE["teal"]
    if "verification:" in stripped or "process:" in stripped or "review:" in stripped:
        return PALETTE["white"]
    if stripped.startswith("..."):
        return PALETTE["dim"]
    return PALETTE["text"]


def render_terminal_frame(
    cfg: PressKitConfig,
    step_idx: int,
    total_steps: int,
    step: DemoStep,
    show_output: bool,
    dest: Path,
) -> None:
    from PIL import Image, ImageDraw

    w, h = 1280, 720
    img = Image.new("RGB", (w, h), PALETTE["ink"])
    draw = ImageDraw.Draw(img)
    fonts = load_fonts()
    m = 24
    draw_drafting_sheet(img, draw, margin=m)

    # Top title banner above terminal pane
    draw_brand_mark(draw, m + 28, m + 18, 42)
    draw.text((m + 80, m + 26), f"CLATTERFORGE v{cfg.version}  —  {step.title}", font=fonts["term_sub"], fill=PALETTE["white"])
    badge = f"STEP {step_idx}/{total_steps}"
    bbox = draw.textbbox((0, 0), badge, font=fonts["mono_badge"])
    bw = (bbox[2] - bbox[0]) + 22
    draw.rounded_rectangle([w - m - 28 - bw, m + 23, w - m - 28, m + 53], radius=4, outline=PALETTE["teal"], fill=PALETTE["ink2"], width=1)
    draw.text((w - m - 28 - bw + 11, m + 28), badge, font=fonts["mono_badge"], fill=PALETTE["teal"])

    # Terminal window
    tx0, ty0, tx1, ty1 = m + 28, m + 74, w - m - 28, h - m - 24
    draw.rounded_rectangle([tx0, ty0, tx1, ty1], radius=8, fill=PALETTE["ink2"], outline=PALETTE["rule2"], width=2)
    draw.rectangle([tx0 + 1, ty0 + 1, tx1 - 1, ty0 + 38], fill=PALETTE["panel"])
    draw.line([(tx0, ty0 + 38), (tx1, ty0 + 38)], fill=PALETTE["rule2"], width=1)
    # Window dots
    for i, c in enumerate([PALETTE["orange"], PALETTE["steel"], PALETTE["teal"]]):
        cx = tx0 + 22 + i * 20
        cy = ty0 + 19
        draw.ellipse([cx - 5, cy - 5, cx + 5, cy + 5], fill=c)
    draw.text((tx0 + 92, ty0 + 10), "clforge  (isolated disposable repo)", font=fonts["term_title"], fill=PALETTE["steel"])

    # Command prompt line
    cx = tx0 + 26
    cy = ty0 + 60
    draw.text((cx, cy), "$ ", font=fonts["term_cmd"], fill=PALETTE["orange"])
    draw.text((cx + 26, cy), step.command, font=fonts["term_cmd"], fill=PALETTE["teal"])

    cy += 38
    draw.line([(cx, cy), (tx1 - 26, cy)], fill=PALETTE["rule"], width=1)
    cy += 16

    if show_output:
        max_chars = 104
        max_y = ty1 - 24
        for raw_line in step.output.splitlines():
            wrapped = textwrap.wrap(raw_line, width=max_chars, replace_whitespace=False) or [""]
            color = classify_line_color(raw_line)
            for chunk in wrapped:
                if cy + 24 > max_y:
                    draw.text((cx, cy), "...", font=fonts["term_code"], fill=PALETTE["dim"])
                    break
                draw.text((cx, cy), chunk, font=fonts["term_code"], fill=color)
                cy += 24
            if cy + 24 > max_y:
                break

    img.save(dest, format="PNG")


def render_walkthrough_still(cfg: PressKitConfig, steps: list[DemoStep], dest: Path) -> None:
    """Render a crisp 2-column 1280x720 overview still from the live fixture demo."""
    from PIL import Image, ImageDraw

    w, h = 1280, 720
    img = Image.new("RGB", (w, h), PALETTE["ink"])
    draw = ImageDraw.Draw(img)
    fonts = load_fonts()
    m = 24
    draw_drafting_sheet(img, draw, margin=m)

    draw_brand_mark(draw, m + 28, m + 18, 42)
    draw.text((m + 80, m + 26), f"CLATTERFORGE v{cfg.version} CLI WORKFLOW", font=fonts["term_sub"], fill=PALETTE["white"])
    right_lbl = "approve -> run -> diff -> independent verdicts"
    rbox = draw.textbbox((0, 0), right_lbl, font=fonts["mono_meta"])
    draw.text((w - m - 28 - (rbox[2] - rbox[0]), m + 31), right_lbl, font=fonts["mono_meta"], fill=PALETTE["teal"])

    approve_step = next((s for s in steps if s.command.startswith("clforge approve")), steps[0])
    run_step = next((s for s in steps if s.command.startswith("clforge run")), steps[min(1, len(steps) - 1)])
    diff_step = next((s for s in steps if s.command.startswith("clforge diff")), steps[-1])
    show_step = next((s for s in steps if s.command.startswith("clforge show")), steps[-1])

    mid_x = w // 2
    panels = [
        (m + 28, m + 74, mid_x - 10, h - m - 24, "01 / APPROVE & RUN (SUPERVISED)", [approve_step, run_step]),
        (mid_x + 10, m + 74, w - m - 28, h - m - 24, "02 / DIFF & SEPARATE VERDICTS", [diff_step, show_step]),
    ]

    for x0, y0, x1, y1, title, panel_steps in panels:
        draw.rounded_rectangle([x0, y0, x1, y1], radius=8, fill=PALETTE["ink2"], outline=PALETTE["rule2"], width=2)
        draw.rectangle([x0 + 1, y0 + 1, x1 - 1, y0 + 36], fill=PALETTE["panel"])
        draw.line([(x0, y0 + 36), (x1, y0 + 36)], fill=PALETTE["rule2"], width=1)
        draw.text((x0 + 16, y0 + 9), title, font=fonts["mono_meta"], fill=PALETTE["steel"])

        cy = y0 + 46
        cx = x0 + 18
        for s_idx, step in enumerate(panel_steps):
            if cy > y1 - 36:
                break
            draw.text((cx, cy), "$ ", font=fonts["term_code"], fill=PALETTE["orange"])
            cmd_line = step.command if len(step.command) <= 50 else step.command[:47] + "..."
            draw.text((cx + 18, cy), cmd_line, font=fonts["term_code"], fill=PALETTE["teal"])
            cy += 22
            for raw in step.output.splitlines()[:13]:
                if cy + 18 > y1 - 14:
                    break
                for piece in textwrap.wrap(raw, width=56, replace_whitespace=False) or [""]:
                    if cy + 18 > y1 - 14:
                        break
                    draw.text((cx, cy), piece, font=fonts["term_code_sm"], fill=classify_line_color(raw))
                    cy += 17
            if s_idx == 0:
                cy += 6
                draw.line([(cx, cy), (x1 - 18, cy)], fill=PALETTE["rule"], width=1)
                cy += 10

    dest.parent.mkdir(parents=True, exist_ok=True)
    img.save(dest, format="PNG")


def render_title_frame(cfg: PressKitConfig, title: str, subtitle: str, badge: str, dest: Path) -> None:
    from PIL import Image, ImageDraw

    w, h = 1280, 720
    img = Image.new("RGB", (w, h), PALETTE["ink"])
    draw = ImageDraw.Draw(img)
    fonts = load_fonts()
    m = 28
    draw_drafting_sheet(img, draw, margin=m)

    draw_brand_mark(draw, 92, 165, 136)
    pbox = draw.textbbox((0, 0), badge, font=fonts["mono_badge"])
    pw = (pbox[2] - pbox[0]) + 28
    draw.rounded_rectangle([264, 178, 264 + pw, 214], radius=4, fill=PALETTE["orange"])
    draw.text((278, 186), badge, font=fonts["mono_badge"], fill=PALETTE["ink"])

    draw.text((264, 232), "CLATTERFORGE", font=fonts["mono_brand"], fill=PALETTE["steel"])
    y = draw_wrapped(draw, 92, 330, title, fonts["h1_wide"], w - 184, PALETTE["white"], line_gap=10)
    y += 14
    draw_wrapped(draw, 92, y, subtitle, fonts["body_wide"], w - 184, PALETTE["teal"], line_gap=8)

    draw.text(
        (92, h - 86),
        f"Windows · macOS · Linux · Apache-2.0 · {cfg.repo_url}",
        font=fonts["mono_meta"],
        fill=PALETTE["steel"],
    )
    img.save(dest, format="PNG")


def render_walkthrough_video(
    cfg: PressKitConfig,
    steps: list[DemoStep],
    mp4_dest: Path,
    gif_dest: Path,
) -> tuple[bool, bool]:
    if not steps:
        raise RuntimeError("Cannot render walkthrough video without captured demo steps")
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        raise RuntimeError("ffmpeg is required for video generation; install ffmpeg or pass --skip-video")

    with tempfile.TemporaryDirectory(prefix="clatterforge-video-") as tmp:
        fdir = Path(tmp)
        entries: list[tuple[Path, float]] = []

        intro = fdir / "frame_000_intro.png"
        render_title_frame(
            cfg,
            cfg.headline,
            "Supervised coding agents with digest-bound approval and independent verification.",
            f"v{cfg.version} DEMO",
            intro,
        )
        entries.append((intro, 2.0))

        for i, step in enumerate(steps, 1):
            typing = fdir / f"frame_{i:03d}_cmd.png"
            render_terminal_frame(cfg, i, len(steps), step, False, typing)
            entries.append((typing, 0.85))

            output = fdir / f"frame_{i:03d}_out.png"
            render_terminal_frame(cfg, i, len(steps), step, True, output)
            entries.append((output, step.pause_seconds))

        outro = fdir / "frame_999_outro.png"
        render_title_frame(
            cfg,
            "Control the chaos.",
            f"Install desktop binaries or standalone CLI (clatterforge / clforge / clatter) — v{cfg.version}",
            "APACHE-2.0",
            outro,
        )
        entries.append((outro, 2.6))

        concat_lines: list[str] = []
        for path, duration in entries:
            posix_path = path.as_posix().replace("'", "'\\''")
            concat_lines.append(f"file '{posix_path}'")
            concat_lines.append(f"duration {duration:.2f}")
        last_posix = entries[-1][0].as_posix().replace("'", "'\\''")
        concat_lines.append(f"file '{last_posix}'")
        concat_file = fdir / "frames.txt"
        concat_file.write_text("\n".join(concat_lines) + "\n", encoding="utf-8")

        tmp_mp4 = fdir / "cli-walkthrough.mp4"
        mp4_cmd = [
            ffmpeg,
            "-y",
            "-f",
            "concat",
            "-safe",
            "0",
            "-i",
            str(concat_file),
            "-vf",
            "fps=30,format=yuv420p",
            "-c:v",
            "libx264",
            "-crf",
            "20",
            "-preset",
            "medium",
            "-movflags",
            "+faststart",
            str(tmp_mp4),
        ]
        proc_mp4 = subprocess.run(mp4_cmd, capture_output=True, text=True)
        if proc_mp4.returncode != 0 or not tmp_mp4.is_file() or tmp_mp4.stat().st_size == 0:
            raise RuntimeError(
                f"ffmpeg MP4 encode failed ({proc_mp4.returncode}): {proc_mp4.stderr.strip()}"
            )

        palette = fdir / "palette.png"
        pal_cmd = [
            ffmpeg,
            "-y",
            "-i",
            str(tmp_mp4),
            "-vf",
            "fps=10,scale=960:-1:flags=lanczos,palettegen=stats_mode=diff",
            str(palette),
        ]
        p1 = subprocess.run(pal_cmd, capture_output=True, text=True)
        if p1.returncode != 0 or not palette.is_file():
            raise RuntimeError(
                f"ffmpeg palette generation failed ({p1.returncode}): {p1.stderr.strip()}"
            )

        tmp_gif = fdir / "cli-walkthrough.gif"
        gif_cmd = [
            ffmpeg,
            "-y",
            "-i",
            str(tmp_mp4),
            "-i",
            str(palette),
            "-lavfi",
            "fps=10,scale=960:-1:flags=lanczos[x];[x][1:v]paletteuse=dither=bayer:bayer_scale=3",
            str(tmp_gif),
        ]
        p2 = subprocess.run(gif_cmd, capture_output=True, text=True)
        if p2.returncode != 0 or not tmp_gif.is_file() or tmp_gif.stat().st_size == 0:
            raise RuntimeError(
                f"ffmpeg GIF encode failed ({p2.returncode}): {p2.stderr.strip()}"
            )

        mp4_dest.parent.mkdir(parents=True, exist_ok=True)
        gif_dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(tmp_mp4, mp4_dest)
        shutil.copy2(tmp_gif, gif_dest)
        return True, True


def clip_words(text: str, max_len: int) -> str:
    clean = " ".join(text.split())
    if len(clean) <= max_len:
        return clean
    if max_len <= 3:
        return clean[:max_len]
    cut = clean[: max_len - 3].rsplit(" ", 1)[0].rstrip(" ,;:-")
    if not cut:
        cut = clean[: max_len - 3]
    return cut + "..."


def _fit_post_with_links(prefix_text: str, links_block: str, limit: int, label: str) -> str:
    avail = limit - 1 - len(links_block)
    if avail < 12:
        raise ValueError(
            f"{label} link block ({len(links_block)} chars) leaves {avail} chars within the "
            f"{limit}-char budget; provide shorter public URLs"
        )
    candidate = f"{clip_words(prefix_text, avail)}\n{links_block}"
    if len(candidate) > limit:
        raise ValueError(
            f"{label} exceeds {limit}-char budget ({len(candidate)} chars); provide shorter public URLs"
        )
    return candidate


def build_social_posts(cfg: PressKitConfig) -> dict[str, Any]:
    url = cfg.release_url
    site = cfg.site_url
    h0 = cfg.highlights[0] if len(cfg.highlights) > 0 else "Unified local CLI (clatterforge / clforge / clatter)"
    h1 = cfg.highlights[1] if len(cfg.highlights) > 1 else "Digest-bound approvals & isolated Git worktrees"
    has_spotlight = bool(cfg.spotlight_url or cfg.spotlight_summary)
    spot_url = cfg.spotlight_url or site
    spot_label = cfg.spotlight_label or "Worked example"
    spot_summary = cfg.spotlight_summary or cfg.summary

    if has_spotlight:
        x_links = f"Site: {site}\nEval: {spot_url}\nRelease: {url}"
        x_single = (
            f"Clatterforge v{cfg.version}: {clip_words(cfg.headline, 58)}.\n"
            f"{x_links}"
        )
        if len(x_single) > 280:
            x_single = _fit_post_with_links(
                f"Clatterforge v{cfg.version}: {cfg.headline}",
                x_links,
                280,
                "X single announcement",
            )

        spot_prefix = "3/4 "
        spot_suffix = f"\n\n{spot_url}"
        spot_body_avail = 280 - len(spot_prefix) - len(spot_suffix)
        if spot_body_avail < 12:
            raise ValueError(
                f"X thread spotlight URL ({len(spot_url)} chars) leaves {spot_body_avail} chars "
                f"within the 280-char budget; provide a shorter URL"
            )
        spot_blurb = clip_words(f"{spot_label}: {spot_summary}", spot_body_avail)
        x_thread = [
            (
                f"1/4 Clatterforge v{cfg.version} (alpha) is out: {clip_words(cfg.headline, 58)}.\n\n"
                f"Separates execution, independent verification, and review across CLI & local evals.\n\n"
                f"Site: {site}"
            ),
            (
                f"2/4 Highlights in v{cfg.version}:\n"
                f"- {clip_words(h0, 108)}\n"
                f"- {clip_words(h1, 108)}"
            ),
            f"{spot_prefix}{spot_blurb}{spot_suffix}",
            (
                f"4/4 Guardrails: digest-bound scope, owned process trees & independent verification.\n\n"
                f"Site: {site}\n"
                f"Release: {url}"
            ),
        ]

        bsky_single = (
            f"Clatterforge v{cfg.version} — {clip_words(cfg.headline, 58)}.\n"
            f"Supervise coding CLIs & audit local evals.\n"
            f"{x_links}"
        )
        if len(bsky_single) > 300:
            bsky_single = _fit_post_with_links(
                f"Clatterforge v{cfg.version} — {cfg.headline}",
                x_links,
                300,
                "Bluesky single announcement",
            )

        spotlight_block_text = f"{spot_label}:\n{spot_summary}\nRead the full benchmark: {spot_url}\n\n"
        spotlight_block_md = f"**{spot_label}:** {spot_summary}\n\n"
    else:
        # Keep X single <= 280 chars and Bluesky single <= 300 chars, including both site + release links.
        x_links = f"Site: {site}\nRelease: {url}"
        x_single = (
            f"Clatterforge v{cfg.version}: {clip_words(cfg.headline, 64)}.\n"
            f"Digest-bound scope, supervised worktrees, independent verification.\n"
            f"{x_links}"
        )
        if len(x_single) > 280:
            x_single = _fit_post_with_links(
                f"Clatterforge v{cfg.version}: {cfg.headline}",
                x_links,
                280,
                "X single announcement",
            )

        x_thread = [
            (
                f"1/4 Clatterforge v{cfg.version} (alpha) is out: {clip_words(cfg.headline, 60)}.\n\n"
                f"Separates worker execution, independent verification, and human review verdicts.\n\n"
                f"Site: {site}"
            ),
            (
                f"2/4 Highlights in v{cfg.version}:\n"
                f"- {clip_words(h0, 108)}\n"
                f"- {clip_words(h1, 108)}"
            ),
            (
                "3/4 Guardrails by default:\n"
                "- Approvals bind to exact scope + revision + assignment digest\n"
                "- Owned process trees with timeouts & global stop\n"
                "- Explicit integration (unstaged patch or branch/PR)"
            ),
            (
                f"4/4 Works with coding CLIs you already run (plus local router & optional Ollama).\n\n"
                f"Site: {site}\n"
                f"Release: {url}"
            ),
        ]

        bsky_single = (
            f"Clatterforge v{cfg.version} — {clip_words(cfg.headline, 64)}.\n\n"
            f"Approve scope + digest, supervise coding CLIs in isolated worktrees, verify independently.\n\n"
            f"{x_links}"
        )
        if len(bsky_single) > 300:
            bsky_single = _fit_post_with_links(
                f"Clatterforge v{cfg.version} — {cfg.headline}",
                x_links,
                300,
                "Bluesky single announcement",
            )

        spotlight_block_text = ""
        spotlight_block_md = ""

    highlights_md = "\n".join(f"- {h}" for h in cfg.highlights)
    linkedin = (
        f"Clatterforge v{cfg.version} is released (alpha, Apache-2.0).\n\n"
        f"{cfg.summary}\n\n"
        f"Highlights in v{cfg.version}:\n{highlights_md}\n\n"
        f"{spotlight_block_text}"
        f"Core architecture principle: Git worktrees isolate edits cleanly, process-tree supervision prevents runaway jobs, "
        f"and independent verifiers decide pass or fail separately from anything the coding agent claims about its own work. "
        f"Human acceptance and source integration remain explicit operator steps.\n\n"
        f"Overview & screenshots: {site}\n"
        f"Release artifacts (Windows, macOS, Linux desktop + standalone CLI) & source:\n{url}"
    )

    hn_title = f"Show HN: Clatterforge v{cfg.version} – Local-first supervision and CLI for coding agents"
    hn_comment = (
        f"Author here. We just tagged Clatterforge v{cfg.version} (Apache-2.0, alpha).\n\n"
        f"{cfg.summary}\n\n"
        "Why it exists: coding CLIs move fast, so Clatterforge puts an explicit control loop around them "
        "(desktop app + CLI + authenticated local HTTP API + MCP):\n"
        "- Approvals are bound to scope, worker, verifier, revision, and assignment digest.\n"
        "- Runs execute in isolated Git worktrees under owned process-tree supervision and a global stop.\n"
        "- Independent verification decides pass/fail separately from agent output.\n"
        "- Integration never auto-merges: you apply as unstaged edits or deliver as a branch/PR.\n\n"
        f"{spotlight_block_text}"
        "Honest limits: this is alpha software. Git worktrees isolate source edits rather than OS sandboxing "
        "(optional Docker / Windows AppContainer verifier sandboxing covers verifiers), macOS desktop builds "
        "are Developer ID signed + notarized, and Windows/Linux binaries are not code-signed yet (desktop updates "
        "are verified via minisign on Windows, macOS, and AppImage).\n\n"
        f"Site & screenshots: {site}\n"
        f"Release & source: {url}"
    )

    spotlight_reddit_line = f"- {spot_label}: {spot_url}\n" if has_spotlight else ""
    reddit = (
        f"**Clatterforge v{cfg.version}** (Apache-2.0, alpha) — {cfg.headline}\n\n"
        f"{cfg.summary}\n\n"
        f"**Highlights:**\n{highlights_md}\n\n"
        f"{spotlight_block_md}"
        "**How it works:** Approve an assignment digest -> run coding CLI in an isolated Git worktree -> "
        "check independent verifier results + diff -> explicitly apply unstaged edits or deliver a branch.\n\n"
        f"- Project overview & screenshots: {site}\n"
        f"{spotlight_reddit_line}"
        f"- Release downloads (desktop + standalone CLI): {url}\n"
        f"- Docs & repo: {cfg.repo_url}"
    )

    spotlight_discord_line = f"{spot_label}: {spot_url}\n" if has_spotlight else ""
    discord = (
        f"**Clatterforge v{cfg.version} — {cfg.headline}**\n"
        f"{cfg.summary}\n"
        f"Highlights:\n{highlights_md}\n"
        f"Overview: {site}\n"
        f"{spotlight_discord_line}"
        f"Downloads: {url}"
    )

    if len(x_single) > 280:
        raise ValueError(f"X single announcement exceeds 280-char limit ({len(x_single)} chars)")
    for idx, entry in enumerate(x_thread, 1):
        if len(entry) > 280:
            raise ValueError(f"X thread post {idx}/4 exceeds 280-char limit ({len(entry)} chars)")
    if len(bsky_single) > 300:
        raise ValueError(f"Bluesky single announcement exceeds 300-char limit ({len(bsky_single)} chars)")

    return {
        "x_single": x_single,
        "x_thread": x_thread,
        "bsky_single": bsky_single,
        "linkedin": linkedin,
        "hn_title": hn_title,
        "hn_comment": hn_comment,
        "reddit": reddit,
        "discord": discord,
    }


def render_markdown_docs(
    cfg: PressKitConfig,
    out_dir: Path,
    social: dict[str, Any],
    assets: list[dict[str, Any]],
) -> None:
    highlights_bullets = "\n".join(f"- {h}" for h in cfg.highlights)
    spotlight_section = ""
    spotlight_link = ""
    if cfg.spotlight_url or cfg.spotlight_summary:
        s_label = cfg.spotlight_label or "Worked example"
        s_summary = cfg.spotlight_summary or ""
        s_url = cfg.spotlight_url or cfg.site_url
        spotlight_section = (
            f"\n## Featured {s_label}\n\n"
            f"{s_summary}\n\n"
            f"- **Worked example & evidence:** {s_url}\n"
        )
        spotlight_link = f"\n- **{s_label}:** {s_url}"

    fact_sheet = f"""# Clatterforge v{cfg.version} — Fact Sheet

> **Tagline:** Coding agents, on a short and well-documented leash.
> **Release headline:** {cfg.headline}
> **Release date:** {cfg.date}
> **License:** Apache-2.0 (first-party packages; external coding CLIs and model weights carry their own terms)
> **Status:** Alpha

## Release Summary

{cfg.summary}

### Key v{cfg.version} Highlights

{highlights_bullets}
{spotlight_section}
## What Clatterforge Is

Clatterforge is a local-first forge for coding agents across desktop, CLI (`clatterforge`, `clforge`, `clatter`), authenticated HTTP API, and MCP.

1. **Digest-bound approvals:** Scope, worker, verifier, and limits are approved at an exact task revision and assignment digest.
2. **Supervised process trees:** Workers run as owned process trees with timeouts, cancellation, and a global stop. Crashes leave tasks marked unknown with preserved evidence rather than silent retries.
3. **Independent verification:** A separate verifier produces pass/fail receipts; worker self-reports are never treated as proof.
4. **Explicit integration & delivery:** Accepted changes apply as unstaged edits or deliver onto a new Git branch/PR only when requested.
5. **Local router + optional local planning:** Ships with a built-in deterministic router and supports local Ollama planning alongside supported external coding CLIs.

## Release Artifacts

| Platform | Artifact | Channel Notes |
|---|---|---|
| Windows x64 (desktop) | `Clatterforge_{cfg.version}_x64-setup.exe` | Per-user installer; self-updates verified via minisign. Not yet Authenticode code-signed (SmartScreen warns on first run). |
| macOS Apple silicon (desktop) | `Clatterforge_{cfg.version}_aarch64.dmg` | Signed with Developer ID, notarized, and self-updating via verified signature. |
| macOS Intel (desktop) | `Clatterforge_{cfg.version}_x64.dmg` | Signed with Developer ID, notarized, and self-updating via verified signature. |
| Linux x86_64 (desktop) | `Clatterforge_{cfg.version}_amd64.AppImage` | Single-file self-updating build verified via signature (unsigned binary). |
| Debian / Ubuntu (desktop) | `Clatterforge_{cfg.version}_amd64.deb` | `.deb` has no self-update channel yet; install new releases manually. |
| Windows x64 (CLI) | `clatterforge-cli-{cfg.version}-x86_64-pc-windows-msvc.zip` | Ships `clatterforge.exe`, `clforge.exe`, `clatter.exe`, `clatterforge-edge.exe`, `install-cli.ps1`, and third-party notices. |
| Linux / macOS (CLI) | `clatterforge-cli-{cfg.version}-<triple>.tar.gz` | Ships `clatterforge`, `clforge`, `clatter`, `clatterforge-edge`, `install-cli.sh`, and third-party notices. |

## Important Scope & Security Boundaries

- Git worktrees isolate file edits, **not** processes; external coding CLIs still run under your account, profile, and network.
- Optional verifier sandboxing supports Docker and Windows AppContainer.
- macOS desktop builds are code-signed and notarized. Desktop update payloads are signature-verified.

## Official Links

- **Release:** {cfg.release_url}
- **Source repository:** {cfg.repo_url}
- **Project site:** {cfg.site_url}{spotlight_link}
"""
    (out_dir / "FACT_SHEET.md").write_text(fact_sheet, encoding="utf-8")

    x_thread_blocks = []
    for idx, post in enumerate(social["x_thread"], 1):
        x_thread_blocks.append(f"### Post {idx}/{len(social['x_thread'])} ({len(post)} chars)\n\n```text\n{post}\n```")

    social_md = f"""# Clatterforge v{cfg.version} — Social Media & Launch Copy

> Verify link previews with `images/release-card-1280x640.png` (2:1) or `images/release-card-square-1200x1200.png` (1:1), attach `video/cli-walkthrough.mp4` (or `.gif`) where supported, and keep alpha/signing caveats accurate.

## X / Twitter — Single Announcement ({len(social['x_single'])} / 280 chars)

```text
{social['x_single']}
```

## X / Twitter — Thread

{chr(10).join(x_thread_blocks)}

## Bluesky — Single Post ({len(social['bsky_single'])} / 300 chars)

```text
{social['bsky_single']}
```

## LinkedIn — Engineering Release Post ({len(social['linkedin'])} chars)

```text
{social['linkedin']}
```

## Hacker News — `Show HN`

**Title ({len(social['hn_title'])} chars):**

```text
{social['hn_title']}
```

**First Comment:**

```text
{social['hn_comment']}
```

## Reddit (`r/rust`, `r/commandline`, `r/LocalLLaMA`)

```markdown
{social['reddit']}
```

## Discord / GitHub Release Blurb

```markdown
{social['discord']}
```

## Image & Video Alt Text

- **`images/release-card-1280x640.png` / `release-card-square-1200x1200.png`:**
  > Clatterforge v{cfg.version} release announcement card on a dark blueprint drafting grid with the orange and white C-forge mark, headline "{cfg.headline}", release summary, and key CLI highlights.
- **`images/cli-walkthrough.png`:**
  > Dark terminal screenshot showing the Clatterforge v{cfg.version} CLI loop: digest-bound `clforge approve`, supervised `clforge run`, candidate `clforge diff`, and `clforge show` displaying separate process, verification, and review verdicts.
- **`video/cli-walkthrough.mp4`:**
  > Screen-rendered terminal walkthrough of Clatterforge v{cfg.version} (`clforge`) running against an isolated fixture repository: `doctor`, `status --here`, digest-bound `approve`, supervised `run`, `diff`, `show`, and opt-in `forge` shell completions.
- **`images/screenshots/review.png`:**
  > Clatterforge desktop review view showing a task queue on the left and the candidate diff with independent verification details and Accept/Reject controls on the right.
"""
    (out_dir / "SOCIAL_POSTS.md").write_text(social_md, encoding="utf-8")

    storyboard_md = f"""# Clatterforge v{cfg.version} — Video & Recording Storyboard (~50s)

Use the auto-generated `video/cli-walkthrough.mp4` directly, or follow this shot list when recording a narrated desktop + terminal walkthrough:

| Time | Scene | On Screen | Narration / Key Point |
|---|---|---|---|
| 0:00–0:06 | Title & Hook | `images/release-card-1280x640.png` or terminal banner (`clforge --version`) | Coding agents move fast; Clatterforge v{cfg.version} puts them on a supervised, verifiable loop from desktop or terminal. |
| 0:06–0:13 | Environment Check | `clforge doctor` and `clforge status --here` | Read-only `doctor` shows isolated per-user state, hybrid transport status, and available tools without modifying repositories. |
| 0:13–0:22 | Digest-Bound Approval | `clforge approve <id> --revision 1 --digest ...` | Approvals bind to exact scope, verifier, and revision digest—changes invalidate stale approvals. |
| 0:22–0:32 | Supervised Run | `clforge run <id> --revision 2` (or desktop task view `approval.png`) | Owned process tree works inside an isolated Git worktree with live verifier output on stderr. |
| 0:32–0:42 | Diff & Separate Verdicts | `clforge diff <id>` and `clforge show <id>` (or `review.png`) | Inspect candidate diff alongside three distinct verdicts: process exit, independent verifier result, and human review. |
| 0:42–0:50 | Integration & Outro | `clforge apply` / `deliver` + opt-in `forge` completions + v{cfg.version} CTA | Apply unstaged changes or deliver a branch/PR explicitly. Apache-2.0 alpha across Windows, macOS, and Linux. |
"""
    (out_dir / "VIDEO_STORYBOARD.md").write_text(storyboard_md, encoding="utf-8")

    rows = "\n".join(
        f"| `{a['path']}` | {a['kind']} | {a['size_bytes']:,} bytes | `{a['sha256'][:16]}...` |"
        for a in assets
        if a["path"] != "README.md"
    )
    readme_md = f"""# Clatterforge v{cfg.version} Press Kit

- **Headline:** {cfg.headline}
- **Date:** {cfg.date}
- **Release:** {cfg.release_url}
- **Privacy & Doc-Claims Gates:** Passed

## Release Checklist Before Publishing

1. Confirm `Clatterforge v{cfg.version}` tag, installers, and standalone CLI archives are published on GitHub Releases.
2. Open `images/release-card-1280x640.png`, `images/release-card-square-1200x1200.png`, and `video/cli-walkthrough.mp4` to visually spot-check framing and readability.
3. Replace any `<owner>` placeholders if generated without `--repo-url` / `--site-url`.
4. Copy tailored drafts from `SOCIAL_POSTS.md` and attach alt text included at the bottom of that file.

## Included Assets

| Path | Type | Size | SHA-256 (prefix) |
|---|---|---|---|
{rows}
"""
    (out_dir / "README.md").write_text(readme_md, encoding="utf-8")


def verify_generated_texts(out_dir: Path) -> None:
    privacy_mod = load_script_module("scripts/check-privacy.py", "check_privacy")
    claims_mod = load_script_module("scripts/check-doc-claims.py", "check_doc_claims")

    text_suffixes = {".md", ".txt", ".json"}
    problems: list[str] = []
    for path in sorted(out_dir.rglob("*")):
        if not path.is_file() or path.suffix.lower() not in text_suffixes:
            continue
        rel = path.relative_to(out_dir).as_posix()
        text = path.read_text(encoding="utf-8")
        for kind, match in privacy_mod.findings_in_text(text):
            problems.append(f"privacy ({rel}): {kind}: {match}")
        for finding in claims_mod.findings(rel, text):
            problems.append(f"retired doc claim: {finding}")
    if problems:
        raise ValueError("Press kit verification failed:\n  " + "\n  ".join(problems))


def collect_brand_and_shots(out_dir: Path) -> None:
    brand_dir = out_dir / "brand"
    brand_dir.mkdir(parents=True, exist_ok=True)
    brand_copies = [
        (REPO_ROOT / "gui" / "assets" / "clatterforge-mark.svg", brand_dir / "clatterforge-mark.svg"),
        (REPO_ROOT / "gui" / "assets" / "clatterforge-logo.svg", brand_dir / "clatterforge-logo.svg"),
        (REPO_ROOT / "gui" / "src-tauri" / "icons" / "icon.png", brand_dir / "clatterforge-icon-1024.png"),
        (REPO_ROOT / "gui" / "src-tauri" / "icons" / "128x128@2x.png", brand_dir / "clatterforge-icon-256.png"),
        (REPO_ROOT / "site" / "mark.svg", brand_dir / "clatterforge-site-mark.svg"),
        (REPO_ROOT / "site" / "social.png", brand_dir / "site-social-1280x640.png"),
    ]
    for src, dst in brand_copies:
        if src.is_file():
            shutil.copy2(src, dst)

    shots_dir = out_dir / "images" / "screenshots"
    shots_dir.mkdir(parents=True, exist_ok=True)
    for shot_name in ("review.png", "approval.png", "provenance.png"):
        src = REPO_ROOT / "site" / "shots" / shot_name
        if src.is_file():
            shutil.copy2(src, shots_dir / shot_name)


def inventory_assets(out_dir: Path) -> list[dict[str, Any]]:
    items: list[dict[str, Any]] = []
    for path in sorted(out_dir.rglob("*")):
        if not path.is_file() or path.name == "manifest.json":
            continue
        rel = path.relative_to(out_dir).as_posix()
        kind = path.suffix.lstrip(".").upper() or "FILE"
        entry: dict[str, Any] = {
            "path": rel,
            "kind": kind,
            "size_bytes": path.stat().st_size,
            "sha256": sha256_file(path),
        }
        items.append(entry)
    return items


def build_zip_bundle(out_dir: Path, version: str) -> tuple[Path, Path]:
    archive_root = f"clatterforge-press-kit-{version}"
    zip_path = out_dir.parent / f"{archive_root}.zip"
    sha_path = Path(f"{zip_path}.sha256")
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for path in sorted(out_dir.rglob("*")):
            if path.is_file():
                arcname = f"{archive_root}/{path.relative_to(out_dir).as_posix()}"
                zf.write(path, arcname)
    digest = sha256_file(zip_path)
    sha_path.write_text(f"{digest}  {zip_path.name}\n", encoding="utf-8")
    return zip_path, sha_path


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--config", type=Path, help="Optional JSON config file")
    parser.add_argument("--version", help="Release version (default: gui/src-tauri/tauri.conf.json)")
    parser.add_argument("--date", default=dt_date.today().isoformat(), help="Release date YYYY-MM-DD")
    parser.add_argument("--headline", help="Short headline for cards and posts")
    parser.add_argument("--summary", help="1-2 sentence release summary")
    parser.add_argument("--highlight", action="append", dest="highlights", help="Release highlight bullet (repeatable)")
    parser.add_argument("--repo-url", help="Public repository URL")
    parser.add_argument("--site-url", help="Public project site URL")
    parser.add_argument("--release-url", help="Release tag URL")
    parser.add_argument("--spotlight-label", help="Optional label for a featured worked example or study")
    parser.add_argument("--spotlight-url", help="Optional URL for a featured worked example or study")
    parser.add_argument("--spotlight-summary", help="Optional summary for a featured worked example or study")
    parser.add_argument("--cli-bin", type=Path, help="Path to clforge/clatterforge binary for live fixture demo")
    parser.add_argument("--out-dir", type=Path, help="Output folder (default: dist/press-kit/v<version>)")
    parser.add_argument("--skip-demo", action="store_true", help="Do not run CLI demo capture")
    parser.add_argument("--skip-media", action="store_true", help="Skip Pillow card and video generation")
    parser.add_argument("--skip-video", action="store_true", help="Skip ffmpeg MP4/GIF video encoding (fail closed otherwise when ffmpeg is absent)")
    parser.add_argument("--no-zip", action="store_true", help="Do not create release press kit zip archive")
    parser.add_argument(
        "--overwrite",
        action="store_true",
        help="Replace an existing non-empty press-kit output directory (only allowed if it already contains manifest.json)",
    )
    return parser.parse_args(argv)


def resolve_config(args: argparse.Namespace) -> PressKitConfig:
    file_data: dict[str, Any] = {}
    if args.config:
        file_data = json.loads(args.config.read_text(encoding="utf-8"))

    version = (args.version or file_data.get("version") or default_version()).lstrip("v")
    headline = args.headline or file_data.get("headline") or f"Clatterforge {version} release"
    summary = (
        args.summary
        or file_data.get("summary")
        or f"Clatterforge {version} ships supervised coding-agent workflows with digest-bound approvals and independent verification."
    )
    highlights = (
        args.highlights
        or file_data.get("highlights")
        or [
            "Digest-bound assignment approvals with revision checks",
            "Supervised process trees running coding CLIs in isolated Git worktrees",
            "Independent verification verdicts separated from worker claims",
            "Desktop installers and standalone CLI builds for Windows, macOS, and Linux",
        ]
    )
    repo_url = (args.repo_url or file_data.get("repo_url") or DEFAULT_REPO_URL).rstrip("/")
    site_url = args.site_url or file_data.get("site_url") or DEFAULT_SITE_URL
    release_url = (args.release_url or file_data.get("release_url") or f"{repo_url}/releases/tag/v{version}")
    spotlight_label = args.spotlight_label or file_data.get("spotlight_label")
    spotlight_url = args.spotlight_url or file_data.get("spotlight_url")
    spotlight_summary = args.spotlight_summary or file_data.get("spotlight_summary")
    return PressKitConfig(
        version=version,
        date=args.date,
        headline=headline,
        summary=summary,
        highlights=[str(h) for h in highlights],
        repo_url=repo_url,
        site_url=site_url,
        release_url=release_url,
        spotlight_label=spotlight_label,
        spotlight_url=spotlight_url,
        spotlight_summary=spotlight_summary,
    )


def build_press_kit(args: argparse.Namespace) -> dict[str, Any]:
    cfg = resolve_config(args)

    # Validate runtime dependencies and output directory safety before deleting or writing anything.
    want_demo = bool(args.cli_bin and not args.skip_demo)
    want_media = not args.skip_media
    want_video = want_demo and want_media and not args.skip_video

    if want_demo:
        exe = args.cli_bin.resolve()
        if not exe.is_file():
            raise FileNotFoundError(f"CLI executable not found: {exe}")
        if not shutil.which("git"):
            raise RuntimeError("git executable is required to capture CLI demo")
    if want_media:
        try:
            import PIL  # noqa: F401
        except ImportError as exc:
            raise RuntimeError("Pillow (PIL) is required unless --skip-media is passed") from exc
    if want_video and not shutil.which("ffmpeg"):
        raise RuntimeError("ffmpeg is required for video generation; install ffmpeg or pass --skip-video")

    out_dir = (args.out_dir or (REPO_ROOT / "dist" / "press-kit" / f"v{cfg.version}")).resolve()
    if out_dir.exists():
        if not out_dir.is_dir():
            raise ValueError(f"Output path exists and is not a directory: {out_dir}")
        if any(out_dir.iterdir()):
            if not args.overwrite:
                raise ValueError(
                    f"Output directory is not empty: {out_dir}. Pass --overwrite to replace an existing press-kit directory."
                )
            if not (out_dir / "manifest.json").is_file():
                raise ValueError(
                    f"Refusing to overwrite non-empty directory without press-kit manifest.json: {out_dir}"
                )

    out_dir.parent.mkdir(parents=True, exist_ok=True)
    stage_dir = Path(tempfile.mkdtemp(dir=out_dir.parent, prefix=".press-kit-stage-"))
    try:
        collect_brand_and_shots(stage_dir)

        demo_steps: list[DemoStep] = []
        if want_demo:
            demo_steps = capture_cli_demo(args.cli_bin, cfg.version)
            video_dir = stage_dir / "video"
            video_dir.mkdir(parents=True, exist_ok=True)
            transcript_parts = []
            for idx, step in enumerate(demo_steps, 1):
                transcript_parts.append(f"### Step {idx}: {step.title}\n$ {step.command}\n{step.output}\n")
            (video_dir / "cli-transcript.txt").write_text("\n".join(transcript_parts), encoding="utf-8")

        media_generated: list[str] = []
        if want_media:
            wide_card = stage_dir / "images" / "release-card-1280x640.png"
            square_card = stage_dir / "images" / "release-card-square-1200x1200.png"
            render_release_card_wide(cfg, wide_card)
            render_release_card_square(cfg, square_card)
            media_generated.extend(
                [wide_card.relative_to(stage_dir).as_posix(), square_card.relative_to(stage_dir).as_posix()]
            )
            if demo_steps:
                still_path = stage_dir / "images" / "cli-walkthrough.png"
                render_walkthrough_still(cfg, demo_steps, still_path)
                media_generated.append(still_path.relative_to(stage_dir).as_posix())
                if not args.skip_video:
                    mp4_path = stage_dir / "video" / "cli-walkthrough.mp4"
                    gif_path = stage_dir / "video" / "cli-walkthrough.gif"
                    render_walkthrough_video(cfg, demo_steps, mp4_path, gif_path)
                    media_generated.extend(
                        [mp4_path.relative_to(stage_dir).as_posix(), gif_path.relative_to(stage_dir).as_posix()]
                    )

        social = build_social_posts(cfg)
        pre_assets = inventory_assets(stage_dir)
        render_markdown_docs(cfg, stage_dir, social, pre_assets)

        # First verification pass over all generated text files before writing manifest.json.
        verify_generated_texts(stage_dir)

        assets = inventory_assets(stage_dir)
        # Re-render README so its asset table includes the generated markdown files too.
        render_markdown_docs(cfg, stage_dir, social, assets)
        assets = inventory_assets(stage_dir)

        manifest = {
            "version": cfg.version,
            "date": cfg.date,
            "headline": cfg.headline,
            "repo_url": cfg.repo_url,
            "site_url": cfg.site_url,
            "release_url": cfg.release_url,
            "demo_captured": bool(demo_steps),
            "media_generated": media_generated,
            "gates": {"privacy": "passed", "doc_claims": "passed"},
            "files": assets,
        }
        (stage_dir / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

        verify_generated_texts(stage_dir)

        # Commit staged output into place only after all generation and verification gates succeed.
        if out_dir.exists():
            shutil.rmtree(out_dir)
        shutil.move(str(stage_dir), str(out_dir))
    finally:
        if stage_dir.exists():
            shutil.rmtree(stage_dir, ignore_errors=True)

    zip_path: Path | None = None
    sha_path: Path | None = None
    if not args.no_zip:
        zip_path, sha_path = build_zip_bundle(out_dir, cfg.version)

    return {
        "out_dir": out_dir,
        "manifest": manifest,
        "zip_path": zip_path,
        "sha_path": sha_path,
    }


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    result = build_press_kit(args)
    manifest = result["manifest"]
    print(f"Press kit v{manifest['version']} generated at: {result['out_dir']}")
    print(f"Files: {len(manifest['files'])} | Gates: {manifest['gates']}")
    if result["zip_path"]:
        print(f"Archive: {result['zip_path']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
