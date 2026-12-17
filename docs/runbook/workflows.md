# Local-model workflows

Use a workflow when the user supplies an objective and Conductor should choose the next approved CLI worker from evidence. Use a direct agent task for an already-selected single worker.

New assignments use a shared Git worktree; legacy snapshot assignments retain their approved interpretation.

## Safe project setup and desktop scope

Onboarding protects detected acceptance tests and verifier configuration by default, excludes tests from the initial editable scope, and records up to 1,024 protected files without silently truncating the set. A task cannot edit those protected inputs. The desktop shows the exact editable and protected lists before approval.

Objective matching offers file suggestions; typing an objective or acceptance criteria never changes desktop permissions. Choose suggested paths explicitly, or leave the field blank to use the project scope. Existing test edits require the onboarding **Allow edits to existing tests** option (`allow_test_edits` in HTTP, `--allow-test-edits` in CLI) and explicit editable-file selection. Tests permitted to change are not protected independent acceptance inputs; choose a separate acceptance check. Re-onboarding an older project refreshes protection and the standard reviewer contract while preserving existing task approvals.

Connected desktop sessions use a compact header, a collapsible **New job** form and **Workspace settings**. The active task shows its stage/model and total elapsed job time separately from stage execution. **Accept result** does not apply a diff; application remains a separate reviewed action.

## Configure the envelope

Create normal agent presets first. Each worker has a purpose and an exact editable file scope. All workers in one workflow profile must share the same checkout/base, protected sources and acceptance verifier. They can use different supported CLI adapters/models (currently Cursor and Codex). The profile pins the verifier executable and one local inference model artifact; implicit fallback is disabled.

```powershell
# Worker presets are created with the existing agent-preset-create command.
clatterforge workflow-profile-create --name project-workflow `
  --config examples/orchestration-gemma26b-config.json `
  --worker "project-cursor=Implement the batching component" `
  --worker "project-codex=Implement ordered deduplication" `
  --max-steps 4 --decision-timeout-ms 120000 --by "Your name"

clatterforge workflow-profile-list
clatterforge workflow-create --profile project-workflow `
  --objective "Harden the collection helpers" `
  --acceptance "The protected acceptance suite passes"
```

To run a worker on a local model instead of a vendor CLI, create its preset with `--local-executable <path to the clatterforge binary> --local-endpoint http://127.0.0.1:11434 --model <ollama model>`. The built-in local worker needs no account. It answers with whole-file replacements inside its approved scope, receives the other scopes' files and any frozen tests as read-only context, and may answer with a deferral. A deferral is only recorded, and so only routed, when the preset is bound to a specialist with `clatterforge agentlet-bind` (see [agentlets](agentlets.md)); a local worker with no binding that defers stops with `needs_work` and no obligation is recorded, so bind every local worker that should take part in cross-scope routing.

The example configuration illustrates an Ollama `gemma4:26b` digest recorded in that file on loopback 11434. Inspect the actual runtime/model before provisioning a profile. Profiles snapshot configuration, repository identity and worker presets. Each new objective captures the current committed base; an existing approved workflow cannot drift to a newer commit. Create a new profile after a repository-identity, worker, verifier executable or model change. Existing local inference admission/reservation rules apply, independently of CLI execution.

Prepare from the desktop's **New objective** disclosure or `POST /api/workflows` with `{profile, objective, acceptance}`. `GET /api/workflow-profiles` supplies authenticated profile summaries. Preparation starts no model or CLI. Inspect the workflow's assignment digest and budgets, then use ordinary task approve/run controls. A running workflow decides and dispatches subsequent steps without the caller choosing each worker.

MCP clients submit backend `workflow-v1`, `workflow_profile`, `objective`, `acceptance`, their principal and a stable workflow/idempotency key. Older connectors can put that same profile name in `agent_preset` as a compatibility alias. This names the whole approved envelope, not the individual worker. Use the existing `conductor_get_task`, evidence/artifact, approval-requirements, resume and cancel tools. Submission can auto-approve/resume under a repository-scoped `workflow-v1` grant. One admitted workflow may execute up to its explicitly approved profile limit. Do not call resume again when asynchronous resume is already queued. A replay returns the existing task and never reruns it.

## Inspect, stop and review

`workflow-show <id>` returns the durable workflow record. `board-show <id> --json`, HTTP task detail and MCP reads include optional `workflow` decisions, job references, rationales, child IDs and event history. Planner inference state lives under `<state>/workflow-inference/<workflow-id>/`; existing inference inspection commands work against that directory. Child tasks retain normal artifacts, process receipts, routing events and progress. Parent diff/verifier artifacts refer to the latest candidate, including inherited edits.

The parent's `routing` contains every child's actual handler receipts, annotated with its task ID. Parent transitions, including `workflow_reviewed`, belong to `workflow.events` and appear in the desktop's **Workflow lifecycle events** disclosure. Workflow review calls `Workflows::review`; it does not pretend that each child received an `Agents::review`. Accepted/rejected detail projects the terminal stage even for older records that retained `review` in their raw phase. Exact-key submit replays omit artifact previews; retrieve bounded evidence explicitly when needed.

Each next worker continues in the same workflow worktree with the latest uncommitted changes and bounded prior-stage evidence. It can edit its own approved paths only; inherited files outside that scope are immutable. Git trees pinned at `refs/conductor/workflows/<id>/stage-<n>` retain stage contents without commits or index changes. `workflow-show`/task detail expose checkpoint tree/reference IDs. Read those trees with ordinary `git show <tree>:<path>` or compare them with `git diff <earlier-tree> <later-tree>`; no files need to be carried in routing context. These checkpoints do not authorize an automatic reset or retry. A full acceptance verifier can fail after an incomplete intermediate stage, informing the next model decision. Passing model prose never substitutes for that verifier.

The local planner can request `inspect` with `query` equal to `status`, `diff` or `history`, a byte `offset`, and `limit` of 1..8192. Reads use fixed Git revisions, stream into a bounded artifact and return only the requested page on the next decision. `git_reads` retains artifact hashes/revision/page references; full requests and supplied pages remain in canonical inference receipts. At most four reads share the existing total decision budget. They cannot supply shell commands, change revisions, stage files or expand scope. Checkpoint/read-artifact tampering blocks review/integration.

Preparation records Git object references rather than loading whole source files, so the old 16,000-byte packing limit no longer applies to new assignments. Inference has a separate 4-MiB request transport bound plus configured model context admission. The example profile's 32,768-token `num_ctx` is not changed by this refactor; larger advertised model capacity is not a hardware benchmark. The admission estimate remains conservative serialized bytes plus per-message overhead. Source integration retains its separate text/64-KiB-per-file limit.

Use ordinary task cancellation or global stop. An interrupted owner can be reconciled to `unknown`; inspect its child tasks and inference/repository reservations separately. There is no automatic replay or guessed recovery. Each malformed decision can receive one recorded schema-correction turn within the total limit of twice (max worker steps + one finish); it launches no worker. Repeated malformed output, budget exhaustion, unknown workers, unavailable models and unsafe worker outcomes stop with retained evidence.

A valid model finish produces `awaiting_review`. Inspect the aggregate decisions, final diff and independent verifier before accepting/rejecting through normal task review. Acceptance applies to the workflow candidate; intermediate child records remain honest stage evidence. No merge, source-checkout edit, commit or push happens as a workflow completion side effect.

Rejecting a workflow result can carry line-anchored comments (`board-review --comment PATH:LINE[-END]:TEXT`, the HTTP review body's `comments`, or `conductor_reject`'s `comments`). The host checks each anchor against the candidate's checkpoint tree (the path must be a file the candidate changed, the lines must exist), records the anchored lines as an excerpt with the review, and refuses the whole review otherwise. At most 50 comments of up to 2,000 characters each. A later `board-retry` of that rejected workflow hands the comments to the planner as `review_comments` and appends them, with their excerpts, to the next dispatched stage's objective beside any operator guidance. Comments are reviewer input, not evidence; the independent verifier still decides the next candidate. Other engines refuse comments.

After acceptance, [source integration](integration.md) is a separate operator action. Prepare and inspect its destination/file plan, then explicitly apply the accepted candidate as unstaged source changes. It retains original bytes for rollback and recovery. Source integration is not part of the planner's tool authority or the workflow's submit/resume grant.

No new dependency is required. Build with `cargo build --locked`; tests use disposable Git repositories, a fixture local-model endpoint and fake CLI processes. Real model/CLI acceptance must be recorded separately.

## Test contract first

Put a `testgen` specialist (see [agentlets](agentlets.md)) in the profile, scoped to the test files only, next to the workers that implement. With the built-in router it runs first, whatever the catalog order, and the host decides whether its result is a usable contract:

1. The stage must change files, its report must say `completed`, and the independent verifier must **fail**. Tests that pass against the unimplemented baseline prove nothing (for example tests that define their own fake implementation), so a passing verifier marks the stage as vacuous and it is treated as a failed stage, not accepted.
2. Once accepted, the testgen worker's file list is added to the protected verification files of every later stage. Before a later stage is accepted, the host compares those files with the testgen checkpoint tree, and a changed or missing file stops the stage. The workflow cannot finish directly after the testgen stage.
3. Profile creation refuses a profile in which an implementing worker's editable files overlap the testgen worker's, so the two scopes stay disjoint.

The host derives these results from its own measurements (what changed, what the verifier returned), never from worker output, so a worker cannot declare its own tests frozen.

Continuing a `needs_work` workflow at its current checkpoint keeps the frozen contract. `board-retry --reset` is different: it restores the base commit, archives the earlier steps and approves the same workflow again, and the archived freeze no longer applies, so the testgen stage runs again and can write a replacement contract. Use it when the frozen contract itself is wrong.

What this does not do: any verifier failure counts, so a test file with a syntax error can be frozen, after which no implementation can pass and the workflow ends at its step limit or escalates. There is one freeze per workflow. Changing the contract means `board-retry --reset` on the same workflow (described above) or a new workflow, either way with a new approval, and nothing re-checks earlier work against the new one.

## Planning in a desktop chat app

Desktop chat apps can do the planning without spending metered CLI usage, but nothing drives them headlessly; this handoff keeps a person in the loop. `workflow-plan-export <workflow> [--out FILE]` (or `GET /api/tasks/{id}/context-pack`) prints a bounded Markdown brief, at most 32 KiB: objective, acceptance, approved files and verifier, excerpts of up to 12 scoped files at the base commit (protected verification files are not excerpted), and prior stage results and review comments. Paste it into the chat, then save the plan you get back and run `workflow-plan-import <workflow> --revision N --file plan.md --by NAME` (or `POST /api/tasks/{id}/plan` with `revision`, `text`, optional `source`).

Import works only while the workflow awaits approval. The plan, at most 16 KiB, becomes part of the assignment as `operator_plan` with its SHA-256 digest, importer, time and source label (default `desktop_chat`), so the approval that follows binds to that exact plan and importing again replaces it. Once approved it cannot change. During the run the planner receives the plan and every dispatched stage objective carries it (bounded to fit within the child stage's 4 KiB objective cap), but implementation still runs through supervised workers limited to the approved files and the independent verifier still decides. Task detail shows the plan as the operator-supplied `plan` stage with its digest. Automating a consumer chat app is out of scope: it would breach its terms and bypass host-captured evidence.

## Pre-approval objective decomposition, context sizing and human review checklists

Open-ended objectives can be broken into a validated `TaskGraph` DAG before approval:

1. **Supervised decomposition:** While a workflow is in `awaiting_approval`, run `clforge task plan decompose <WORKFLOW> --preset <PRESET> [--max-attempts 3] --by NAME` (or pass a JSON `TaskGraph` file to `clforge task plan import`). The decomposer runs read-only in a detached worktree (`HEAD` and `status --porcelain --ignored` verified empty on exit) for up to `max_attempts` turns, receiving concrete host validation errors on retry.
2. **Host validation before approval:** The host checks that the graph is acyclic (`depends_on`), stays within `profile.max_steps` and approved worker scopes (never touching protected `verification_files`), uses worker-verifiable checks on every node, and fits at least one matching approved worker's context window. The validated graph binds to `operator_plan` and changes the workflow's `assignment_digest` for explicit operator approval.
3. **Topological dispatch and narrowed scopes:** Once approved, the router executes ready nodes in topological dependency order, narrowing each child task's `allowed_files` to that node's declared file list while keeping runtime RHA deferrals as fallback.
4. **Per-model context sizing:** Before dispatch, the host estimates input/output budgets against the routed model's `context_limit` and `output_limit` (configurable via `clforge preset routing <PRESET> --context-limit N --output-limit M`, with `/api/tokenize` on Ollama when available and a conservative code heuristic fallback), excerpts large read-only files ranked by `repo_index` instead of omitting them, escalates to a larger-window approved tier when editable files would overflow, and escalates cleanly if no approved worker fits. Each step records its `context_allocation`.
5. **Worker-verifiable checks vs. human review checklists:** Keep worker `--accept` criteria limited to checks a local verifier or source/Git inspection can prove (unit tests, compiler checks, CLI output, file assertions). Do not put screenshots, mobile/phone-width visual layout checks, or "wait for approval" pauses into worker acceptance; attach visual/manual checks with `clforge new ... --human-check "..."` or `task_graph.human_review_checklist`, which appear at review time without ever being sent to workers as acceptance.

## Multi-model Council

When you want cross-examined critique across 2-4 approved presets before approving a workflow or before recording human `board-review`, create a read-only **Council** (`CF // COUNCIL`) instead of running a single chat or a code race:

- **Mode A (Planning Council):** `clforge council create --workflow <id> --seat <preset>[=<lens>] --seat <preset>[=<lens>] [--rounds 2] --by "Your name"` snapshots an `awaiting_approval` workflow's bounded context pack, base commit and assignment digest. After approval and execution, `clforge council promote <council> --by "Your name"` validates the compiled dossier's SHA-256 artifacts and imports both the dossier (`operator_plan`) and deduplicated `falsification_cases` (at most 16 entries of up to 512 bytes) into the unchanged awaiting-approval workflow so `Assignment::digest()` binds to them and any `testgen` stage receives them via `agentlet::Input` alongside `error_grammars`.
- **Mode B (Review Council):** `clforge council create --task <id> --seat ... --by "Your name"` freezes an existing agent task's or workflow checkpoint's `candidate_tree`, `changed_files` and `candidate.diff` artifact for adversarial review. `clforge council close <council> --by "Your name"` marks a finished, failed or reconciled (`unknown`) council closed.

Each council runs 1 or 2 rounds in parallel isolated detached worktrees using backend-native read-only flags where supported (Codex `--sandbox read-only`, AGY `--mode plan` without permission bypass, Grok `--deny Edit`, local Ollama via `--council-payload` with no file tools; CursorAgent has no native read-only flag) plus mandatory post-exit `HEAD` and `git status --porcelain` zero-diff checks (including untracked and ignored files); any commit, modified file, untracked file or ignored file in the worktree fails that seat immediately. Worktrees still do not sandbox writes outside the worktree. Round 1 and Round 2 outputs are stored as SHA-256-verified host files under `<state>/council/<id>/` and passed to Round 2 peers by path and digest (or inlined by the host for local Ollama seats), using the strict `COUNCIL_CONTRACT_V1` JSON schema with mandatory `unresolved_disputes` and anti-sycophancy `challenges` fields. Partial failures stop in `round1_partial` or `round2_partial` with no automatic replay; recover explicitly with `clforge council retry-seat <id> --seat <name> --by "Your name"` or `clforge council continue <id> --quorum --by "Your name"` (Round 2 requires at least 2 succeeded Round 1 seats). An interrupted running council whose lease is cleared can be reconciled to `unknown` with `clforge council reconcile <id> --by "Your name"`.

## Best-of-N races

A race runs 2-4 attempts at the same scoped stage at once and lets you pick one. `race-create --preset A --preset B [...] --objective TEXT --acceptance TEXT --by NAME` creates one ordinary agent task per admin-approved preset. The presets must share the repository, editable files, protected verification files and verifier, so the candidates are comparable; different CLIs or models are the point. `race-show <race>` gives the `approval_digest`; `race-approve <race> --digest D --by NAME` approves every attempt at once. `race-run <race> --by NAME` holds the repository lease once for the whole race and runs the attempts at the same time, each in its own worktree and each checked by the independent verifier. The repository still admits one unit of work at a time, and a global stop refuses the run.

`race-show` then lists the candidates side by side: preset, CLI and model, status, verifier outcome, changed files with added and removed lines, error, and the evidence digest of each one that reached review. `race-pick <race> --task <winner> --digest <its evidence digest> --by NAME` accepts the winner through ordinary review and rejects the other reviewable attempts; attempts that failed stay as they are. Every attempt and review lands in the routing scoreboard as usual. The accepted winner integrates (`integration-prepare`, `integration-apply`) or delivers (`deliver-commit`) like any accepted agent task. Races run outside workflows; a workflow stage still runs one worker at a time.
