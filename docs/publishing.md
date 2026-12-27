# 合并并推送主仓库和子模块

使用 Python 3.9+ 和 Git。脚本默认预览，不访问远端或修改工作区：

```bash
python3 scripts/publish.py -m "feat: separate device registration from account login"
```

检查预览中的文件后，实际提交、合并和推送：

```bash
python3 scripts/publish.py -m "feat: separate device registration from account login" --execute
```

脚本递归发现 `.gitmodules` 中的子模块，先处理最深层，最后处理主仓库。
每个仓库都会提交所有未被忽略的改动，包括已暂存、未暂存、新增和删除的文件。
父仓库提交会包含子模块已推送的新提交引用。没有文件改动时也会处理已有的本地提交。

默认目标为每个仓库的 `origin/main`：先 fetch 所有仓库，提交当前工作，切换至本地 `main`，
合并远端 `main` 及原分支的提交，然后正常 push。原功能分支会保留，完成后所有仓库位于 `main`。
子模块处于 detached HEAD 时，脚本会先记住其提交 SHA，再合并到目标分支，避免遗漏修改。
不推送标签，不使用 force push；推送父仓库时还会检查子模块提交是否已在远端发布。

若所有仓库使用其他目标分支或远端，可指定：

```bash
python3 scripts/publish.py -m "发布说明" --branch develop --remote origin --execute
```

目标分支必须已经存在于每个仓库的指定远端；脚本不会自动猜测不同仓库的分支对应关系。
子模块必须已经初始化；需要时先执行 `git submodule update --init --recursive`。
脚本只合并当前检出的分支及目标分支，不会搜索或批量合并其他功能分支。

存在未完成的 merge/rebase、冲突、目标分支被其他 worktree 占用时，预检查会拒绝执行。
Git hook、认证、合并或推送失败时立即停止，不会跳过检查，也不会自动撤销已完成的操作。
处理冲突或权限问题后可重新运行；已成功提交和推送的子模块无需重新创建提交。
每个仓库会输出切换分支前的“源提交”SHA。若原来是 detached HEAD，且合并远端分支时中断，
解决并提交冲突后还需执行 `git merge <源提交SHA>`，再重新运行脚本，确保包含原来的修改。
跨多个仓库的发布不是原子操作，子模块可能已推送而主仓库尚未完成。

该脚本负责 Git 发布，不执行测试、部署或重启服务；应在验证通过后使用。

本地集成测试使用临时普通仓库和 bare 远端，不连接 GitHub：

```bash
python3 -m unittest discover -s scripts/tests -v
```
