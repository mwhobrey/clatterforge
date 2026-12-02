"""Unit checks for the bundle-PR mapping in scripts/sync-public-repo.py (local Git only)."""
import importlib.util
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parent / 'sync-public-repo.py'
spec = importlib.util.spec_from_file_location('sync_public_repo', SCRIPT)
sync = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sync)


def git(root, *args):
    return subprocess.run(['git', '-C', str(root), '-c', 'user.name=Fixture',
                           '-c', 'user.email=fixture@example.invalid', '-c', 'commit.gpgsign=false',
                           *args], check=True, capture_output=True, text=True).stdout.strip()


class BundleMappingTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        git(self.root, 'init', '-q')
        self.base = self.commit('base')
        self.pending = {'base': self.base, 'title': 'Sync 2 changes', 'entries': [
            {'dev': 'a' * 40, 'changed': True, 'subject': 'one'},
            {'dev': 'b' * 40, 'changed': False, 'subject': None},
            {'dev': 'c' * 40, 'changed': True, 'subject': 'two'}]}

    def tearDown(self):
        self.tmp.cleanup()

    def commit(self, name):
        (self.root / name).write_text(name, encoding='utf-8')
        git(self.root, 'add', name)
        git(self.root, 'commit', '-qm', name)
        return git(self.root, 'rev-parse', 'HEAD')

    def test_rebase_merge_maps_each_change_to_its_own_commit(self):
        first, second = self.commit('one'), self.commit('two')
        self.assertEqual(sync.bundle_mapping(self.root, self.pending, second), [
            {'dev': 'a' * 40, 'public': first},
            {'dev': 'b' * 40, 'public': None},
            {'dev': 'c' * 40, 'public': second}])

    def test_unrelated_commit_on_main_before_the_merge_is_not_mapped(self):
        self.commit('unrelated')
        first, second = self.commit('one'), self.commit('two')
        mapped = sync.bundle_mapping(self.root, self.pending, second)
        self.assertEqual([entry['public'] for entry in mapped], [first, None, second])

    def test_squash_merge_maps_every_change_to_the_squash_commit(self):
        self.commit('unrelated')
        squash = self.commit('Sync 2 changes (#46)')
        mapped = sync.bundle_mapping(self.root, self.pending, squash)
        self.assertEqual([entry['public'] for entry in mapped], [squash, None, squash])

    def test_unrecognized_merge_is_refused(self):
        for name in ('two', 'one'):
            last = self.commit(name)
        with self.assertRaises(RuntimeError):
            sync.bundle_mapping(self.root, self.pending, last)


class OpenPullRequestTests(unittest.TestCase):
    """A PR that is still open takes new commits on its own branch."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        tmp = Path(self.tmp.name)
        self.origin, self.clone = tmp / 'origin.git', tmp / 'clone'
        git(tmp, 'init', '-q', '--bare', '-b', 'main', str(self.origin))
        git(tmp, 'clone', '-q', str(self.origin), str(self.clone))
        self.commit('base')
        git(self.clone, 'branch', '-M', 'main')
        git(self.clone, 'push', '-q', 'origin', 'main')
        self.pending = {'branch': 'sync/bundle-x', 'number': 7, 'title': 'Sync 1 changes',
                        'entries': [{'dev': 'a' * 40, 'changed': True, 'subject': 'one'}]}

    def tearDown(self):
        self.tmp.cleanup()

    def commit(self, name):
        (self.clone / name).write_text(name, encoding='utf-8')
        git(self.clone, 'add', name)
        git(self.clone, 'commit', '-qm', name)

    def test_open_pr_is_returned_so_the_caller_can_add_to_it(self):
        original = sync.gh
        sync.gh = lambda *args: '{"state": "OPEN", "url": "https://example.invalid/pull/7"}'
        try:
            state = {'pending_pr': self.pending, 'published': []}
            view = sync.resolve_pending_pr(self.clone, state)
        finally:
            sync.gh = original
        self.assertEqual(view['url'], 'https://example.invalid/pull/7')
        self.assertIn('pending_pr', state)

    def test_branch_is_checked_out_as_the_remote_has_it(self):
        git(self.clone, 'checkout', '-q', '-b', 'sync/bundle-x')
        self.commit('pr-change')
        git(self.clone, 'push', '-q', 'origin', 'sync/bundle-x')
        git(self.clone, 'checkout', '-q', 'main')
        git(self.clone, 'fetch', '-q', 'origin')
        sync.check_out_open_pr(self.clone, self.pending)
        self.assertEqual(git(self.clone, 'rev-parse', '--abbrev-ref', 'HEAD'), 'sync/bundle-x')
        self.assertTrue((self.clone / 'pr-change').exists())

    def push_branch_with(self, name):
        git(self.clone, 'checkout', '-q', '-b', 'sync/bundle-x')
        self.commit(name)
        head = git(self.clone, 'rev-parse', 'HEAD')
        return head

    def test_interrupted_push_that_landed_is_recorded_not_re_exported(self):
        head = self.push_branch_with('pr-change')
        git(self.clone, 'push', '-q', 'origin', 'sync/bundle-x')
        git(self.clone, 'fetch', '-q', 'origin')
        added = [{'dev': 'b' * 40, 'changed': True, 'subject': 'two'}]
        self.pending['intent'] = {'head': head, 'entries': added}
        self.assertTrue(sync.reconcile_push_intent(self.clone, self.pending))
        self.assertNotIn('intent', self.pending)
        self.assertEqual([e['dev'] for e in self.pending['entries']], ['a' * 40, 'b' * 40])

    def test_interrupted_push_that_never_landed_is_dropped(self):
        head = self.push_branch_with('pr-change')
        git(self.clone, 'checkout', '-q', 'main')
        self.pending['intent'] = {'head': head, 'entries': [
            {'dev': 'b' * 40, 'changed': True, 'subject': 'two'}]}
        self.assertTrue(sync.reconcile_push_intent(self.clone, self.pending))
        self.assertNotIn('intent', self.pending)
        self.assertEqual(len(self.pending['entries']), 1)

    def test_no_intent_changes_nothing(self):
        self.assertFalse(sync.reconcile_push_intent(self.clone, self.pending))

    def test_squash_title_comes_from_the_pr_as_merged(self):
        self.commit('Sync 2 changes (#7)')
        squash = git(self.clone, 'rev-parse', 'HEAD')
        original = sync.gh
        sync.gh = lambda *args: ('{"state": "MERGED", "url": "u", "title": "Sync 2 changes", '
                                 '"mergeCommit": {"oid": "%s"}}' % squash)
        try:
            state = {'pending_pr': self.pending, 'published': []}
            sync.resolve_pending_pr(self.clone, state)
        finally:
            sync.gh = original
        self.assertEqual(state['published'][-1]['public'], squash)

    def test_branch_that_main_has_moved_past_is_refused(self):
        git(self.clone, 'checkout', '-q', '-b', 'sync/bundle-x')
        self.commit('pr-change')
        git(self.clone, 'push', '-q', 'origin', 'sync/bundle-x')
        git(self.clone, 'checkout', '-q', 'main')
        self.commit('landed-elsewhere')
        git(self.clone, 'push', '-q', 'origin', 'main')
        with self.assertRaises(RuntimeError):
            sync.check_out_open_pr(self.clone, self.pending)


class IdentityExemptionTests(unittest.TestCase):
    def test_only_complete_identity_fields_are_exempt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, policy = Path(tmp) / 'repo', Path(tmp) / 'policy.json'
            policy.write_text('{"literal_terms": ["secretname"], '
                              '"public_identities": ["Secretname Public"]}', encoding='utf-8')
            git(root.parent, 'init', '-q', str(root))
            (root / 'a.txt').write_text('a', encoding='utf-8')
            git(root, 'add', 'a.txt')
            subprocess.run(['git', '-C', str(root), '-c', 'user.name=Secretname Public',
                            '-c', 'user.email=fixture@example.invalid', '-c', 'commit.gpgsign=false',
                            'commit', '-qm', 'clean'], check=True)
            sync.verify_commit(root, root, policy)
            (root / 'b.txt').write_text('b', encoding='utf-8')
            git(root, 'add', 'b.txt')
            git(root, 'commit', '-qm', 'thanks Secretname Public')
            with self.assertRaises(RuntimeError):
                sync.verify_commit(root, root, policy)


if __name__ == '__main__':
    unittest.main()
