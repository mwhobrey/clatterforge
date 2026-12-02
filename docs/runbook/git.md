# Git workflow

Inspect actual remotes, branch, HEAD and worktrees before edits. Preserve unrelated changes. Use `codex/` for agent-created branches unless the user specifies another name. Review source, tests, manifests and affected docs before a commit; inspect new untracked files directly.

Run the [contribution checks](../../CONTRIBUTING.md) appropriate to the change and `git diff --check`. Use a focused Gitmoji commit subject without trailers. A requested commit does not authorize creating a remote, pushing, publishing or deploying.

Work happens on a branch in this repository and reaches `main` through a reviewed pull request; `main` is protected. Never commit runtime state (`.conductor/`, `target/`, vaults, conversations, credentials) or anything that identifies the maintainer. `scripts/check-privacy.py` and the secret scan enforce the patterns in CI; the maintainer's private deny list runs only in the maintainer's local `commit-msg` and `pre-push` hooks. The real terms cannot live in a public repository, so CI cannot check them, and the hooks are not installed for other contributors: for a contributor's PR, reviewer inspection is the only control for those terms. See [release preparation](../RELEASE.md).
