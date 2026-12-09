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
        with tempfile.TemporaryDirectory() as tmp:
            out_dir = Path(tmp) / "v0.2.0"
            args = module.parse_args(
                [
                    "--version",
                    "0.2.0",
                    "--summary",
                    r"Stored at C:\Users\alice\private\repo and emailed bob@realcompany.com.",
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
