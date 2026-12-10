# Release press kit

Each Clatterforge release cut generates a self-contained press kit bundle under `dist/press-kit/v<version>/` (plus `dist/press-kit/clatterforge-press-kit-<version>.zip` and `.zip.sha256`). Because `/dist/` is gitignored, press kit media, transcripts, and tailored social drafts stay local for maintainer review until you upload or publish them—matching the rule that runtime artifacts and large release media are not committed to source history.

## What the kit includes

| Artifact | Purpose |
|---|---|
| `README.md` | Release checklist, asset inventory, and SHA-256 prefixes |
| `FACT_SHEET.md` | Release headline, summary, platform artifacts table, honest security/signing boundaries, and official links |
| `SOCIAL_POSTS.md` | Ready-to-edit copy with character counts for X/Twitter (single & 4-part thread), Bluesky, LinkedIn, Hacker News (`Show HN`), Reddit, Discord, plus alt text |
| `VIDEO_STORYBOARD.md` | Scene-by-scene ~50s shot list for narrated desktop + terminal recordings |
| `brand/` | SVG marks/logos, PNG app icons, and site social graphic copied from canonical brand sources |
| `images/release-card-1280x640.png` | 2:1 drafting-sheet release card for X, LinkedIn, and Open Graph links |
| `images/release-card-square-1200x1200.png` | 1:1 release card for Mastodon, Discord, and square embeds |
| `images/cli-walkthrough.png` | 1280×720 high-contrast terminal still captured from an isolated fixture run |
| `images/screenshots/` | Desktop review, approval, and provenance screenshots from `site/shots/` |
| `video/cli-walkthrough.mp4` & `.gif` | Progressive terminal walkthrough rendered via `ffmpeg` from a real isolated fixture run |
| `video/cli-transcript.txt` | Scrubbed CLI transcript captured with `--no-color` and temporary-directory isolation |
| `manifest.json` | Machine-readable asset list, SHA-256 checksums, and gate status |

## Generating the press kit during a release cut

1. Build or point to a release/debug `clforge` (or `clatterforge`) binary if you want the live fixture CLI transcript, terminal still, MP4, and GIF generated cleanly:

```sh
cargo build --locked --bin clforge
python scripts/release/build-press-kit.py \
  --version 0.2.0 \
  --cli-bin target/debug/clforge \
  --config path/to/press-kit.json \
  --repo-url https://github.com/<owner>/clatterforge \
  --site-url https://<owner>.github.io/clatterforge/
```

Start from `scripts/release/press-kit.example.json` or pass `--headline`, `--summary`, repeatable `--highlight` flags, and optional `--spotlight-label` / `--spotlight-url` / `--spotlight-summary` flags directly (when pairing a release announcement with a worked example or benchmark). On Windows CI/local shells, Pillow renders the cards and frames (`pip install pillow`) and `ffmpeg` encodes the `.mp4` and `.gif`. When replacing an existing bundle directory, pass `--overwrite` (only allowed on directories that already contain a press-kit `manifest.json`). Video generation fails closed when `ffmpeg` is missing or an encode fails unless `--skip-video` is passed, and `--skip-media` selects markdown-only generation.

2. Visually inspect the rendered cards, terminal still, and video before posting:
   - Check `images/release-card-1280x640.png`, `images/release-card-square-1200x1200.png`, and `images/cli-walkthrough.png` for wrapping, alignment, and legibility.
   - Play `video/cli-walkthrough.mp4` and confirm no personal usernames, local workspace paths, or real provider accounts appear anywhere in the transcript or frames.
3. Attach the press kit cards/video as needed when publishing the GitHub Release, and attach alt text from `SOCIAL_POSTS.md` on social platforms.

## Verification and privacy rules

`scripts/release/build-press-kit.py` runs two built-in gates over all generated `.md`, `.txt`, and `.json` files and fails non-zero on any finding:

- **Privacy gate (`scripts/check-privacy.py`):** blocks host home paths, non-example email addresses, tailnet/tunnel hosts, and private keys. All fixture CLI output is isolated in a temporary `HOME`/`CLATTERFORGE_STATE`/`PATH` and scrubbed before rendering.
- **Doc-claims gate (`scripts/check-doc-claims.py`):** blocks retired claims (such as conflating update payload signatures with OS code signing, or implying `.deb` installs self-update). Keep social copy aligned with [release gates](../RELEASE.md): Clatterforge is alpha software, macOS desktop builds are code-signed and notarized, Windows and Linux binaries are unsigned binaries, and worktrees isolate Git changes rather than OS processes.
