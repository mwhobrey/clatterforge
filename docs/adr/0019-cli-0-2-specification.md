# ADR 0019: Clatterforge 0.2.0 CLI specification, command naming, and compatibility contract

December 6, 2026. Status: Accepted design specification for Milestone `0.2.0 - CLI` (tracking issues `#91`–`#99`); implementation proceeds incrementally across those issues.

Clatterforge's existing `src/main.rs` exposes 123 flat `clap` subcommands accumulated across milestones M0–M12 (118 public subcommands and 5 hidden internal worker/sandbox trampolines). They exercise the full core lifecycle, but remain plumbing-oriented: operators must pass `--state`, `--by`, `--revision`, and `--digest` manually on every transition, default state resolves relative to the current working directory instead of the desktop app's per-user state folder, and standalone `PATH` packaging is absent. This ADR defines the 0.2.0 daily-driver CLI architecture and the compatibility contract for existing callers.

## Command naming and multi-name packaging

The canonical binary remains `clatterforge`. Two first-class short command names—`clforge` and `clatter`—are shipped alongside `clatterforge` (symlinks on macOS and Linux; lightweight shims or copies on Windows). All three command names invoke the exact same CLI with identical subcommands, flags, behavior, exit codes, and machine-readable JSON output, rendering help and generated completions using the invoked `argv[0]` stem (`clforge`, `clatter`, or `clatterforge`).

Short names that collide with established developer tools on `PATH` are intentionally avoided as default binaries:

- `forge` collides with Foundry (Rust/Ethereum), Atlassian Forge (`@forge/cli`), Laravel Forge (`laravel/forge-cli`), `git-pkgs/forge`, and Homebrew core's `forge` formula (ArrayFire).
- `cf` collides with the Cloud Foundry CLI.
- `cforge` collides with the `cforge` C/C++ build tool on crates.io.

Operators who do not use conflicting tools and personally prefer `forge` can opt in via a shell alias snippet emitted by `<cmd> completions --alias forge`, which prints shell configuration without touching global `PATH` or user dotfiles automatically. Existing `dev-conductor` compatibility aliases installed by legacy setup scripts remain untouched.

## Preserved system invariants

The 0.2.0 CLI simplifies daily ergonomics without weakening any host control:

- **Ownership separation:** Conductor owns objectives, state, approved scope, and references; Git owns source and diffs; worktrees isolate Git changes, not OS processes.
- **Revision and digest binding:** Optimistic-concurrency `--revision` checks and approval/evidence/integration digest binding remain enforced on every mutating transition. Interactive TTY prompts inspect current state and bind confirmation to the exact fetched revision and digest; non-interactive calls must supply them explicitly.
- **Separate verdicts:** Worker process exit, independent verifier outcome, and human acceptance are always stored, returned, and displayed separately. Agent prose is untrusted evidence, never proof of verification.
- **Crash recovery uncertainty:** Interrupted tasks or leases require explicit reconciliation (`reconcile`, `lease acknowledge`), leaving unconfirmed owners marked `unknown` without automatic worker or model replay.
- **Explicit integration and delivery boundaries:** Source integration (`apply`) and branch/PR delivery (`deliver`) remain explicit, separate, human-authorized operator actions. No grant, schedule, model decision, or MCP tool can invoke either automatically.

## Hierarchical command grammar (0.2.0 surface)

### Global flags

Global flags apply across all commands:

- `--state <DIR>`: explicit state directory override.
- `--url <URL>`: explicit `clatterforge serve` HTTP endpoint override (fail-closed; never falls back to local state).
- `--remote <PROFILE>`: named remote forge endpoint from `cli.toml` (fail-closed; never falls back to local state).
- `--local`: force direct local state access even when a local `clatterforge serve` instance is running.
- `--by <ACTOR>`: explicit operator identity override for approvals, reviews, cancellations, applications, deliveries, and administrative actions.
- `--json`: emit deterministic machine-readable JSON on stdout with no ANSI escape codes; progress and diagnostics go to stderr.
- `--no-color`: disable terminal color accents (also honors the `NO_COLOR` environment variable).
- `--log-level <LEVEL>` and `--log-file <PATH>`: structured JSONL logging overrides.

### Daily-driver top-level commands

- `init`: ergonomic onboarding for the repository in the current working directory (wraps `onboard` defaults cleanly).
- `new`: create a workflow or task using the auto-detected CWD repository and matching workflow profile (`--accept`, `--file`, `--auto-scope`, `--profile`, timeout overrides).
- `status` (alias `ls`): cross-engine task board, supporting `--here` (current repository) and `--all`.
- `show <task>`: cross-engine task detail showing repository, workspace, worker/model, authorized scope, remaining budget, current revision, approval/evidence digests, bounded previews, dependencies, and repository drift. Accepts unambiguous ID prefixes.
- `diff <task>`: bounded candidate diff viewer with `--full` expansion.
- `logs [task]`: dual-mode log viewer. With no `<task>` positional argument, preserves `<state>/logs/clatterforge.jsonl` tailing (`--tail`, `--level`, `--event`, `--pretty`). With `<task>`, inspects worker stdout/stderr and verifier logs (`--stream`, `--follow` for live `.part` output).
- `approve <task>`: approve the pending assignment (interactive TTY confirmation bound to fetched revision + assignment digest, or explicit `--revision` and `--digest`).
- `run <task>`: execute an approved task or workflow with live phase/log progress on TTYs.
- `review <task>`: record human acceptance or rejection (`--accept` / `--reject`, repeatable `--comment PATH:LINE[-END]:TEXT`), bound to the fetched/supplied revision and evidence digest.
- `retry <task>`: retry, resume, or repair a failed, rejected, cancelled, or interrupted task (`--reset`, `--from-step`, `--extra-steps`, `--guidance`, `--run`).
- `cancel <task>`: cancel an active or pending task through its engine's supervised stop.
- `reconcile <task>`: mark an interrupted task whose owning process is confirmed dead as `unknown`.
- `apply <task>`: source integration subcommand/workflow (`prepare`, `show`, `apply`, `rollback`; bare `apply <task>` on a TTY prepares and confirms against the exact plan revision and digest, applying an unstaged diff or integration worktree without committing or pushing).
- `deliver <commit|push|pr|show>`: preserves the strict three-step delivery separation (`commit` builds one plumbing commit on a new branch without touching working trees; `push` pushes with local Git credentials; `pr` opens a GitHub PR via `gh`; `show` inspects delivery state).
- `stop` / `resume`: global emergency stop (`stop` engages the switch and cancels active attempts across engines; `stop status` inspects; `resume` clears the switch without replaying work).
- `doctor`: read-only environment diagnostics checking Git, CWD repository state, resolved state directory, local/remote `serve` reachability, installed coding CLIs, optional local Ollama endpoint, and verifier sandbox readiness (Docker / Windows AppContainer).
- `completions <bash|zsh|fish|powershell>`: generate shell completions bound to `--command <name>` (defaulting to the invoked `argv[0]` stem) and optional `--alias <name>` shell snippets (e.g., `forge`).
- `serve`: desktop sidecar and managed-host HTTP service, preserving `--bind`, `--port`, `--ui-assets`, `--rotate-token`, and `--allow-insecure-lan` unchanged.

### Grouped management subcommands

- `task`: `depend`, `delete`, `clear`, `plan export`, `plan import`, `sandbox-request`.
- `profile`: `list`, `create`, `update`, `timeouts`, `delete`, `re-onboard`.
- `preset`: `list`, `show`, `create`, `delete`, `routing`, `sandbox`, `env`.
- `agentlet`: `list`, `show`, `import`, `bind`.
- `race`: `create`, `show`, `approve`, `run`, `pick`.
- `lease`: `list`, `acknowledge`.
- `policy`: `create`, `show`, `revoke`, `hold-my-beer`.
- `grant`: `list`, `show`, `create`, `revoke`.
- `spark` (alias `enrollment`): `list`, `show`, `create`, `set-operations`, `revoke`, `rotate-credential`, `effective-permissions`.
- `session`: `list`, `revoke`, `revoke-all`.
- `inference`: `capabilities`, `create`, `run`, `show`, `events`, `cancel`, `reconcile`, `registry-import`, `resources`, `release-resource`.
- `host`: `serve`, `ui-serve`, `edge-gateway`, `mcp-serve`, `analytics` (with `serve`, `edge-gateway`, and `mcp-serve` also retained at top level so existing desktop sidecar, reverse-proxy tunnel, and MCP client configurations continue working unchanged).
- `store` (hidden): low-level v0.1 single-engine `Store` JSON plumbing (`register`, `context`, `create`, `create-codex`, `list`, `show`, `events`, `revise`, `approve`, `run`, `reconcile`, `cancel`, `review`).

### Hidden internal trampolines

Internal process-launch and sandbox trampolines remain top-level hidden commands with unchanged names and argument contracts:

- `__fixture-worker`
- `__fixture-descendant`
- `__provider-launcher`
- `__local-agent-worker`
- `appcontainer-exec`

## State discovery, user config, operator identity, and hybrid transport

### State directory precedence

CLI state discovery aligns with the installed desktop application (see ADR 0018) so tasks, profiles, presets, and running servers are shared automatically regardless of working directory:

1. `--state <DIR>`
2. `CLATTERFORGE_STATE` environment variable (falling back to legacy `CONDUCTOR_STATE`)
3. Existing portable state: `.clatterforge` or legacy `.conductor` beside the executable (portable bundle layout), or an *already-existing* `./.clatterforge/state.sqlite` or `./.conductor/state.sqlite` in the current working directory (preserving development checkouts and fixture layouts without ever creating a stray `.clatterforge/` inside an arbitrary target repository)
4. Per-user platform state directory:
   - Windows: `%LOCALAPPDATA%\Clatterforge\state`
   - macOS: `~/Library/Application Support/Clatterforge/state`
   - Linux: `$XDG_DATA_HOME/clatterforge/state` (or `~/.local/share/clatterforge/state`)

### User CLI config (`cli.toml`) and operator identity

A user-level `cli.toml` stored in the platform configuration/state directory holds:

- Default operator identity (`actor`), used only when `--by` or `CLATTERFORGE_ACTOR` is not supplied. Precedence chain: `--by` -> `CLATTERFORGE_ACTOR` -> `cli.toml` `actor` -> `git config user.name` -> OS username. Never silently hardcode `'operator'` (`#82`).
- Named remote forge profiles (`[remotes.<name>]` with `url` and `token_file` path, avoiding plaintext credentials inside project repositories).
- Display preferences (color, default preview bytes).

### Hybrid transport precedence

The CLI uses a shared client abstraction (`Local` vs. `Http` over `src/serve.rs`) with explicit fail-closed semantics:

1. `--local`: always open local state directly via `TaskService` / core stores.
2. `--url <URL>` or `--remote <PROFILE>`: always use HTTP against the specified `clatterforge serve` endpoint. Network, TLS, authentication (`401`/`403`), or unsupported-route errors fail immediately and never fall back silently to local state.
3. Default (auto): inspect `<state>/serve-token` and probe loopback `/health` on the configured local port (default `127.0.0.1:8787`). If a matching local server is healthy, dispatch supported lifecycle calls through its HTTP API so the desktop/web UI updates immediately without SQLite contention; otherwise fall back cleanly to direct local `TaskService` access. Commands without HTTP routes (e.g., `deliver`, `race`, `agentlet`, `spark`, `grant`, `inference`, `store`, `serve`) execute locally in auto mode and fail clearly if `--url` or `--remote` was explicitly requested.

## Interactive vs. non-interactive contract, `--json`, and exit codes

- **Interactive TTY mode** (both `stdin` and `stdout` are terminals, and `--json` is not set): `approve`, `review`, `apply`, and `deliver` fetch the current task/plan state, render the exact authorized scope, worker, verifier, budgets, candidate diff/verdict (as applicable), `revision`, and `digest`, and prompt for explicit confirmation before submitting those exact fetched `revision` and `digest` values. Any concurrent modification fails with a revision/digest mismatch.
- **Non-interactive / piped / `--json` mode:** never prompts. All digest-bound or revision-checked mutations require explicit `--revision` and `--digest` (where applicable), preserving strict scriptable safety without silent confirmation or auto-acceptance.
- **Deterministic exit codes:**
  - `0` — Success (for `run`, both the worker process and independent verification succeeded and the task reached `awaiting_review`).
  - `1` — General, infrastructure, or I/O error.
  - `2` — CLI usage or argument validation error.
  - `3` — Worker process failed, timed out, or landed in `unknown` (note: legacy `store run` reports generic exit `1` on attempt failure).
  - `4` — Independent verification failed (distinct from worker failure).
  - `5` — Precondition or concurrency refusal (stale revision `409`, digest mismatch, repository drift, repository lease busy, global stop active, or unmet dependency).
  - `6` — Authentication, authorization, or standing-policy refusal (`401`/`403`).
  - `130` — Interrupted by signal (`SIGINT`), declined interactive confirmation, or cancelled run (`status == "cancelled"`).

## Complete legacy compatibility mapping (`src/main.rs` -> 0.2.0)

Every existing variant in `enum Commands` (`src/main.rs`, 123 total) is accounted for below.

### Colliding single-engine `Store` commands and `logs`

Six top-level commands (`show`, `approve`, `run`, `reconcile`, `cancel`, `review`) previously dispatched directly to the v0.1 single-engine `Store` and printed raw `print_task` JSON even without `--json`. In 0.2.0:

- Top-level `show`, `approve`, `run`, `reconcile`, `cancel`, and `review` are promoted to cross-engine `TaskService` human-first commands (printing human-readable summaries by default and `board::Detail` with `--json`, while still operating on `Store` tasks seamlessly via `TaskService`).
- The original v0.1 single-engine `Store` JSON plumbing moves under the hidden `store` subgroup (`clatterforge store <cmd>`). Issue `#93` migrates legacy `Store` JSON CLI tests (`tests/core.rs`) to `store <cmd>`.
- `logs` preserves its existing JSONL log-tail flags when invoked without `<task>`, and switches to task log inspection when `<task>` is supplied.

### Full 123-command mapping table

| Legacy command | 0.2.0 command | Compatibility disposition | Notes |
|---|---|---|---|
| `agentlet-import` | `agentlet import` | Hidden flat alias | Preserved for scripts |
| `agentlet-list` | `agentlet list` | Hidden flat alias | Preserved for scripts |
| `agentlet-show` | `agentlet show` | Hidden flat alias | Preserved for scripts |
| `agentlet-bind` | `agentlet bind` | Hidden flat alias | Preserved for scripts |
| `workflow-profile-create` | `profile create` | Hidden flat alias | Preserved for scripts |
| `workflow-profile-list` | `profile list` | Hidden flat alias | Preserved for scripts |
| `workflow-profile-update` | `profile update` | Hidden flat alias | Preserved for scripts |
| `workflow-profile-timeouts` | `profile timeouts` | Hidden flat alias | Preserved for scripts |
| `workflow-profile-delete` | `profile delete` | Hidden flat alias | Preserved for scripts |
| `workflow-create` | `new` | Hidden flat alias | Preserved for scripts |
| `re-onboard` | `profile re-onboard` | Hidden flat alias | Preserved for scripts |
| `workflow-show` | `show` | Hidden flat alias | Cross-engine `show` supersedes |
| `agent-preset-sandbox` | `preset sandbox` | Hidden flat alias | Preserved for scripts |
| `agent-preset-env` | `preset env` | Hidden flat alias | Preserved for scripts |
| `sandbox-request` | `task sandbox-request` | Hidden flat alias | Preserved for scripts |
| `race-create` | `race create` | Hidden flat alias | Preserved for scripts |
| `race-approve` | `race approve` | Hidden flat alias | Preserved for scripts |
| `race-run` | `race run` | Hidden flat alias | Preserved for scripts |
| `race-show` | `race show` | Hidden flat alias | Preserved for scripts |
| `race-pick` | `race pick` | Hidden flat alias | Preserved for scripts |
| `deliver-commit` | `deliver commit` | Hidden flat alias | Preserved for scripts |
| `deliver-push` | `deliver push` | Hidden flat alias | Preserved for scripts |
| `deliver-pr` | `deliver pr` | Hidden flat alias | Preserved for scripts |
| `deliver-show` | `deliver show` | Hidden flat alias | Preserved for scripts |
| `workflow-plan-export` | `task plan export` | Hidden flat alias | Preserved for scripts |
| `workflow-plan-import` | `task plan import` | Hidden flat alias | Preserved for scripts |
| `onboard` | `init` | Hidden flat alias | Also invoked via `init` |
| `integration-prepare` | `apply prepare` | Hidden flat alias | Preserved for scripts |
| `integration-show` | `apply show` | Hidden flat alias | Preserved for scripts |
| `integration-apply` | `apply <task>` | Hidden flat alias | Preserved for scripts |
| `integration-rollback` | `apply rollback` | Hidden flat alias | Preserved for scripts |
| `orchestrate-prepare` | `store` / hidden legacy | Hidden flat alias | Legacy `orchestration` plumbing |
| `orchestrate-list` | `status` | Hidden flat alias | Legacy `orchestration` plumbing |
| `orchestrate-show` | `show` | Hidden flat alias | Legacy `orchestration` plumbing |
| `orchestrate-events` | `orchestrate-events` | Hidden flat alias | Legacy `orchestration` plumbing |
| `orchestrate-approve` | `approve` | Hidden flat alias | Legacy `orchestration` plumbing |
| `orchestrate-run` | `run` | Hidden flat alias | Legacy `orchestration` plumbing |
| `orchestrate-cancel` | `cancel` | Hidden flat alias | Legacy `orchestration` plumbing |
| `orchestrate-reconcile` | `reconcile` | Hidden flat alias | Legacy `orchestration` plumbing |
| `orchestrate-review` | `review` | Hidden flat alias | Legacy `orchestration` plumbing |
| `agent-create` | `agent-create` | Hidden flat alias | Legacy direct `Agents` spec |
| `agent-create-codex` | `agent-create-codex` | Hidden flat alias | Legacy direct `Agents` spec |
| `agent-create-agy` | `agent-create-agy` | Hidden flat alias | Legacy direct `Agents` spec |
| `agent-create-grok` | `agent-create-grok` | Hidden flat alias | Legacy direct `Agents` spec |
| `agent-list` | `status` | Hidden flat alias | Legacy direct `Agents` list |
| `agent-show` | `show` | Hidden flat alias | Legacy direct `Agents` detail |
| `agent-approve` | `approve` | Hidden flat alias | Legacy direct `Agents` approve |
| `agent-run` | `run` | Hidden flat alias | Legacy direct `Agents` run |
| `agent-cancel` | `cancel` | Hidden flat alias | Legacy direct `Agents` cancel |
| `agent-review` | `review` | Hidden flat alias | Legacy direct `Agents` review |
| `agent-reconcile` | `reconcile` | Hidden flat alias | Legacy direct `Agents` reconcile |
| `agent-preset-create` | `preset create` | Hidden flat alias | Preserved for scripts |
| `agent-preset-list` | `preset list` | Hidden flat alias | Preserved for scripts |
| `agent-preset-show` | `preset show` | Hidden flat alias | Preserved for scripts |
| `agent-preset-delete` | `preset delete` | Hidden flat alias | Preserved for scripts |
| `agent-preset-routing` | `preset routing` | Hidden flat alias | Preserved for scripts |
| `board` | `status` | Hidden flat alias | Superseded by `status` |
| `ui-serve` | `host ui-serve` | Hidden flat alias | Preserved for scripts |
| `serve` | `serve` (and `host serve`) | Preserved top-level | Required by desktop sidecar & docs |
| `logs` | `logs [task]` | Preserved top-level | Extended with optional `<task>` |
| `sessions-list` | `session list` | Hidden flat alias | Preserved for scripts |
| `sessions-revoke` | `session revoke` | Hidden flat alias | Preserved for scripts |
| `sessions-revoke-all` | `session revoke-all` | Hidden flat alias | Preserved for scripts |
| `edge-gateway` | `edge-gateway` (and `host edge-gateway`) | Preserved top-level | Preserved for Spark tunnel configs |
| `mcp-serve` | `mcp-serve` (and `host mcp-serve`) | Preserved top-level | Preserved for MCP stdio configs |
| `board-show` | `show` | Hidden flat alias | Cross-engine `show` supersedes |
| `board-approve` | `approve` | Hidden flat alias | Cross-engine `approve` supersedes |
| `board-run` | `run` | Hidden flat alias | Cross-engine `run` supersedes |
| `board-cancel` | `cancel` | Hidden flat alias | Cross-engine `cancel` supersedes |
| `board-reconcile` | `reconcile` | Hidden flat alias | Cross-engine `reconcile` supersedes |
| `board-review` | `review` | Hidden flat alias | Cross-engine `review` supersedes |
| `board-retry` | `retry` | Hidden flat alias | Top-level `retry` supersedes |
| `board-depend` | `task depend` | Hidden flat alias | Preserved for scripts |
| `board-leases` | `lease list` | Hidden flat alias | Preserved for scripts |
| `board-leases-acknowledge` | `lease acknowledge` | Hidden flat alias | Preserved for scripts |
| `board-delete` | `task delete` | Hidden flat alias | Preserved for scripts |
| `board-clear` | `task clear` | Hidden flat alias | Preserved for scripts |
| `policy-create` | `policy create` | Hidden flat alias | Preserved for scripts |
| `policy-show` | `policy show` | Hidden flat alias | Preserved for scripts |
| `policy-revoke` | `policy revoke` | Hidden flat alias | Preserved for scripts |
| `grant-create` | `grant create` | Hidden flat alias | Preserved for scripts |
| `grant-list` | `grant list` | Hidden flat alias | Preserved for scripts |
| `grant-show` | `grant show` | Hidden flat alias | Preserved for scripts |
| `grant-revoke` | `grant revoke` | Hidden flat alias | Preserved for scripts |
| `enrollment-create` | `spark create` | Hidden flat alias | Preserved for scripts |
| `enrollment-list` | `spark list` | Hidden flat alias | Preserved for scripts |
| `enrollment-show` | `spark show` | Hidden flat alias | Preserved for scripts |
| `enrollment-revoke` | `spark revoke` | Hidden flat alias | Preserved for scripts |
| `enrollment-rotate-credential` | `spark rotate-credential` | Hidden flat alias | Preserved for scripts |
| `enrollment-effective-permissions` | `spark effective-permissions` | Hidden flat alias | Preserved for scripts |
| `hold-my-beer` | `policy hold-my-beer` | Hidden flat alias | Preserved for scripts |
| `global-stop` | `stop` | Hidden flat alias | Preserved for scripts |
| `global-stop-status` | `stop status` | Hidden flat alias | Preserved for scripts |
| `global-resume` | `resume` | Hidden flat alias | Preserved for scripts |
| `capabilities` | `inference capabilities` | Hidden flat alias | Preserved for scripts |
| `inference-create` | `inference create` | Hidden flat alias | Preserved for scripts |
| `inference-run` | `inference run` | Hidden flat alias | Preserved for scripts |
| `inference-show` | `inference show` | Hidden flat alias | Preserved for scripts |
| `inference-events` | `inference events` | Hidden flat alias | Preserved for scripts |
| `inference-cancel` | `inference cancel` | Hidden flat alias | Preserved for scripts |
| `inference-reconcile` | `inference reconcile` | Hidden flat alias | Preserved for scripts |
| `inference-registry-import` | `inference registry-import` | Hidden flat alias | Preserved for scripts |
| `inference-resources` | `inference resources` | Hidden flat alias | Preserved for scripts |
| `inference-release-resource` | `inference release-resource` | Hidden flat alias | Preserved for scripts |
| `register` | `store register` | Hidden flat alias | Legacy `Store` repo register |
| `context` | `store context` | Hidden flat alias | Legacy `Store` context preview |
| `create` | `store create` | Hidden flat alias | Legacy `Store` fixture task |
| `list` | `store list` | Hidden flat alias | Legacy `Store` list |
| `create-codex` | `store create-codex` | Hidden flat alias | Legacy `Store` Codex task |
| `show` | `show` (cross-engine) / `store show` | Promoted top-level | Raw v0.1 JSON moved to `store show` |
| `events` | `store events` | Hidden flat alias | Legacy `Store` events |
| `revise` | `store revise` | Hidden flat alias | Legacy `Store` revise |
| `approve` | `approve` (cross-engine) / `store approve` | Promoted top-level | Raw v0.1 JSON moved to `store approve` |
| `run` | `run` (cross-engine) / `store run` | Promoted top-level | Raw v0.1 JSON moved to `store run` |
| `reconcile` | `reconcile` (cross-engine) / `store reconcile` | Promoted top-level | Raw v0.1 JSON moved to `store reconcile` |
| `cancel` | `cancel` (cross-engine) / `store cancel` | Promoted top-level | Raw v0.1 JSON moved to `store cancel` |
| `review` | `review` (cross-engine) / `store review` | Promoted top-level | Raw v0.1 JSON moved to `store review` |
| `analytics` | `host analytics` | Hidden flat alias | Preserved for scripts |
| `__fixture-worker` | `__fixture-worker` | Unchanged hidden trampoline | Internal test/fixture worker |
| `__fixture-descendant` | `__fixture-descendant` | Unchanged hidden trampoline | Internal test/fixture descendant |
| `__provider-launcher` | `__provider-launcher` | Unchanged hidden trampoline | Internal provider launcher |
| `__local-agent-worker` | `__local-agent-worker` | Unchanged hidden trampoline | Internal local-model worker |
| `appcontainer-exec` | `appcontainer-exec` | Unchanged hidden trampoline | Internal Windows AppContainer exec |
