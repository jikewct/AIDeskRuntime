#!/usr/bin/env python3
"""Commit, merge and publish initialized submodules before their parent repos."""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import shlex
import subprocess
import sys


class PublishError(Exception):
    pass


def git(repo: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess:
    env = dict(os.environ, GIT_MERGE_AUTOEDIT="no", GIT_TERMINAL_PROMPT="0")
    result = subprocess.run(
        ["git", "-c", "submodule.recurse=false", "-C", str(repo), *args],
        text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env,
    )
    if check and result.returncode:
        raise PublishError(
            f"{repo}: git {shlex.join(args)}\n{result.stdout}{result.stderr}".rstrip()
        )
    return result


def output(repo: Path, *args: str) -> str:
    return git(repo, *args).stdout.strip()


def run(repo: Path, *args: str) -> None:
    print(f"  git {shlex.join(args)}", flush=True)
    result = git(repo, *args)
    if result.stdout.strip():
        print(result.stdout.rstrip(), flush=True)
    if result.stderr.strip():
        print(result.stderr.rstrip(), flush=True)


def repositories(root: Path) -> list[Path]:
    """Return initialized repositories in dependency order, deepest first."""
    result: list[Path] = []
    seen: set[Path] = set()

    def visit(repo: Path) -> None:
        repo = repo.resolve()
        if repo in seen:
            raise PublishError(f"重复或循环的子模块路径：{repo}")
        seen.add(repo)
        actual = git(repo, "rev-parse", "--show-toplevel", check=False)
        if actual.returncode or Path(actual.stdout.strip()).resolve() != repo:
            raise PublishError(f"仓库或子模块未初始化：{repo}；先执行 git submodule update --init --recursive")
        modules = repo / ".gitmodules"
        if modules.exists():
            entries = git(repo, "config", "--file", str(modules), "--null", "--get-regexp",
                          r"^submodule\..*\.path$", check=False)
            if entries.returncode not in (0, 1):
                raise PublishError(f"无法读取 {modules}: {entries.stderr}")
            for entry in entries.stdout.split("\0"):
                if not entry:
                    continue
                _, path = entry.split("\n", 1)
                child = (repo / path).resolve()
                if child == repo or repo not in child.parents:
                    raise PublishError(f"子模块路径必须在父仓库内：{path}")
                if not child.is_dir():
                    raise PublishError(f"子模块未初始化：{child}")
                visit(child)
        result.append(repo)

    visit(root)
    return result


def branch_name(repo: Path) -> str:
    result = git(repo, "symbolic-ref", "--quiet", "--short", "HEAD", check=False)
    return result.stdout.strip() if result.returncode == 0 else "(detached HEAD)"


def preflight(repos: list[Path], remote: str, branch: str) -> None:
    for repo in repos:
        git(repo, "check-ref-format", "--branch", branch)
        git(repo, "check-ref-format", f"refs/remotes/{remote}/{branch}")
        git(repo, "remote", "get-url", remote)
        git(repo, "rev-parse", "--verify", "HEAD")
        for state in ("MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-merge", "rebase-apply", "sequencer"):
            path = Path(output(repo, "rev-parse", "--git-path", state))
            if not path.is_absolute():
                path = repo / path
            if path.exists():
                raise PublishError(f"{repo} 有未完成的 Git 操作（{state}），请先处理。")
        if output(repo, "diff", "--name-only", "--diff-filter=U"):
            raise PublishError(f"{repo} 有未解决的冲突。")
        # Do not commit changes and only then discover that switching is blocked.
        if branch_name(repo) == branch:
            continue
        for worktree in output(repo, "worktree", "list", "--porcelain").split("\n\n"):
            lines = worktree.splitlines()
            if f"branch refs/heads/{branch}" in lines:
                path = Path(lines[0].removeprefix("worktree ")).resolve()
                if path != repo:
                    raise PublishError(f"{repo} 的 {branch} 正在其他 worktree 使用：{path}")


def publish(repo: Path, remote: str, branch: str, message: str) -> None:
    print(f"\n发布 {repo}", flush=True)
    run(repo, "add", "--all")
    staged = git(repo, "diff", "--cached", "--quiet", check=False)
    if staged.returncode not in (0, 1):
        raise PublishError(f"{repo} 无法检查暂存区：{staged.stderr}")
    if staged.returncode == 1:
        run(repo, "commit", "-m", message)
    source = output(repo, "rev-parse", "HEAD")
    print(f"  源提交：{source}（合并中断后可用此 SHA 找回原工作）", flush=True)
    remote_ref = f"refs/remotes/{remote}/{branch}"
    if branch_name(repo) != branch:
        if git(repo, "show-ref", "--verify", "--quiet", f"refs/heads/{branch}", check=False).returncode == 0:
            run(repo, "switch", branch)
        else:
            run(repo, "switch", "--create", branch, remote_ref)
    run(repo, "merge", "--no-edit", remote_ref)
    # A detached submodule commit is remembered by SHA before switching branches.
    run(repo, "merge", "--no-edit", source)
    if output(repo, "status", "--porcelain", "--untracked-files=normal", "--ignore-submodules=none"):
        raise PublishError(f"{repo} 合并后仍有改动（可能是 hook 或子模块引用），请检查后再运行。")
    run(repo, "push", "--recurse-submodules=check", remote, f"HEAD:refs/heads/{branch}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("-m", "--message", required=True, help="各仓库新增提交的说明")
    parser.add_argument("--branch", default="main", help="各仓库合并和推送的目标分支（默认 main）")
    parser.add_argument("--remote", default="origin", help="各仓库的远端名（默认 origin）")
    parser.add_argument("--repo", type=Path, default=Path(__file__).resolve().parent.parent,
                        help="主仓库路径，默认本脚本所在项目")
    parser.add_argument("--execute", action="store_true", help="实际提交、合并和推送；默认仅预览")
    args = parser.parse_args()
    try:
        if not args.message.strip():
            raise PublishError("提交说明不能为空。")
        root = args.repo.resolve()
        repos = repositories(root)
        preflight(repos, args.remote, args.branch)
        print("执行顺序（包括所有未被忽略的已修改、新增和删除文件）：", flush=True)
        for repo in repos:
            print(f"\n{repo.relative_to(root) if repo != root else '.'}: "
                  f"{branch_name(repo)} → {args.remote}/{args.branch}", flush=True)
            print(output(repo, "status", "--short", "--untracked-files=normal", "--ignore-submodules=none")
                  or "  工作区干净（仍会合并并推送已有本地提交）", flush=True)
        if not args.execute:
            print("\n仅预览，未 fetch、提交、合并或推送。加 --execute 才会执行。")
            return 0
        # Fetch every target before making local commits. Missing branches or
        # unavailable remotes fail without partially committing the workspaces.
        for repo in repos:
            run(repo, "fetch", "--no-tags", args.remote,
                f"refs/heads/{args.branch}:refs/remotes/{args.remote}/{args.branch}")
        for repo in repos:
            publish(repo, args.remote, args.branch, args.message)
        print(f"\n完成：所有仓库已合并并推送到 {args.remote}/{args.branch}。")
        return 0
    except (PublishError, OSError, ValueError) as error:
        print(f"\n停止：{error}\n已完成的提交和推送会保留；不会自动 reset、abort 或 force push。",
              file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
