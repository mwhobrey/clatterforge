# CLI Runbook (`clatterforge` / `clforge` / `clatter`)

Clatterforge 0.2.0 ships a unified CLI alongside the desktop application and HTTP host. See [ADR 0019](../adr/0019-cli-0-2-specification.md) for the full design contract and 123-subcommand legacy compatibility mapping.

## Binary names and opt-in `forge` alias

Three equivalent binary names are shipped:

- `clatterforge` — canonical full name (used inside desktop installers and system scripts)
- `clforge` — recommended short command
- `clatter` — intuitive short alias

The bare command `forge` is **not** installed onto default `PATH` because several developer tools already claim it. If you want `forge` in your own interactive shell, generate shell completions with an opt-in alias:

```powershell
# PowerShell
clforge completions powershell --alias forge | Out-File -Append $PROFILE
```

```sh
# Bash (~/.bashrc) or Zsh (~/.zshrc)
eval "$(clforge completions bash --alias forge)"
# or for Zsh:
# eval "$(clforge completions zsh --alias forge)"
```

```fish
# Fish (~/.config/fish/config.fish)
clforge completions fish --alias forge | source
```

Supported shells: `bash`, `zsh`, `fish`, `powershell`. Both `--command` and `--alias` require `^[A-Za-z0-9_-]+$`.

## State directory, config, and operator identity

State lives outside target Git repositories by default, so Clatterforge never pollutes a project with `.clatterforge/` unless you explicitly opt in.

State discovery precedence:

1. `--state <DIR>`
2. `CLATTERFORGE_STATE`
3. `CONDUCTOR_STATE` (legacy fallback)
4. Portable `.clatterforge` (or `.conductor`) beside the executable
5. Already-initialized `./.clatterforge/state.sqlite` (or `./.conductor/state.sqlite`) in the current directory
6. Platform per-user data directory (`%LOCALAPPDATA%\Clatterforge\state`, `~/Library/Application Support/Clatterforge/state`, or `$XDG_DATA_HOME/clatterforge/state`)

### `cli.toml`

Optional configuration lives at `<state>/cli.toml` (override path with `CLATTERFORGE_CONFIG`):

```toml
actor = "Your Name"
local_port = 8787
color = "auto" # auto | always | never

[remotes.lab]
url = "https://forge.example.invalid"
token_env = "CLATTERFORGE_LAB_TOKEN"
```

### Operator identity

Mutating decisions (`approve`, `review`, `cancel`, `reconcile`, `apply`, `deliver`, `stop`, `resume`) never default silently to a hardcoded identity. Resolution order:

1. `--by <ACTOR>`
2. `CLATTERFORGE_ACTOR`
3. `actor` in `cli.toml`
4. `git config user.name` in the current repository

## Hybrid transport

Commands choose between HTTP and local state using this precedence:

1. `--local`: force direct local `state.sqlite` access even when `serve` or `default_remote` is configured. (`--local` conflicts with `--url` and `--remote` at argument parsing; omit explicit remote flags when selecting local state.)
2. `--url <URL>`: strict HTTP mode against the given endpoint — **fails closed** on auth failure (exit `6`) or unreachable host; never silently falls back to local state, and wins if both `--url` and `--remote` are passed.
3. `--remote <PROFILE>` (passed before the subcommand so `deliver push --remote <git-remote>` stays unambiguous): strict HTTP mode targeting that named `[remotes.<name>]` profile in `cli.toml`.
4. `default_remote` in `cli.toml`: strict HTTP mode targeting that `[remotes.<name>]` profile unless overridden by `--local`, `--url`, or `--remote`.
5. Default (auto): connect to a running local forge (`clatterforge serve` or the desktop app) when `<state>/serve-token` exists and `http://127.0.0.1:<local_port>/health` reports the matching `state_id`; otherwise fall back cleanly to direct local `state.sqlite` access.

Infrastructure subcommands without HTTP routes (`host`, `inference`, `policy`, `grant`, `session`, `agentlet`, `spark`, `deliver`, `race`, `council`, `store`, etc.) refuse `--url`, `--remote`, and an active `default_remote` explicitly. To run them when `default_remote` is configured, pass `--local` (without `--url` or `--remote`). (`lease`, `stop`, `resume`, `status`, `show`, `diff`, `logs <TASK>`, `approve`, `run`, `review`, `retry`, `cancel`, `reconcile`, and `apply` work over HTTP too.)

## Daily-driver workflow

```sh
# 1. Inspect environment, state resolution, config, CLIs, and sandbox readiness (read-only)
clforge doctor

# 2. Enter the repository and initialize a workflow profile once
cd /path/to/repo
clforge init --repo .

# 3. Queue a task (profile auto-detected from current Git checkout when omitted;
#    attach human-only visual/manual checks with --human-check, repeatable)
clforge new "Add widget parser" --accept "Unit tests pass" --human-check "Verify mobile layout visually"

# 3b. (Optional) Decompose a broad objective into a validated TaskGraph DAG before approval,
#     or configure explicit context/output token limits on a preset:
clforge preset routing my-local-preset --context-limit 32768 --output-limit 4096
clforge task plan decompose <TASK> --preset my-decomposer --by <NAME>

# 4. List tasks (optionally filtered to the current Git checkout with --here)
clforge status --here

# 5. Inspect assignment, approve bound to revision + digest, run with live stderr progress
clforge approve <TASK>
clforge run <TASK>

# 6. Inspect diff, logs, and separate verdicts
clforge diff <TASK> [--full]
clforge logs <TASK> [--stream all|stdout|stderr|verifier] [--full] [--follow]
clforge show <TASK>

# 7. Record independent human review bound to evidence_digest
clforge review <TASK> --accept

# 8. Apply unstaged edits or create an explicit delivery commit/push/PR
clforge apply <TASK>
clforge deliver commit <TASK> --branch feat/widget

# 9. Emergency stop / recovery (marks a task with a confirmed-dead owner as unknown)
clforge stop --reason "halting"
clforge stop status
clforge resume --reason "clear"
clforge reconcile <TASK>

# 10. Read-only multi-model Council (Planning or Review)
clforge council create --workflow <WORKFLOW> --seat project-codex=auditor --seat project-local=falsifier --rounds 2 --by "Your name"
clforge council show <COUNCIL>
clforge council approve <COUNCIL> --digest <APPROVAL_DIGEST> --by "Your name"
clforge council run <COUNCIL> --by "Your name"
clforge council promote <COUNCIL> --by "Your name"   # imports dossier + falsification_cases into operator_plan
clforge council reconcile <COUNCIL> --by "Your name" # marks an interrupted running council as unknown once lease is cleared
```

### Guardrails

- **Digest & revision binding:** In non-interactive scripts or with `--json`:
  - `approve`, `review`, and `apply` require both `--revision` and `--digest` (exit `2` otherwise).
  - `run`, `retry`, `cancel`, and `reconcile` require `--revision` (no `--digest`).
  - `deliver commit` requires `--digest` (no `--revision`).
  Interactive TTY terminals summarize what is being authorized and ask `[y/N]` (exit `130` on decline).
- **Separate verdicts:** `show` prints `process`, `verification`, and `review` outcomes independently, along with any `TaskGraph` node statuses, `human_review_checklist` items, and per-stage `context_allocation` budgets.
- **Worker-verifiable acceptance:** Keep `--accept` checks locally executable (tests, build, source checks); use `--human-check` for visual/browser checks so workers never block on checks they cannot run. Non-verifiable phrases in `--accept` emit an immediate CLI warning.
- **Colors:** Supports semantic ANSI colors and disables them automatically under `--json`, `--no-color`, `NO_COLOR`, or non-TTY stdout.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success (verification passed when running `run`) |
| `1` | Unexpected internal / I/O / configuration failure |
| `2` | Invalid arguments or missing non-interactive `--revision`/`--digest` |
| `3` | Delegated agent process failed or timed out |
| `4` | Independent verification failed or timed out |
| `5` | Precondition / revision conflict (`409` or state/digest mismatch) |
| `6` | Authentication / token refused (`401` / `403` in HTTP mode) |
| `130` | Operator declined confirmation prompt or interrupted |

## Legacy command compatibility

Every flat v0.1 command remains runnable via hidden compatibility aliases (`board`, `board-show`, `board-approve`, `global-stop-status`, etc.) or `clatterforge store <cmd>`. See [ADR 0019](../adr/0019-cli-0-2-specification.md) for the complete 123-subcommand table.
