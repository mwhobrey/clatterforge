# Provider terms and authentication

Clatterforge does not include any provider account. You install each coding CLI yourself and sign in to it, so that provider's terms apply to you, and so does the cost. This page records what the maintainers checked, when, and what is still uncertain. It is not legal advice, and providers change their terms. Read the sources yourself before relying on any of this.

Antigravity was last read in full on **November 30, 2026**. The Cursor, Codex and Claude findings come from an audit in October 2026 and have not been re-read since. Most provider pages carry no date, so a change can be missed until the next review.

## Summary

| Provider | Supported | Sign-in today | Status |
|---|---|---|---|
| Cursor CLI | Yes | The CLI's own stored sign-in | Cursor's docs describe print mode for scripts, CI and automation. No restriction found (October 2026). |
| OpenAI Codex CLI | Yes | Sign-in in a Codex home that the preset pins | OpenAI's docs describe `codex exec` for scripts, scheduled jobs and CI, and API keys for CI (October 2026). |
| Google Antigravity CLI (`agy`) | Yes | The CLI's own stored sign-in | Used as Google documents headless mode. One clause in Google's terms is unclear about third-party tools, and suspensions are reported. Monitored (November 30, 2026). |
| Claude Code | No | none | Anthropic steers products built on Claude to API-key authentication. That route is not built yet; tracked in [#67](../../../issues/67). |
| Local models (Ollama) | Yes | none, no account | Model licenses are separate and are yours to read. |

## What Clatterforge does with a provider CLI

- It starts the vendor's own CLI as a child process, hash-pinned at setup, in the CLI's non-interactive mode, inside an isolated Git worktree, for one approved assignment per launch.
- It does not call provider endpoints itself, and it does not copy, store or send provider tokens or keys. The provider status panel reads the Codex sign-in file only to show the sign-in mode and whether a credential is present; it keeps that label and that flag, not the values.
- Worker processes get a stripped environment, so ambient API keys and provider variables in your shell are not passed along. A preset may list variable names to pass through. That is a workaround, not a supported way to supply a key (see #67).
- It can run work without you at the keyboard: approved standing policies, scheduled submissions, retries and parallel attempts. That is more automated than typing into the CLI yourself, and whether your plan allows it is for you to check.

## Cursor and Codex

Both providers document their CLIs for non-interactive use. Cursor's documentation describes print mode for scripts, CI pipelines and automation; OpenAI's describes `codex exec` for pre-merge checks, scheduled jobs and pipelines, with an API key as the usual way to authenticate in CI. No restriction on automated use was found for either in October 2026. Sources: [Cursor CLI overview](https://cursor.com/docs/cli/overview), [Codex non-interactive mode](https://developers.openai.com/codex/noninteractive). Re-read both at the next review.

## Google Antigravity (`agy`)

**What Google's pages say.** Read on November 30, 2026; none shows a date.

- The headless mode documentation says `agy -p` is for scripting agent tasks and integrating with CI pipelines, and shows another program driving it. Headless runs use the sign-in cached by an interactive session. For headless and CI use the documentation names a Gemini API key and Application Default Credentials. It says nothing that restricts subscription sign-in in scripts.
- The plans page says the CLI and scheduled tasks are included in every plan. It does not say whether automated use counts differently, and it offers no bring-your-own-key option for extra limits.
- The Antigravity Additional Terms say that using third-party software, tools or services to access the service is a breach, and name a third-party tool used with Antigravity sign-in as an example. They say such use may be grounds for suspension or termination of your Antigravity or Gemini CLI accounts. They do not say which products count as Google's own, and they have no rules on automation, rate limits, wrapping or token extraction.

**What we can't tell.** Whether a local orchestrator that runs Google's own `agy` binary counts as a third-party tool under that clause. Reports in Google's developer forum describe account suspensions tied to third-party clients using Antigravity sign-in, and some of those users say they used only Google's own CLI. Those are user reports, not statements from Google.

**Our position.** Clatterforge launches Google's own binary in the headless mode Google documents, with your own sign-in, and we think that is consistent with the terms. Google has not confirmed it. The AGY backend stays as it is, with this notice. If you run it unattended, prefer the Gemini API key or Application Default Credentials that Google's headless documentation names, and expect Clatterforge's support for that to improve with #67. A suspension would affect your Google account, so weigh that yourself.

**Monitoring.** We re-read the Antigravity terms, headless, install and plans pages before each release (see the [release steps](RELEASE.md)), whenever someone reports a suspension to us, and at least every three months, and record the result below. We act when the third-party clause changes, when a rule about automation or scheduled use appears, when Google comments on orchestrators, or when the documented headless sign-in modes change. Acting means updating this page first and, if Google restricts this use, marking AGY unsupported in the documentation and the app and recommending an API key instead. We will not change it silently.

Sources: [Antigravity terms](https://antigravity.google/terms), [headless mode](https://antigravity.google/docs/cli/headless), [install and authentication](https://antigravity.google/docs/cli/install), [plans](https://antigravity.google/docs/plans).

## Claude Code

Not supported, deliberately. Anthropic's documentation lets an end user sign in to the unmodified Claude Code binary with their own subscription, within its product conditions, and tells developers building products or services on Claude to use API-key authentication. Clatterforge would be a tool that drives that binary on a user's behalf, which is the case the documentation steers toward an API key, and that is why we do not support it. Anthropic's consumer terms are also reported to restrict automated access except through an API key; that wording was read through a secondary source, so treat it with less confidence. The Claude CLI has a strict API-key mode, so a permitted route exists, but building it means handling a new credential and a metered cost. That work is tracked in [#67](../../../issues/67), together with API-key modes for the other providers. Source: [Claude Code legal and compliance](https://code.claude.com/docs/en/legal-and-compliance).

## Recommendations

- For interactive or occasional use, your normal sign-in is the provider's intended path.
- For unattended, scheduled or high-volume runs, prefer an API key or service credential where the provider documents one for automation, and watch your spend. Google and OpenAI both name that route for CI.
- Do not share one account between people, and do not reuse another tool's tokens.
- If a provider warns you or limits your account, stop automated runs and ask the provider before continuing.

## Review log

| Date | Reviewed | Result |
|---|---|---|
| November 30, 2026 | Antigravity terms, headless, install and plans pages | AGY kept as is with the notice above; monitored |
| October 2026 | Cursor, Codex and Claude documentation | Cursor and Codex permitted; Claude subscription sign-in is for the end user's own use of the unmodified binary, API keys for products; not supported until the API-key route exists |
