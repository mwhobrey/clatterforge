"""Publish development commits to the independent public repository, one commit each.

The public repository never shares history with the development checkout. Each development
commit not yet published is exported with `prepare-public-release.py` from a temporary
worktree at that exact commit, committed to a clone of the public repository under a neutral
identity, and verified before anything is pushed:

* after each commit, the public tree equals the export byte for byte and no private deny
  term appears anywhere in the public history (patches and metadata);
* before pushing, `check-privacy.py --history` passes on the final tree and gitleaks passes
  when it is installed.

Commits that change nothing public are recorded and skipped. The development-to-public
mapping lives in a private JSON file (default `<state>/oss-sync/published.json`), so the
next run starts after the last published commit.

By default the changes go through a pull request so CodeRabbit and CI review them before they
reach `main`: a run opens one PR (branch `sync/bundle-<dev sha>`) carrying every pending change,
still one public commit per change. While that PR is open, a later run adds the newer changes
to the same branch as new commits (a fast-forward push, never a force push) and updates the
PR title and body, so a fix for a review finding is an ordinary follow-up commit on the same
PR. Once the PR is merged, the next run records it and opens a new one for whatever is
pending. After a rebase merge each change maps to its own commit, after a squash merge all of
them map to the squash commit. A PR closed without merging stops the sync until the operator
decides. `--direct` pushes every pending change straight to `main` instead.

Usage:
  python scripts/sync-public-repo.py --clone <public clone> --privacy-policy <deny list>
      [--message <dev-sha>=<file>] [--no-push] [--direct]
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
IDENTITY = {f'GIT_{role}_{field}': value
            for role in ('AUTHOR', 'COMMITTER')
            for field, value in (('NAME', 'Clatterforge contributors'),
                                 ('EMAIL', 'contributors@example.invalid'))}


def state_dir():
    """Same rule as the binary: `.clatterforge`, unless only a pre-rename `.conductor` exists."""
    current, legacy = ROOT / '.clatterforge', ROOT / '.conductor'
    return legacy if not current.exists() and legacy.is_dir() else current


def git(cwd, *args, env=None, text=True):
    result = subprocess.run(['git', '-C', str(cwd), *args], capture_output=True, text=text,
                            env=env, check=False)
    if result.returncode != 0:
        raise RuntimeError(f'git {" ".join(args)} failed: {result.stderr.strip()}')
    return result.stdout


def tree_files(root):
    files = {}
    for path in root.rglob('*'):
        if '.git' in path.relative_to(root).parts or not path.is_file():
            continue
        files[path.relative_to(root).as_posix()] = path.read_bytes()
    return files


def replace_tree(clone, export):
    for entry in clone.iterdir():
        if entry.name == '.git':
            continue
        shutil.rmtree(entry) if entry.is_dir() else entry.unlink()
    shutil.copytree(export, clone, dirs_exist_ok=True)


def deny_terms(policy_path):
    policy = json.loads(policy_path.read_text(encoding='utf-8-sig'))
    terms = [t.casefold() for t in policy.get('literal_terms', []) if t]
    if policy.get('private_email'):
        terms.append(policy['private_email'].casefold())
    return terms


def public_identities(policy_path):
    """Exact author/committer names or addresses the owner made public on purpose (GitHub's
    web merges write the merging account into commits). Only a complete identity field equal
    to one of them is exempt from the deny-term scan; messages and patches never are."""
    policy = json.loads(policy_path.read_text(encoding='utf-8-sig'))
    return [value.casefold() for value in policy.get('public_identities', []) if value]


def verify_commit(clone, export, policy_path):
    """Per published commit: exact tree, and no deny term anywhere in the history so far."""
    if tree_files(clone) != tree_files(export):
        raise RuntimeError('public tree differs from the export')
    history = git(clone, 'log', '--all', '-p', '--format=%B',
                  text=False).decode('utf-8', 'replace').casefold()
    exempt = set(public_identities(policy_path))
    fields = git(clone, 'log', '--all', '--format=%an%n%ae%n%cn%n%ce',
                 text=False).decode('utf-8', 'replace').casefold().splitlines()
    history += '\n'.join(field for field in fields if field.strip() not in exempt)
    hits = sum(1 for term in deny_terms(policy_path) if term in history)
    if hits:
        raise RuntimeError(f'{hits} private deny term(s) found in public history; nothing pushed')


def verify_final(clone, policy_path):
    """Before pushing: the pattern gate on the final tree and history metadata, and gitleaks."""
    env = {**os.environ, 'PRIVACY_PUBLIC_COMMIT_EMAILS': ','.join(public_identities(policy_path))}
    subprocess.run([sys.executable, '-I', str(ROOT / 'scripts/check-privacy.py'), '--history',
                    '--root', str(clone)], check=True, env=env)
    gitleaks = shutil.which('gitleaks')
    if gitleaks:
        subprocess.run([gitleaks, 'detect', '--source', str(clone), '--no-banner', '--redact'],
                       check=True, capture_output=True)
    else:
        print('gitleaks not installed; CI will still run it', file=sys.stderr)


def gh(cwd, *args):
    result = subprocess.run([shutil.which('gh') or 'gh', *args], cwd=cwd, capture_output=True, text=True, check=False)
    if result.returncode != 0:
        raise RuntimeError(f'gh {" ".join(args[:2])} failed: {result.stderr.strip()}')
    return result.stdout


def resolve_pending_pr(clone, state):
    """Returns the PR view while the waiting PR is still open (new changes are added to it),
    or None when no PR is waiting or the waiting one merged and was recorded."""
    pending = state.get('pending_pr')
    if not pending:
        return None
    view = json.loads(gh(clone, 'pr', 'view', str(pending['number']),
                         '--json', 'state,mergeCommit,url,title'))
    if view['state'] == 'OPEN':
        return view
    if view['state'] != 'MERGED' or not view.get('mergeCommit'):
        raise RuntimeError(f"{view['url']} was closed without merging; reopen it, or remove "
                           f"pending_pr from the state file to publish that change again")
    merged = view['mergeCommit']['oid']
    git(clone, 'fetch', '-q', 'origin')
    if view.get('title'):
        # A squash commit is titled after the PR as it stood when merged, not as last recorded.
        pending['title'] = view['title']
    if 'entries' in pending:
        state['published'].extend(bundle_mapping(clone, pending, merged))
    else:
        state['published'].append({'dev': pending['dev'], 'public': merged})
    del state['pending_pr']
    git(clone, 'checkout', '-q', 'main')
    git(clone, 'reset', '-q', '--hard', 'origin/main')
    label = pending.get('dev', pending.get('entries', [{}])[-1].get('dev', ''))
    print(f"recorded {label[:7]} -> {merged[:7]} from {view['url']}")
    return None


def reconcile_push_intent(clone, pending):
    """Settles a push an earlier run began and may not have finished recording. The intent is
    written before the push, so a crash in between leaves it behind. If its head is on the
    remote branch the push landed and its entries count as published; if not, nothing landed
    and those changes are exported again. Returns True when the state changed."""
    intent = pending.pop('intent', None)
    if not intent:
        return False
    try:
        git(clone, 'merge-base', '--is-ancestor', intent['head'], f"origin/{pending['branch']}")
    except RuntimeError:
        print('discarded the record of a push that never reached the branch')
        return True
    pending['entries'].extend(intent['entries'])
    print(f"recorded {len(intent['entries'])} change(s) from an interrupted push")
    return True


def check_out_open_pr(clone, pending):
    """Puts the clone on the open PR's branch as the remote has it, ready for more commits.
    Refuses when main has moved past the branch point: the new commits are full-tree exports,
    so they would silently undo whatever else reached main."""
    branch = pending['branch']
    git(clone, 'checkout', '-q', '-B', branch, f'origin/{branch}')
    try:
        git(clone, 'merge-base', '--is-ancestor', 'origin/main', 'HEAD')
    except RuntimeError:
        raise RuntimeError(f'main has commits that {branch} does not; close the PR, remove '
                           'pending_pr from the state file, reset the public clone '
                           "(`git checkout main` then `git reset --hard origin/main`) and run again "
                           'to bundle afresh')


def pr_text(entries):
    """Title and body of the bundle PR, derived from the recorded entries alone, so a failed
    edit can be redone later without exporting anything."""
    subjects = [entry['subject'] for entry in entries if entry['changed']]
    return (f'Sync {len(subjects)} changes',
            '\n'.join(f'- {s}' for s in subjects) + '\n\n'
            + 'Merge with rebase to keep one commit per change.')


def bundle_mapping(clone, pending, merged):
    """Maps a merged bundle PR back to development commits: one public commit per changed
    development commit after a rebase merge, or the single squash commit for all of them."""
    changed = [entry for entry in pending['entries'] if entry['changed']]
    # The PR's own commits end at the merge commit; anything else that reached main in the
    # meantime sits below them, so take exactly as many commits as changes and check their
    # subjects rather than counting from the base recorded when the PR opened.
    landed = git(clone, 'rev-list', '--reverse', '-n', str(len(changed)), merged).split()
    subjects = [git(clone, 'log', '-1', '--format=%s', sha).strip() for sha in landed]
    if subjects == [entry['subject'] for entry in changed]:
        public = {entry['dev']: sha for entry, sha in zip(changed, landed)}
    elif git(clone, 'log', '-1', '--format=%s', merged).strip().startswith(pending['title']):
        # A squash merge: one commit whose subject is the PR title.
        public = dict.fromkeys((entry['dev'] for entry in changed), merged)
    else:
        raise RuntimeError(f'cannot match the merged bundle ({merged[:7]}) to its {len(changed)} '
                           'changes; record the mapping by hand')
    return [{'dev': entry['dev'], 'public': public.get(entry['dev'])} for entry in pending['entries']]


def open_pull_request(clone, sha, message, branch=None):
    """Pushes the change on its own branch and opens a PR against main."""
    branch = branch or f'sync/{sha[:12]}'
    git(clone, 'push', '-q', 'origin', f'HEAD:refs/heads/{branch}')
    title, _, body = message.partition('\n')
    url = gh(clone, 'pr', 'create', '--base', 'main', '--head', branch,
             '--title', title.strip(), '--body', body.strip() or title.strip()).strip()
    number = int(url.rstrip('/').rsplit('/', 1)[-1])
    return branch, number, url


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--clone', type=Path, required=True, help='clone of the public repo')
    parser.add_argument('--privacy-policy', type=Path, required=True,
                        help='private deny-term policy; never copied anywhere')
    parser.add_argument('--state', type=Path, default=state_dir() / 'oss-sync/published.json')
    parser.add_argument('--message', action='append', default=[], metavar='SHA=FILE',
                        help='public commit message for one development commit, for messages '
                             'that describe private-only files')
    parser.add_argument('--no-push', action='store_true')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--direct', action='store_true',
                      help='push every pending change straight to main instead of opening a PR')
    mode.add_argument('--bundle', action='store_true',
                      help='accepted for old command lines; bundling is the default')
    parser.add_argument('--skip', action='append', default=[], metavar='SHA',
                        help='record a development commit as unpublished without exporting it; only '
                             'for a change reverted later in the pending range, since each later '
                             'commit is exported as a full tree')
    args = parser.parse_args()
    clone = args.clone.resolve()
    args.privacy_policy = args.privacy_policy.resolve()

    state = json.loads(args.state.read_text(encoding='utf-8')) if args.state.exists() else None
    if not state or not state.get('published'):
        raise RuntimeError(f'{args.state} must record at least one published commit to start from')
    last_dev = state['published'][-1]['dev']
    overrides = {}
    for item in args.message:
        sha, _, path = item.partition('=')
        overrides[git(ROOT, 'rev-parse', sha).strip()] = Path(path).read_text(encoding='utf-8')

    if git(ROOT, 'status', '--porcelain').strip():
        raise RuntimeError('development checkout has uncommitted changes; commit or stash first')
    git(clone, 'fetch', '-q', 'origin')
    open_pr = open_view = None
    if not args.direct:
        open_view = resolve_pending_pr(clone, state)
        if open_view:
            open_pr = state['pending_pr']
            if 'entries' not in open_pr:
                print(f"waiting on {open_view['url']}; it was opened one change at a time, "
                      'so merge it first')
                return 0
            if reconcile_push_intent(clone, open_pr):
                args.state.write_text(json.dumps(state, indent=2) + '\n', encoding='utf-8')
            last_dev = open_pr['entries'][-1]['dev']
        else:
            args.state.write_text(json.dumps(state, indent=2) + '\n', encoding='utf-8')
            last_dev = state['published'][-1]['dev']
    if open_pr:
        check_out_open_pr(clone, open_pr)
    elif git(clone, 'rev-parse', 'HEAD').strip() != git(clone, 'rev-parse', 'origin/main').strip():
        raise RuntimeError('public clone is not at origin/main; reset it before syncing')
    pending = git(ROOT, 'rev-list', '--reverse', f'{last_dev}..HEAD').split()
    if not pending:
        print(f"waiting on {open_view['url']}; nothing new to add" if open_view
              else 'nothing to publish')
        if open_pr:
            title, body = pr_text(open_pr['entries'])
            if open_view.get('title') != title:
                # An earlier run pushed commits but failed before editing the PR text.
                gh(clone, 'pr', 'edit', str(open_pr['number']), '--title', title, '--body', body)
                print('refreshed the PR title and body')
            if open_pr.get('title') != title:
                # Also when the edit itself had landed and only the record was left behind.
                open_pr['title'] = title
                args.state.write_text(json.dumps(state, indent=2) + '\n', encoding='utf-8')
            git(clone, 'checkout', '-q', 'main')
            git(clone, 'reset', '-q', '--hard', 'origin/main')
        return 0

    work = Path(tempfile.mkdtemp(prefix='public-sync-'))
    published = []
    try:
        skip = {git(ROOT, 'rev-parse', sha).strip() for sha in args.skip}
        unknown = skip - set(pending)
        if unknown:
            raise RuntimeError(f'--skip commits are not pending: {sorted(s[:7] for s in unknown)}')
        for sha in pending:
            if sha in skip:
                print(f'{sha[:7]}: skipped by --skip, recorded as unpublished')
                published.append({'dev': sha, 'public': None})
                continue
            worktree, export = work / f'wt-{sha[:12]}', work / f'export-{sha[:12]}'
            git(ROOT, 'worktree', 'add', '-q', '--detach', str(worktree), sha)
            try:
                exported = subprocess.run(
                    [sys.executable, '-I', str(worktree / 'scripts/prepare-public-release.py'),
                     '--output', str(export), '--privacy-policy', str(args.privacy_policy)],
                    capture_output=True, text=True)
                if exported.returncode != 0:
                    raise RuntimeError(f'export of {sha[:7]} failed: {exported.stderr.strip()}')
            finally:
                git(ROOT, 'worktree', 'remove', '--force', str(worktree))
            replace_tree(clone, export)
            git(clone, 'add', '-A')
            if not git(clone, 'status', '--porcelain').strip():
                print(f'{sha[:7]}: no public changes, skipped')
                published.append({'dev': sha, 'public': None})
                continue
            message = overrides.get(sha) or git(ROOT, 'log', '-1', '--format=%B', sha)
            subprocess.run(['git', '-C', str(clone), '-c', 'core.hooksPath=',
                            '-c', 'commit.gpgsign=false', 'commit', '-q', '-F', '-'],
                           input=message, text=True, check=True, env={**os.environ, **IDENTITY})
            public_sha = git(clone, 'rev-parse', 'HEAD').strip()
            verify_commit(clone, export, args.privacy_policy)
            print(f'{sha[:7]} -> {public_sha[:7]} {message.splitlines()[0]}')
            published.append({'dev': sha, 'public': public_sha})
        if not args.direct and any(entry['public'] for entry in published):
            verify_final(clone, args.privacy_policy)
            if args.no_push:
                print('--no-push: verified locally; no branch pushed, no PR opened')
                return 0
            changes = [entry for entry in published if entry['public']]
            subjects = [git(clone, 'log', '-1', '--format=%s', entry['public']).strip() for entry in changes]
            subject_of = dict(zip((entry['dev'] for entry in changes), subjects))
            entries = [{'dev': entry['dev'], 'changed': bool(entry['public']),
                        'subject': subject_of.get(entry['dev'])} for entry in published]
            title, body = pr_text((open_pr['entries'] if open_pr else []) + entries)
            if open_pr:
                # A normal PR update: the new commits go on the same branch (a fast-forward
                # push, never a force push), so review state and CI history stay on one PR.
                # Write the intent first, so a crash after the push is settled by the next run
                # instead of re-exporting commits that already landed (see reconcile_push_intent).
                open_pr['intent'] = {'head': git(clone, 'rev-parse', 'HEAD').strip(),
                                     'entries': entries}
                args.state.write_text(json.dumps(state, indent=2) + '\n', encoding='utf-8')
                git(clone, 'push', '-q', 'origin', f"HEAD:refs/heads/{open_pr['branch']}")
                # Record what was pushed before touching the PR text: if the edit fails, the
                # next run sees the title differ and redoes only the edit.
                open_pr['entries'].extend(entries)
                del open_pr['intent']
                args.state.write_text(json.dumps(state, indent=2) + '\n', encoding='utf-8')
                gh(clone, 'pr', 'edit', str(open_pr['number']), '--title', title, '--body', body)
                open_pr['title'] = title
                url = open_view['url']
                done = f'updated {url} with {len(changes)} more'
            else:
                base = git(clone, 'rev-parse', 'origin/main').strip()
                branch, number, url = open_pull_request(
                    clone, pending[-1], f'{title}\n\n{body}', branch=f'sync/bundle-{pending[-1][:12]}')
                state['pending_pr'] = {'entries': entries, 'base': base, 'title': title,
                                       'branch': branch, 'number': number}
                done = f'opened {url}'
            args.state.write_text(json.dumps(state, indent=2) + '\n', encoding='utf-8')
            git(clone, 'checkout', '-q', 'main')
            git(clone, 'reset', '-q', '--hard', 'origin/main')
            print(f'{done}; merge it with rebase, then run again')
            return 0
        if not args.direct:
            # Only skipped (no public change) commits were pending.
            if open_pr:
                open_pr['entries'].extend({'dev': e['dev'], 'changed': False, 'subject': None}
                                          for e in published)
                git(clone, 'checkout', '-q', 'main')
                git(clone, 'reset', '-q', '--hard', 'origin/main')
            else:
                state['published'].extend(published)
            args.state.write_text(json.dumps(state, indent=2) + '\n', encoding='utf-8')
            print('nothing public to open a PR for')
            return 0
        if any(entry['public'] for entry in published):
            verify_final(clone, args.privacy_policy)
        if not args.no_push:
            git(clone, 'push', '-q', 'origin', 'main')
            print('pushed')
            state['published'].extend(published)
            args.state.write_text(json.dumps(state, indent=2) + '\n', encoding='utf-8')
        else:
            print('--no-push: verified locally; mapping not recorded')
    finally:
        shutil.rmtree(work, ignore_errors=True)
        git(ROOT, 'worktree', 'prune')
    return 0


if __name__ == '__main__':
    sys.exit(main())
