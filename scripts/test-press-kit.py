"""Unit checks for scripts/release/build-press-kit.py (isolated, stdlib core)."""
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest
import zipfile

SCRIPT = Path(__file__).resolve().parent / "release" / "build-press-kit.py"
spec = importlib.util.spec_from_file_location("build_press_kit", SCRIPT)
module = importlib.util.module_from_spec(spec)
sys.modules["build_press_kit"] = module
spec.loader.exec_module(module)


class PressKitTests(unittest.TestCase):
    def test_generates_docs_brand_manifest_and_zip_with_clean_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "press-kit" / "v0.2.0"
            args = module.parse_args(
                [
                    "--version",
                    "0.2.0",
                    "--date",
                    "2026-12-09",
                    "--headline",
                    "Unified CLI for supervised coding agents",
                    "--summary",
                    "Clatterforge 0.2.0 ships clatterforge, clforge, and clatter alongside desktop releases.",
                    "--repo-url",
                    "https://github.com/example/clatterforge",
                    "--site-url",
                    "https://example.github.io/clatterforge/",
                    "--out-dir",
                    str(out_dir),
                    "--skip-demo",
                    "--skip-media",
                ]
            )
            result = module.build_press_kit(args)

            for required in (
                "README.md",
                "FACT_SHEET.md",
                "SOCIAL_POSTS.md",
                "VIDEO_STORYBOARD.md",
                "manifest.json",
                "brand/clatterforge-mark.svg",
            ):
                self.assertTrue((out_dir / required).is_file(), f"Missing {required}")

            manifest = json.loads((out_dir / "manifest.json").read_text(encoding="utf-8"))
            self.assertEqual(manifest["version"], "0.2.0")
            self.assertEqual(manifest["gates"], {"privacy": "passed", "doc_claims": "passed"})

            zip_path = result["zip_path"]
            sha_path = result["sha_path"]
            self.assertIsNotNone(zip_path)
            self.assertTrue(zip_path.is_file())
            self.assertTrue(sha_path.is_file())

            digest = sha_path.read_text(encoding="utf-8").split()[0]
            self.assertEqual(digest, module.sha256_file(zip_path))

            with zipfile.ZipFile(zip_path, "r") as zf:
                names = zf.namelist()
                self.assertIn("clatterforge-press-kit-0.2.0/FACT_SHEET.md", names)
                for member in names:
                    self.assertFalse(member.startswith("/"), member)
                    self.assertNotIn(":", member)

    def test_privacy_gate_rejects_personal_identifiers(self):
        # Assemble synthetic path/email dynamically so tracked test source never triggers check-privacy.py.
        users = "Us" + "ers"
        sample = (
            "Stored at C:\\"
            + users
            + "\\alice\\private\\repo and emailed bob@"
            + "realcompany.com."
        )
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "v0.2.0"
            args = module.parse_args(
                [
                    "--version",
                    "0.2.0",
                    "--summary",
                    sample,
                    "--out-dir",
                    str(out_dir),
                    "--skip-demo",
                    "--skip-media",
                    "--no-zip",
                ]
            )
            with self.assertRaises(ValueError) as ctx:
                module.build_press_kit(args)
            msg = str(ctx.exception)
            self.assertIn("privacy", msg)

    def test_refuses_nonempty_output_dir_without_overwrite_or_marker(self):
        with tempfile.TemporaryDirectory() as tmp:
            unrelated = Path(tmp) / "dist"
            unrelated.mkdir()
            sentinel = unrelated / "keep.txt"
            sentinel.write_text("keep", encoding="utf-8")

            with self.assertRaises(ValueError):
                module.build_press_kit(
                    module.parse_args(
                        [
                            "--version",
                            "0.2.0",
                            "--out-dir",
                            str(unrelated),
                            "--skip-demo",
                            "--skip-media",
                            "--no-zip",
                        ]
                    )
                )
            self.assertTrue(sentinel.is_file())

            with self.assertRaises(ValueError) as ctx:
                module.build_press_kit(
                    module.parse_args(
                        [
                            "--version",
                            "0.2.0",
                            "--out-dir",
                            str(unrelated),
                            "--skip-demo",
                            "--skip-media",
                            "--no-zip",
                            "--overwrite",
                        ]
                    )
                )
            self.assertIn("manifest.json", str(ctx.exception))
            self.assertTrue(sentinel.is_file())

            kit_dir = Path(tmp) / "kit"
            module.build_press_kit(
                module.parse_args(
                    [
                        "--version",
                        "0.2.0",
                        "--out-dir",
                        str(kit_dir),
                        "--skip-demo",
                        "--skip-media",
                        "--no-zip",
                    ]
                )
            )
            stale = kit_dir / "stale.txt"
            stale.write_text("stale", encoding="utf-8")
            module.build_press_kit(
                module.parse_args(
                    [
                        "--version",
                        "0.2.0",
                        "--out-dir",
                        str(kit_dir),
                        "--skip-demo",
                        "--skip-media",
                        "--no-zip",
                        "--overwrite",
                    ]
                )
            )
            self.assertFalse(stale.exists())
            self.assertTrue((kit_dir / "manifest.json").is_file())

    def test_video_generation_fails_closed_when_ffmpeg_missing(self):
        import shutil
        from unittest import mock

        with tempfile.TemporaryDirectory() as tmp:
            video_dir = Path(tmp) / "video"
            mp4 = video_dir / "cli-walkthrough.mp4"
            gif = video_dir / "cli-walkthrough.gif"
            cfg = module.PressKitConfig(
                version="0.2.0",
                date="2026-12-09",
                headline="Test",
                summary="Test summary",
                highlights=["One"],
                repo_url="https://github.com/example/clatterforge",
                site_url="https://example.github.io/clatterforge/",
                release_url="https://github.com/example/clatterforge/releases/tag/v0.2.0",
            )
            steps = [module.DemoStep(title="Version", command="clforge --version", output="clforge 0.2.0")]
            with mock.patch.object(shutil, "which", return_value=None):
                with self.assertRaises(RuntimeError) as ctx:
                    module.render_walkthrough_video(cfg, steps, mp4, gif)
            self.assertIn("ffmpeg", str(ctx.exception).lower())
            self.assertFalse(mp4.exists())
            self.assertFalse(gif.exists())

    def test_failed_generation_leaves_output_dir_retryable(self):
        users = "Us" + "ers"
        bad_summary = "Stored at C:\\" + users + "\\alice\\private\\repo."
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "v0.2.0"
            with self.assertRaises(ValueError):
                module.build_press_kit(
                    module.parse_args(
                        [
                            "--version",
                            "0.2.0",
                            "--summary",
                            bad_summary,
                            "--out-dir",
                            str(out_dir),
                            "--skip-demo",
                            "--skip-media",
                            "--no-zip",
                        ]
                    )
                )
            self.assertFalse(out_dir.exists())

            # Retrying the same target without --overwrite succeeds once input is clean.
            module.build_press_kit(
                module.parse_args(
                    [
                        "--version",
                        "0.2.0",
                        "--out-dir",
                        str(out_dir),
                        "--skip-demo",
                        "--skip-media",
                        "--no-zip",
                    ]
                )
            )
            self.assertTrue((out_dir / "manifest.json").is_file())
            manifest_before = (out_dir / "manifest.json").read_text(encoding="utf-8")

            # A failed --overwrite rebuild leaves the prior valid manifest intact.
            with self.assertRaises(ValueError):
                module.build_press_kit(
                    module.parse_args(
                        [
                            "--version",
                            "0.2.0",
                            "--summary",
                            bad_summary,
                            "--out-dir",
                            str(out_dir),
                            "--skip-demo",
                            "--skip-media",
                            "--no-zip",
                            "--overwrite",
                        ]
                    )
                )
            self.assertEqual((out_dir / "manifest.json").read_text(encoding="utf-8"), manifest_before)

    def test_retired_claims_gate_rejects_stale_wording(self):
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "v0.2.0"
            args = module.parse_args(
                [
                    "--version",
                    "0.2.0",
                    "--highlight",
                    "Ships signed self-updating installers across all OS targets",
                    "--out-dir",
                    str(out_dir),
                    "--skip-demo",
                    "--skip-media",
                    "--no-zip",
                ]
            )
            with self.assertRaises(ValueError) as ctx:
                module.build_press_kit(args)
            self.assertIn("retired doc claim", str(ctx.exception))

    def test_scrub_paths_neutralizes_host_temp_paths(self):
        repo_path = Path(tempfile.gettempdir()) / "clatterforge-demo-repo"
        state_path = Path(tempfile.gettempdir()) / "clatterforge-demo-state"
        sample = (
            f"repo: {repo_path}\n"
            f"posix: {repo_path.as_posix()}\n"
            f"state: {state_path}\n"
        )
        scrubbed = module.scrub_paths(
            sample,
            [(repo_path, "~/demo-repo"), (state_path, "~/clatterforge-state")],
        )
        self.assertNotIn("clatterforge-demo-repo", scrubbed)
        self.assertNotIn("clatterforge-demo-state", scrubbed)
        self.assertIn("~/demo-repo", scrubbed)
        self.assertIn("~/clatterforge-state", scrubbed)

    def test_social_posts_stay_within_platform_character_limits(self):
        cfg = module.PressKitConfig(
            version="0.2.0",
            date="2026-12-09",
            headline="Unified CLI for supervised coding agents",
            summary="Supervised coding CLIs from terminal or desktop.",
            highlights=[
                "Three binary names: clatterforge, clforge, clatter",
                "Digest-bound approvals and independent verification",
                "Hybrid local/HTTP transport",
                "Standalone CLI zip and tar.gz archives",
            ],
            repo_url="https://github.com/example/clatterforge",
            site_url="https://example.github.io/clatterforge/",
            release_url="https://github.com/example/clatterforge/releases/tag/v0.2.0",
        )
        social = module.build_social_posts(cfg)
        self.assertLessEqual(len(social["x_single"]), 280)
        self.assertIn(cfg.site_url, social["x_single"])
        self.assertIn(cfg.release_url, social["x_single"])
        for post in social["x_thread"]:
            self.assertLessEqual(len(post), 280)
        self.assertIn(cfg.site_url, social["x_thread"][0])
        self.assertIn(cfg.site_url, social["x_thread"][-1])
        self.assertIn(cfg.release_url, social["x_thread"][-1])
        self.assertLessEqual(len(social["bsky_single"]), 300)
        self.assertIn(cfg.site_url, social["bsky_single"])
        self.assertIn(cfg.release_url, social["bsky_single"])
        for key in ("linkedin", "hn_comment", "reddit", "discord"):
            self.assertIn(cfg.site_url, social[key])
            self.assertIn(cfg.release_url, social[key])

    def test_spotlight_social_posts_include_all_links_within_limits(self):
        cfg = module.PressKitConfig(
            version="0.2.1",
            date="2026-12-10",
            headline="Unified CLI + 7,700-run MedGemma 2 local eval",
            summary="Unified CLI paired with Worked Example 03 local benchmark.",
            highlights=[
                "Unified CLI (clatterforge, clforge, clatter) plus standalone archives",
                "Digest-bound approvals, hybrid transport, and opt-in forge alias",
                "Worked Example 03: 7,700 local Ollama inferences across medical Q&A benchmarks",
                "18.0 pp MedCalc token-budget gap (research verification only)",
            ],
            repo_url="https://github.com/example/clatterforge",
            site_url="https://example.github.io/clatterforge/",
            release_url="https://github.com/example/clatterforge/releases/tag/v0.2.1",
            spotlight_label="Worked Example 03: MedGemma 2 local eval",
            spotlight_url="https://example.github.io/clatterforge/medgemma2-eval.html",
            spotlight_summary=(
                "Ten quantized Ollama models across 7,700 text-only runs; turning thinking OFF lifted "
                "medgemma2:26b MedCalc accuracy +18.0 pp. Research verification only."
            ),
        )
        social = module.build_social_posts(cfg)
        self.assertLessEqual(len(social["x_single"]), 280)
        self.assertIn(cfg.site_url, social["x_single"])
        self.assertIn(cfg.spotlight_url, social["x_single"])
        self.assertIn(cfg.release_url, social["x_single"])

        for post in social["x_thread"]:
            self.assertLessEqual(len(post), 280)
        joined = "\n".join(social["x_thread"])
        self.assertIn(cfg.site_url, joined)
        self.assertIn(cfg.spotlight_url, joined)
        self.assertIn(cfg.release_url, joined)

        self.assertLessEqual(len(social["bsky_single"]), 300)
        self.assertIn(cfg.site_url, social["bsky_single"])
        self.assertIn(cfg.spotlight_url, social["bsky_single"])
        self.assertIn(cfg.release_url, social["bsky_single"])

        for key in ("linkedin", "hn_comment", "reddit", "discord"):
            self.assertIn(cfg.site_url, social[key])
            self.assertIn(cfg.spotlight_url, social[key])
            self.assertIn(cfg.release_url, social[key])

    def test_overlong_urls_fail_closed_on_character_budget(self):
        long_spot_180 = "https://example.github.io/" + ("a" * 150) + ".html"
        cfg_180 = module.PressKitConfig(
            version="0.2.1",
            date="2026-12-10",
            headline="Test",
            summary="Test summary",
            highlights=["One", "Two"],
            repo_url="https://github.com/example/clatterforge",
            site_url="https://example.github.io/clatterforge/",
            release_url="https://github.com/example/clatterforge/releases/tag/v0.2.1",
            spotlight_label="Demo",
            spotlight_url=long_spot_180,
            spotlight_summary="Short benchmark summary.",
        )
        with self.assertRaises(ValueError) as ctx1:
            module.build_social_posts(cfg_180)
        self.assertIn("budget", str(ctx1.exception).lower())

        long_spot_250 = "https://example.invalid/" + ("b" * 221) + ".html"
        cfg_250 = module.PressKitConfig(
            version="0.2.1",
            date="2026-12-10",
            headline="Test",
            summary="Test summary",
            highlights=["One", "Two"],
            repo_url="https://ex.co/r",
            site_url="https://ex.co/s",
            release_url="https://ex.co/rel",
            spotlight_label="Demo",
            spotlight_url=long_spot_250,
            spotlight_summary="Thirty-four character summary text.",
        )
        with self.assertRaises(ValueError) as ctx2:
            module.build_social_posts(cfg_250)
        self.assertIn("budget", str(ctx2.exception).lower())

    def test_renders_social_cards_when_pillow_available(self):
        try:
            from PIL import Image
        except ImportError:
            self.skipTest("Pillow is not installed")

        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "v0.2.0"
            args = module.parse_args(
                [
                    "--version",
                    "0.2.0",
                    "--date",
                    "2026-12-09",
                    "--out-dir",
                    str(out_dir),
                    "--skip-demo",
                    "--skip-video",
                    "--no-zip",
                ]
            )
            module.build_press_kit(args)
            wide = out_dir / "images" / "release-card-1280x640.png"
            square = out_dir / "images" / "release-card-square-1200x1200.png"
            self.assertTrue(wide.is_file())
            self.assertTrue(square.is_file())
            with Image.open(wide) as im:
                self.assertEqual(im.size, (1280, 640))
            with Image.open(square) as im:
                self.assertEqual(im.size, (1200, 1200))


if __name__ == "__main__":
    unittest.main()
