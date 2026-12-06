# Provider terms and authentication

Clatterforge does not include any provider account. You install each coding CLI yourself and sign in to it, so that provider's terms apply to you, and so does the cost. This page records what the maintainers checked, when, and what is still uncertain. It is not legal advice, and providers change their terms. Read the sources yourself before relying on any of this.

Antigravity, Codex, Claude and Cursor were last read on **December 6, 2026**. Cursor is now part of SpaceX and is being folded into Grok Build (see below). Most provider pages carry no date, so a change can be missed until the next review.

## Summary

| Provider | Supported | Sign-in today | Status |
|---|---|---|---|
| Grok Build CLI (`grok`) | Yes, preferred over Cursor when installed and inspectable | The CLI's own stored sign-in (`grok login`) | Documents headless use for scripts and bots, with `XAI_API_KEY` for ACP/CI. Cursor's terms, which `cursor.com/legal` still points to for Cursor products, state no limit on automated use, but one acceptable-use line is ambiguous (see below). The SpaceXSI terms were not read (December 6, 2026). |
| Cursor CLI (`cursor-agent`) | Yes, used when `grok` is not installed, will not run, or lists no models | The CLI's own stored sign-in | Cursor's terms of service (September 3, 2026) and acceptable use policy (August 11, 2026) state no limit on scripted use, and its CLI page documents scripts and CI. One acceptable-use line is ambiguous (see below). Cursor now belongs to SpaceX and is being replaced by Grok Build. |
| OpenAI Codex CLI | Yes | Sign-in in a Codex home that the preset pins | OpenAI's docs describe `codex exec` for scripts, scheduled jobs and CI, and call API keys the right default for automation. ChatGPT sign-in in automation is described as an advanced option for trusted runners, not for public repositories (December 6, 2026). |
| Google Antigravity CLI (`agy`) | Yes | The CLI's own stored sign-in | Additional Terms distinguish credential/token extraction (prohibited) from running the unmodified Antigravity harness through supported interfaces including headless CLI mode, wrapping via ACP, and calling it as a tool/subagent from another harness (permitted). Monitored (December 6, 2026). |
| Claude Code | No | none | Anthropic steers products built on Claude to API-key authentication. That route is not built yet; tracked in [#67](../../../issues/67). |
| Local models (Ollama) | Yes | none, no account | Model licenses are separate and are yours to read. |

## What Clatterforge does with a provider CLI

- It starts the vendor's own CLI as a child process, hash-pinned at setup, in the CLI's non-interactive mode, inside an isolated Git worktree, for one approved assignment per launch.
- It does not call provider endpoints itself, and it does not copy, store or send provider tokens or keys. The provider status panel reads the Codex sign-in file only to show the sign-in mode and whether a credential is present; it keeps that label and that flag, not the values.
- Worker processes get a stripped environment, so ambient API keys and provider variables in your shell are not passed along. A preset may list variable names to pass through. That is a workaround, not a supported way to supply a key (see #67).
- It can run work without you at the keyboard: approved standing policies, scheduled submissions, retries and parallel attempts. That is more automated than typing into the CLI yourself, and whether your plan allows it is for you to check.

## Cursor and Codex

**Codex.** Read on December 6, 2026 (the page has moved to `learn.chatgpt.com/docs/non-interactive-mode`). It documents `codex exec` for pre-merge checks, scheduled jobs and pipelines. It calls an API key the right default for automation and describes ChatGPT-managed sign-in as an advanced option for trusted runners that is not meant for public or open-source repositories, with the saved sign-in file to be treated like a password. It states no terms-of-service limit on automated use, and it does not say whether subscription sign-in is allowed in automation beyond those conditions. The page also says `--full-auto` is no longer supported; Clatterforge does not pass it.

**Cursor and Grok Build.** Cursor announced on August 14, 2026 that SpaceX had acquired it, and on November 30, 2026 the product is reported to be folded into Grok Build (the reports are press coverage; Cursor's own post covers the acquisition). `cursor.com/docs` now redirects to `docs.grok.com`, where the Grok Build CLI (`grok`) is documented. That page says the unified CLI combines the Grok and Cursor CLIs, and that the legacy Cursor CLI can be moved to it with `cursor-agent update --channel grok`. **Clatterforge supports both binaries**: it uses `grok` when it finds one that passes inspection (it runs, supports the flags Clatterforge passes, and lists models, which a signed-out `grok` does not) and falls back to `cursor-agent` when it does not, including when a `grok` is present but broken, and `--worker cursor` still asks for `cursor-agent` explicitly. Clatterforge pins the executable it finds, so an update of either CLI makes the preset fail until it is recreated.

What we read, on December 6, 2026:

- **Cursor's terms of service** (last updated September 3, 2026) and **acceptable use policy** (August 11, 2026). Neither limits scripted or automated use of the CLI. The use restrictions cover reverse engineering, reselling, training a competing model, scraping or extracting data from the service, and probing it. One acceptable-use bullet lists "using bots to access" next to reverse engineering and distilling; we read it as unauthorized access, and Cursor's own CLI page documents scripts and GitHub Actions, but the wording is ambiguous. Section 1.5 also forbids publishing benchmark results of the service unless you include what is needed to replicate them, so published results of runs through this backend should say how to reproduce them.
- **Cursor's CLI page** describes headless use "in scripts and automation workflows".
- **Grok Build's documentation** describes `grok -p` as headless mode "for scripts, bots, or other machine-friendly tasks", with sign-in through the browser, a device code, or an API key for CI.

What we did not read: SpaceXSI's own terms of service and acceptable use policy, which govern a `grok` sign-in made with a SpaceXSI account, and the X Subscription Cursor Addendum, which applies to Teams plans being unified. Read them yourself before running Grok Build unattended.

How Clatterforge runs Grok Build, from a live check of grok 1.0.97 on Windows: a headless run cannot ask for approval, so it passes `--allow Edit` (file edits only), `--deny Bash` (no shell), `--deny MCPTool` (no MCP tool calls, even if your own Grok configuration allows them, because a deny wins over an allow) and `--no-memory --no-subagents --disable-web-search`. It does not use `--always-approve`. Grok also lists MCP servers from the repository's `.grok/config.toml` and from your own configuration, and has no flag to turn that discovery off; the deny rule blocks their tool calls, but we did not establish whether discovery alone starts a server process. A refused write still exits 0 and is reported only in the JSON `stopReason`, so Clatterforge counts a run as complete only when the process exited 0 and `stopReason` is `end_turn`. Clatterforge passes `--sandbox disabled` on every platform (Grok's sandbox is not enforced on Windows, and it is not used elsewhere), so Grok runs without an OS sandbox. The isolated worktree, file-scope check, independent verifier and human review do not sandbox the process; they decide which changes are accepted, after the agent has run.

Sources: [Cursor terms of service](https://cursor.com/terms-of-service), [Cursor acceptable use policy](https://cursor.com/acceptable-use-policy), [Cursor CLI](https://cursor.com/cli), [Cursor joins SpaceX](https://cursor.com/blog/joining-spacex), [Grok Build terminal UI](https://docs.grok.com/build/overview), [Grok Build headless and scripting](https://docs.grok.com/build/cli/headless-scripting.md), [The new Grok Build CLI](https://docs.grok.com/build/whats-new.md), [SpaceXSI legal index](https://spacexsi.com/legal). [Codex non-interactive mode](https://developers.openai.com/codex/noninteractive) (redirects).

## Google Antigravity (`agy`)

**What Google's pages say.** Read on December 6, 2026; none shows a date.

- The headless mode documentation says `agy -p` is for scripting agent tasks and integrating with CI pipelines, and shows another program driving it. Headless runs use the sign-in cached by an interactive session or environment-based API key configurations. It says nothing that restricts subscription sign-in in scripts.
- The plans page says the CLI and scheduled tasks are included in every plan. It does not say whether automated use counts differently, and it offers no bring-your-own-key option for extra limits.
- The Antigravity Additional Terms prohibit **using** Antigravity credentials or entitlements (such as OAuth tokens) outside the official Antigravity runtime, as well as extracting credentials or modifying/bypassing the Antigravity runtime. They explicitly **permit** running the unmodified Antigravity harness through its supported interfaces — wrapping it with a third-party UI (e.g., via ACP), calling it as a tool or subagent from another harness, using the Antigravity CLI in headless mode, and configuring it through supported extensions. They state that violations may result in suspension of Antigravity access with an appeal path for re-enablement, with no impact on your broader Google account.

**Our position.** Setup checks `--version`, verifies required CLI flags in `--help`, validates any pinned model, and pins the `agy` executable it finds; it cannot independently prove that the installed binary itself is unmodified, so confirm that you are pointing it at Google's official, unmodified `agy` binary. With an unmodified binary, Clatterforge launches it in the documented headless mode with your own sign-in, which the terms permit under supported interfaces. If you run it unattended, prefer an API key configuration where applicable, and expect Clatterforge's support for API-key modes to improve with #67. A suspension still affects your Antigravity access, so review the terms yourself.

**Monitoring.** We re-read the Antigravity terms, headless, install and plans pages before each release (see the [release steps](RELEASE.md)), whenever someone reports a suspension to us, and at least every three months, and record the result below. We act when the third-party clause changes, when a rule about automation or scheduled use appears, when Google comments on orchestrators, or when the documented headless sign-in modes change. Acting means updating this page first and, if Google restricts this use, marking AGY unsupported in the documentation and the app and recommending an API key instead. We will not change it silently.

Sources: [Antigravity terms](https://antigravity.google/terms), [headless mode](https://antigravity.google/docs/cli/headless), [install and authentication](https://antigravity.google/docs/cli/install), [plans](https://antigravity.google/docs/plans).

## Claude Code

Not supported, deliberately. Anthropic's documentation lets an end user sign in to the unmodified Claude Code binary with their own subscription, within its product conditions, and tells developers building products or services on Claude to use API-key authentication. Clatterforge would be a tool that drives that binary on a user's behalf, which is the case the documentation steers toward an API key, and that is why we do not support it. Anthropic's consumer terms are also reported to restrict automated access except through an API key; that wording was read through a secondary source, so treat it with less confidence. The Claude CLI has a strict API-key mode, so a permitted route exists, but building it means handling a new credential and a metered cost. That work is tracked in [#67](../../../issues/67), together with API-key modes for the other providers. Re-read on December 6, 2026 with no change to the conclusion: the page also says products may not offer Claude.ai login, route requests through subscription credentials on their users' behalf, or collect or intermediate those credentials, and that the binary must not be modified. Source: [Claude Code legal and compliance](https://code.claude.com/docs/en/legal-and-compliance).

## Recommendations

- For interactive or occasional use, your normal sign-in is the provider's intended path.
- For unattended, scheduled or high-volume runs, prefer an API key or service credential where the provider documents one for automation, and watch your spend. Google and OpenAI both name that route for CI.
- Do not share one account between people, and do not reuse another tool's tokens.
- If a provider warns you or limits your account, stop automated runs and ask the provider before continuing.

## Review log

| Date | Reviewed | Result |
|---|---|---|
| December 6, 2026 (release 0.1.4) | Antigravity terms, headless, install and plans pages, read again | Additional Terms explicitly prohibit using or extracting Antigravity credentials outside the official runtime while permitting running the unmodified Antigravity harness through supported interfaces (headless CLI, ACP wrapping, tool/subagent invocation); violations affect Antigravity access with an appeal path and no impact on the broader Google account |
| December 6, 2026 (release 0.1.4) | Codex non-interactive page and Claude Code legal page | Codex (`learn.chatgpt.com/docs/non-interactive-mode`): unchanged; automation documented, API key preferred in CI. Claude Code: unchanged; not supported until the API-key route exists |
| December 6, 2026 (release 0.1.4) | Cursor terms of service and acceptable use policy, Cursor CLI page, Grok Build headless docs | Cursor ToS (September 3, 2026) and AUP (August 11, 2026) unchanged; Grok Build headless docs (`docs.grok.com/build/cli/headless-scripting.md`) continue to document `grok -p`, `XAI_API_KEY`, and `--no-auto-update`. SpaceXSI terms still unread |
| November 30, 2026 (release 0.1.3) | Antigravity terms, headless, install and plans pages, read again | No change to the terms or headless documentation. The plans page says free and Plus access to Gemini 3.8 Flash ends on this date; AGY kept as is with the notice above; monitored |
| November 30, 2026 (release 0.1.3) | Codex non-interactive page and Claude Code legal page | Codex: automation documented, API key preferred, no terms limit stated. Claude: unchanged; not supported until the API-key route exists |
| November 30, 2026 (release 0.1.3) | Cursor terms of service and acceptable use policy, Cursor CLI page, Grok Build documentation | The Cursor documentation address had moved to the Grok Build documentation (Cursor was acquired by SpaceX). No limit on automated use found; one ambiguous acceptable-use line and a benchmark-publication clause noted. SpaceXSI's own terms not read. Grok Build added as a supported backend, preferred over Cursor |
| November 30, 2026 | Antigravity terms, headless, install and plans pages | AGY kept as is with the notice above; monitored |
| October 2026 | Cursor, Codex and Claude documentation | Cursor and Codex permitted; Claude subscription sign-in is for the end user's own use of the unmodified binary, API keys for products; not supported until the API-key route exists |
