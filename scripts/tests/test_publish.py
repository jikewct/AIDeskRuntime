import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "publish.py"


class PublishTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="aidesk-publish-test-")
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name).resolve()
        self.env = dict(
            os.environ,
            GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull,
            GIT_AUTHOR_NAME="Publish test", GIT_AUTHOR_EMAIL="test@example.invalid",
            GIT_COMMITTER_NAME="Publish test", GIT_COMMITTER_EMAIL="test@example.invalid",
            GIT_ALLOW_PROTOCOL="file",
        )
        self.leaf_seed, self.leaf_remote = self.repository("leaf")
        self.middle_seed, self.middle_remote = self.repository("middle")
        self.git(self.middle_seed, "submodule", "add", str(self.leaf_remote), "nested module")
        self.git(self.middle_seed, "commit", "-am", "Add nested module")
        self.git(self.middle_seed, "push", "origin", "main")
        self.root, self.root_remote = self.repository("root")
        self.git(self.root, "submodule", "add", str(self.middle_remote), "sub module")
        self.git(self.root, "commit", "-am", "Add module")
        self.git(self.root, "push", "origin", "main")
        self.git(self.root, "submodule", "update", "--init", "--recursive")
        self.middle = self.root / "sub module"
        self.leaf = self.middle / "nested module"

    def git(self, repo, *args, check=True):
        result = subprocess.run(["git", "-C", str(repo), *args], env=self.env,
                                text=True, capture_output=True)
        if check and result.returncode:
            self.fail(f"git {args}: {result.stdout}{result.stderr}")
        return result.stdout.strip()

    def repository(self, name):
        remote = self.base / f"{name}.git"
        subprocess.run(["git", "init", "--bare", "--initial-branch=main", str(remote)],
                       env=self.env, check=True, capture_output=True)
        repo = self.base / f"{name} work"
        subprocess.run(["git", "clone", str(remote), str(repo)], env=self.env,
                       check=True, capture_output=True)
        (repo / "base.txt").write_text("base\n")
        self.git(repo, "add", "--all")
        self.git(repo, "commit", "-m", "Initial")
        self.git(repo, "push", "origin", "main")
        return repo, remote

    def publish(self, execute=True):
        args = [sys.executable, str(SCRIPT), "--repo", str(self.root), "-m", "Test publish"]
        if execute:
            args.append("--execute")
        return subprocess.run(args, env=self.env, text=True, capture_output=True)

    def head(self, repo):
        return self.git(repo, "rev-parse", "HEAD")

    def assert_success(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def assert_pointers_published(self):
        for parent, child_path, remote in [
            (self.root, "sub module", self.middle_remote),
            (self.middle, "nested module", self.leaf_remote),
        ]:
            pointer = self.git(parent, "ls-tree", "HEAD", "--", child_path).split()[2]
            self.assertEqual(pointer, self.git(remote, "rev-parse", "refs/heads/main"))

    def test_preview_does_not_commit_switch_fetch_or_push(self):
        self.git(self.root, "switch", "-c", "feature")
        (self.root / "pending.txt").write_text("pending")
        before = self.head(self.root)
        status = self.git(self.root, "status", "--porcelain")
        self.assert_success(self.publish(execute=False))
        self.assertEqual(self.head(self.root), before)
        self.assertEqual(self.git(self.root, "branch", "--show-current"), "feature")
        self.assertEqual(self.git(self.root, "status", "--porcelain"), status)
        self.assertEqual(self.git(self.root_remote, "rev-parse", "main"), before)
        self.assertFalse((self.root / ".git" / "FETCH_HEAD").exists())

    def test_recursive_publish_handles_detached_dirty_submodule_and_is_repeatable(self):
        self.git(self.root, "switch", "-c", "feature-app")
        self.git(self.middle, "switch", "-c", "feature-lib")
        self.git(self.leaf, "checkout", "--detach")
        for repo in (self.root, self.middle, self.leaf):
            (repo / "new file.txt").write_text(str(repo))
        result = self.publish()
        self.assert_success(result)
        sections = [result.stdout.index(f"发布 {repo}") for repo in (self.leaf, self.middle, self.root)]
        self.assertEqual(sections, sorted(sections))
        for repo, remote in ((self.root, self.root_remote), (self.middle, self.middle_remote),
                             (self.leaf, self.leaf_remote)):
            self.assertEqual(self.git(repo, "branch", "--show-current"), "main")
            self.assertEqual(self.head(repo), self.git(remote, "rev-parse", "main"))
            self.assertEqual(self.git(repo, "status", "--porcelain"), "")
        self.assert_pointers_published()
        before = [self.head(repo) for repo in (self.root, self.middle, self.leaf)]
        self.assert_success(self.publish())
        self.assertEqual(before, [self.head(repo) for repo in (self.root, self.middle, self.leaf)])

    def remote_edit(self, filename, content):
        other = self.base / "other clone"
        subprocess.run(["git", "clone", str(self.root_remote), str(other)], env=self.env,
                       check=True, capture_output=True)
        (other / filename).write_text(content)
        self.git(other, "add", "--all")
        self.git(other, "commit", "-m", "Remote change")
        self.git(other, "push", "origin", "main")
        return self.head(other)

    def test_remote_and_local_changes_are_merged(self):
        self.remote_edit("upstream.txt", "upstream")
        (self.root / "local.txt").write_text("local")
        self.assert_success(self.publish())
        self.assertEqual((self.root / "upstream.txt").read_text(), "upstream")
        self.assertEqual((self.root / "local.txt").read_text(), "local")
        self.assertEqual(self.head(self.root), self.git(self.root_remote, "rev-parse", "main"))

    def test_conflict_stops_without_pushing_or_resetting_parent(self):
        remote_head = self.remote_edit("base.txt", "remote\n")
        (self.root / "base.txt").write_text("local\n")
        result = self.publish()
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue((self.root / ".git" / "MERGE_HEAD").exists())
        self.assertIn("<<<<<<<", (self.root / "base.txt").read_text())
        self.assertEqual(self.git(self.root_remote, "rev-parse", "main"), remote_head)
        self.assertIn("local", self.git(self.root, "show", "HEAD:base.txt"))

    def test_missing_remote_branch_fails_before_committing_any_repo(self):
        (self.root / "pending.txt").write_text("pending")
        (self.leaf / "pending.txt").write_text("pending")
        self.git(self.middle_remote, "symbolic-ref", "HEAD", "refs/heads/other")
        self.git(self.middle_remote, "branch", "-m", "main", "other")
        before = [self.head(repo) for repo in (self.root, self.middle, self.leaf)]
        result = self.publish()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(before, [self.head(repo) for repo in (self.root, self.middle, self.leaf)])
        self.assertTrue((self.leaf / "pending.txt").exists())

    def test_uninitialized_submodule_fails_without_changing_parent(self):
        self.git(self.root, "submodule", "deinit", "-f", "sub module")
        before = self.head(self.root)
        result = self.publish()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("未初始化", result.stderr)
        self.assertEqual(self.head(self.root), before)

    def test_child_push_failure_does_not_commit_or_push_parent(self):
        hook = self.leaf_remote / "hooks" / "pre-receive"
        hook.write_text("#!/bin/sh\nexit 1\n")
        hook.chmod(0o755)
        (self.leaf / "pending.txt").write_text("leaf")
        (self.root / "pending.txt").write_text("parent")
        root_before = self.head(self.root)
        leaf_before = self.git(self.leaf_remote, "rev-parse", "main")
        result = self.publish()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.head(self.root), root_before)
        self.assertEqual(self.git(self.root_remote, "rev-parse", "main"), root_before)
        self.assertEqual(self.git(self.leaf_remote, "rev-parse", "main"), leaf_before)
        self.assertNotEqual(self.head(self.leaf), leaf_before)
        self.assertEqual((self.root / "pending.txt").read_text(), "parent")

    def test_target_checked_out_in_another_worktree_fails_before_commits(self):
        self.git(self.root, "switch", "-c", "feature")
        other = self.base / "main worktree"
        self.git(self.root, "worktree", "add", str(other), "main")
        (self.leaf / "pending.txt").write_text("leaf")
        leaf_before = self.head(self.leaf)
        result = self.publish()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("其他 worktree", result.stderr)
        self.assertEqual(self.head(self.leaf), leaf_before)


if __name__ == "__main__":
    unittest.main()
