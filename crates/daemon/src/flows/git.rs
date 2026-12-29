//! 运行在自己的 worktree 里做的 git 操作（docs/spec/daemon.md § 30.8「提交」「存成引用」「失败和重来」，§ 30.10 `git_state`）。
//!
//! 纯 git：不取锁、不读写库、不碰会话，也不知道执行和运行的状态。调用方（执行器，[`super::exec`]）负责：
//! - 不在清单锁（`todo_lock`）或任何会话锁里调用：下面的命令最长要跑 60 秒；
//! - 动工作区的操作（[`commit_all`]、[`save_ref`]、[`reset_to`]、[`discard`]）之前，agent 进程已经收掉
//!   （`Sessions::retire_agent` 得到 `Retired`，或者 agent 不能续接），并且已经用 `Sessions::wt_begin_git(cell, WtBusy::Committing)`
//!   占住了 worktree；做完用 `Sessions::wt_end_flow_git` 放开并交接；
//! - 每次收尾先 [`open`]（复核目录），所有操作只接受它返回的 [`RunDir`]：被换掉的目录里不跑任何 git。
//!
//! 会改东西的命令（`add`、`commit`、`commit-tree`、`update-ref`、`reset`、`clean`）都带
//! `-c core.hooksPath=<这次调用新建的空目录>`、`-c gc.auto=0`、`-c maintenance.auto=false`：
//! [`crate::gitops::Git`] 已经给每条命令加了 `core.hooksPath=/dev/null`，这里再给一个在所有平台上都可靠的空目录
//! （`--no-verify` 挡不住 `post-commit`、`reference-transaction` 这类 hook），也不让 `commit` 在后台留下 `git gc`。
//! 配置里定义的 hook 由 `gitops` 在写操作前列出并关闭（docs/spec/daemon.md § 10.1）。
//! 空目录用 `tempfile::tempdir()` 现建现删，不用 `/tmp` 下固定的路径（别的本机用户能往那里放 hook）。
//!
//! 错误只有两类（[`RunGitErrorKind`]）：`Worktree` → 运行暂停 `worktree`；`State` → 运行暂停 `git_state`。
//! [`RunGitError::detail`] 可能带 git 的 stderr 尾部（用户内容，§ 30.13）：只进 `pause.detail`，不进日志、不进审计；
//! 日志只记 `kind`。所以 [`RunGitError`] 的 `Display` 只有种类，不含 `detail`。

use std::path::{Path, PathBuf};
use std::time::Duration;

use anycon_protocol::FlowPauseReason;

use crate::gitops::{tail_text, Git, GitError, GitOut};
use crate::store::WorktreeRow;
use crate::workspace::{LocCheck, Workspace};
use crate::worktree::{is_hex_oid, verify_full, WtCheck};

/// `add -A` 和 `commit` 各自的超时（§ 30.8「提交」）。
pub const COMMIT_TIMEOUT: Duration = Duration::from_secs(60);
/// 其余命令（`rev-parse`、`status`、`write-tree`、`commit-tree`、`update-ref`、`reset`、`clean`、`for-each-ref`）的超时。
/// `reset --hard` / `clean -fd` 在大仓库里也可能慢，和提交用同一个上限。
pub const GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// `pause.detail` 里 git 输出的上限（§ 30.8：stderr 的末尾，≤ 2 KiB）。
pub const DETAIL_MAX_BYTES: usize = 2048;
/// 存下来的引用在这下面：`refs/anycon/flows/<运行 id>/<seq>`（§ 30.8「存成引用」）。
pub const REFS_PREFIX: &str = "refs/anycon/flows";
/// [`save_ref`] 做出的提交用的固定身份：不依赖仓库有没有配 `user.email`，也不冒用用户的名字。
pub const SAVE_IDENTITY_NAME: &str = "anycon";
pub const SAVE_IDENTITY_EMAIL: &str = "anycon@localhost";

/// [`RunGitError`] 的种类，决定运行暂停的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunGitErrorKind {
    /// 目录不在、被换掉（符号链接、另一个目录、`.git` 指针对不上）、项目不在了：暂停 `worktree`。
    Worktree,
    /// 不在运行的分支上、合并 / rebase / cherry-pick / revert 停在中途、提交失败（比如没配 `user.email`）、
    /// 存不成引用、超时、`git` 拉不起来：暂停 `git_state`。
    State,
}

impl RunGitErrorKind {
    /// 对应的暂停原因。
    pub fn pause_reason(self) -> FlowPauseReason {
        match self {
            RunGitErrorKind::Worktree => FlowPauseReason::Worktree,
            RunGitErrorKind::State => FlowPauseReason::GitState,
        }
    }
}

/// 运行的 git 操作失败。`detail` 进 `pause.detail`：固定的英文说明，或者 git 的 stderr 尾部（≤ [`DETAIL_MAX_BYTES`]，按字符边界截，
/// 用 [`crate::gitops::GitOut::failure_text`]）。不含 worktree 的绝对路径。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("flow git operation failed ({kind:?})")]
pub struct RunGitError {
    pub kind: RunGitErrorKind,
    pub detail: String,
}

/// 复核过的运行 worktree（[`open`] 的结果）。复核只代表 `open` 那一刻；调用方在一次收尾里占着 `Committing`、agent 进程已经收掉，
/// 期间 daemon 自己不改这个目录，所以一次收尾里沿用同一个 `RunDir`，下一次收尾重新 `open`。
#[derive(Debug, Clone)]
pub struct RunDir {
    project_dir: PathBuf,
    dir: PathBuf,
    branch: String,
    run_id: String,
}

impl RunDir {
    /// worktree 目录（git 命令在这里跑）。
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// 项目目录（主仓库）。
    pub fn project_dir(&self) -> &Path {
        &self.project_dir
    }

    /// 运行的分支名（不带 `refs/heads/`）。
    pub fn branch(&self) -> &str {
        &self.branch
    }

    /// 这个 worktree 属于的运行。
    pub fn run_id(&self) -> &str {
        &self.run_id
    }
}

/// [`commit_all`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    /// 做完之后分支上的提交（执行的 `output_sha`）。
    pub sha: String,
    /// 这次真的提交了（工作区有改动）；没有改动时为 `false`，`sha` 就是原来的 HEAD。
    pub created: bool,
}

/// 一次运行的一条执行存下来的引用名：`refs/anycon/flows/<运行 id>/<seq>`。
pub fn run_ref(run_id: &str, seq: u64) -> String {
    format!("{REFS_PREFIX}/{run_id}/{seq}")
}

/// 复核运行的 worktree，得到能跑 git 的目录。
///
/// - `row.run_id` 为空（不是运行的 worktree）、项目不在了、项目现在是另一个目录（`project_loc` 对不上，规则同
///   `ensure_run_worktree`；只是整个根搬了盘的 `Refresh` 不算，这里不写库）→ `Worktree`；
/// - [`crate::worktree::verify_full`] 不是 `Ok`（目录不在、路径上有符号链接、记录没建成过、`.git` 指针对不上）→ `Worktree`，
///   `detail` 是固定的英文说明（不带路径）；
/// - 否则返回 `RunDir`。
///
/// 同步函数：只做 `lstat` 和读 `.git` 指针文件，不跑 git。调用方不持锁（文件系统操作不在锁里做）。`row` 取自 `WtCell::row()`。
pub fn open(workspace: &Workspace, row: &WorktreeRow) -> Result<RunDir, RunGitError> {
    let fail = |detail: &str| RunGitError { kind: RunGitErrorKind::Worktree, detail: detail.into() };
    let Some(run_id) = row.run_id.clone() else {
        return Err(fail("the worktree does not belong to a flow run"));
    };
    let project_dir = workspace.project_path(&row.project).map_err(|_| fail("the project is no longer available"))?;
    if let Some(recorded) = &row.project_loc {
        let now = workspace.project_loc(&row.project).map_err(|_| fail("the project is no longer available"))?;
        if workspace.check_loc(recorded, &now) == LocCheck::Different {
            return Err(fail("the project is now a different directory"));
        }
    }
    match verify_full(&project_dir, row) {
        WtCheck::Ok { dir, .. } => Ok(RunDir { project_dir, dir, branch: row.branch.clone(), run_id }),
        WtCheck::Gone => Err(fail("the worktree directory is missing")),
        WtCheck::Replaced(_) => Err(fail("the worktree directory was replaced")),
        WtCheck::PointerChanged => Err(fail("the worktree's .git file no longer points at its git directory")),
    }
}

/// 运行分支此刻的提交（`rev-parse --verify HEAD^{commit}`）。还没有提交、git 失败 → `State`。只读，不要求占 `Committing`。
pub async fn head(git: &Git, d: &RunDir) -> Result<String, RunGitError> {
    let out = run_ok(git, Sc::of(d), &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], &[]).await?;
    Ok(out.text())
}

/// 动工作区之前先看状态（§ 30.8「提交」第 1 步）：HEAD 是 `refs/heads/<branch>` 这个符号引用（不是游离的 HEAD、不是别的分支），
/// 并且没有停在中途的合并、rebase（`rebase-merge` / `rebase-apply`）、cherry-pick、revert（看 `git rev-parse --git-path` 给出的
/// `MERGE_HEAD`、`CHERRY_PICK_HEAD`、`REVERT_HEAD` 和两个 rebase 目录在不在），索引里也没有没解决的冲突条目（`ls-files -u`：
/// `stash pop` 冲突不留 `MERGE_HEAD`，提交下去就是把冲突标记提交了）。不满足 → `State`，`detail` 是固定的英文说明。只读。
pub async fn check_state(git: &Git, d: &RunDir) -> Result<(), RunGitError> {
    check_state_inner(git, d, false).await
}

/// 解决、重来或撤销合并时允许 MERGE_HEAD 和未解决条目；其他 git 操作和分支身份仍须复核。
pub async fn check_merge_state(git: &Git, d: &RunDir) -> Result<(), RunGitError> {
    check_state_inner(git, d, true).await
}

async fn check_state_inner(git: &Git, d: &RunDir, merging: bool) -> Result<(), RunGitError> {
    let sc = Sc::of(d);
    let head = run(git, sc, &["symbolic-ref", "-q", "HEAD"], &[]).await?;
    if head.text() != format!("refs/heads/{}", d.branch) {
        return Err(state("HEAD is not on the run's branch"));
    }
    let names = ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-merge", "rebase-apply"];
    let mut args = vec!["rev-parse"];
    for n in names {
        args.push("--git-path");
        args.push(n);
    }
    let out = run_ok(git, sc, &args, &[]).await?;
    let text = out.text();
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() != names.len() {
        return Err(state("git returned an unexpected answer"));
    }
    for (i, line) in lines.into_iter().enumerate() {
        if merging && i == 0 {
            continue;
        }
        if d.path().join(line).symlink_metadata().is_ok() {
            return Err(state("a merge, rebase, cherry-pick or revert is in progress"));
        }
    }
    if merging {
        return Ok(());
    }
    let unmerged = git
        .at(d.path())
        .args(["ls-files", "-u", "-z"])
        .timeout(GIT_TIMEOUT)
        .cap(64)
        .run()
        .await
        .map_err(map_git_error)?;
    if unmerged.truncated || (unmerged.success() && !unmerged.stdout.is_empty()) {
        return Err(state("the index has unresolved conflicts"));
    }
    ensure_success(git, &unmerged, sc).await?;
    Ok(())
}

/// 工作区有没有没提交的改动（已跟踪文件的改动、暂存区、没被忽略的未跟踪文件；
/// `status --porcelain -z --untracked-files=all --ignore-submodules=dirty`）。被忽略的文件不算；子模块工作区里的改动也不算
/// （`add -A` 暂存不了它，算改动的话 `commit` 会因为没有可提交的内容而失败），子模块指向的提交变了算。只读。
pub async fn is_dirty(git: &Git, d: &RunDir) -> Result<bool, RunGitError> {
    status_dirty(git, d, "dirty").await
}

/// [`is_dirty`]，`--ignore-submodules=<mode>`。
async fn status_dirty(git: &Git, d: &RunDir, ignore_submodules: &str) -> Result<bool, RunGitError> {
    let ignore = format!("--ignore-submodules={ignore_submodules}");
    // 只要知道有没有输出：上限开小，超过就当作有改动（进程会被杀掉，退出码没有意义）
    let out = git
        .at(d.path())
        .args(["status", "--porcelain", "-z", "--untracked-files=all", ignore.as_str()])
        .timeout(GIT_TIMEOUT)
        .cap(64)
        .run()
        .await
        .map_err(map_git_error)?;
    if out.truncated {
        return Ok(true);
    }
    ensure_success(git, &out, Sc::of(d)).await?;
    Ok(!out.stdout.is_empty())
}

/// `changes = keep` 的提交（§ 30.8「提交」第 2 步）：先 [`check_state`]；有改动就 `add -A` 再
/// `commit --no-verify --no-gpg-sign`，提交信息第一行 `anycon: <node> #<seq>`，空一行，正文一行 `Run: <运行 id>`（不含标题、流程名）；
/// 作者和提交者用仓库自己的配置（没配 `user.email` 时提交失败 → `State`，`detail` 是 stderr 尾部）。`add` 和 `commit` 各自
/// [`COMMIT_TIMEOUT`]，超时 → `State`。没有改动、或者 `add -A` 之后暂存区和 HEAD 没有差别（比如暂存过又改回去的文件）就不提交，
/// `created = false`。
///
/// 幂等：上一次已经提交过（之后崩溃、还没把执行记成 `ok`）时工作区是干净的，再调一次得到同一个 `sha`。
/// 调用方占着 `Committing`、agent 进程已经收掉。
pub async fn commit_all(git: &Git, d: &RunDir, node: &str, seq: u64) -> Result<Committed, RunGitError> {
    check_state(git, d).await?;
    if !is_dirty(git, d).await? {
        return Ok(Committed { sha: head(git, d).await?, created: false });
    }
    let sc = Sc::of(d);
    let subject = format!("anycon: {node} #{seq}");
    let body = format!("Run: {}", d.run_id);
    mutate(git, sc, &["add", "-A"], &[], COMMIT_TIMEOUT).await?;
    // `diff-index`（plumbing）：不跑 textconv 和外部 diff；`--` 让工作区里叫 `HEAD` 的文件不造成歧义
    let diff =
        run(git, sc, &["diff-index", "--cached", "--quiet", "--no-ext-diff", "--no-textconv", "HEAD", "--"], &[])
            .await?;
    match diff.code {
        Some(0) => return Ok(Committed { sha: head(git, d).await?, created: false }),
        Some(1) => {}
        _ => ensure_success(git, &diff, sc).await?,
    }
    mutate(git, sc, &["commit", "--no-verify", "--no-gpg-sign", "-m", &subject, "-m", &body], &[], COMMIT_TIMEOUT)
        .await?;
    Ok(Committed { sha: head(git, d).await?, created: true })
}

/// 合并的结果；冲突路径只供存库，调用方不能把它写进日志或审计。
pub enum MergeResult {
    Clean(String),
    Conflict(Vec<String>),
}

/// 在上一层工作区合并一个确切的提交，沿用检查点提交的超时、hook 和签名设置。
pub async fn merge(git: &Git, d: &RunDir, sha: &str, node: &str, index: u32) -> Result<MergeResult, RunGitError> {
    if !is_hex_oid(sha) {
        return Err(state("not a commit id"));
    }
    let subject = format!("anycon: merge {node} #{index}");
    let body = format!("Run: {}", d.run_id);
    let result = mutate(
        git,
        Sc::of(d),
        &[
            "merge",
            "--no-ff",
            "--no-edit",
            "--no-log",
            "--no-verify-signatures",
            "--no-verify",
            "--no-gpg-sign",
            "-m",
            &subject,
            "-m",
            &body,
            sha,
        ],
        &[],
        COMMIT_TIMEOUT,
    )
    .await;
    match result {
        Ok(_) => Ok(MergeResult::Clean(head(git, d).await?)),
        Err(err) => {
            let out = run_ok(git, Sc::of(d), &["diff", "--name-only", "-z", "--diff-filter=U"], &[]).await?;
            let conflicts: Vec<_> = out
                .stdout
                .split(|b| *b == 0)
                .filter(|b| !b.is_empty())
                .take(100)
                .map(|b| super::compose::truncate_at_boundary(&String::from_utf8_lossy(b), 1024).to_string())
                .collect();
            if conflicts.is_empty() {
                Err(err)
            } else {
                Ok(MergeResult::Conflict(conflicts))
            }
        }
    }
}

/// 存成引用（§ 30.8「存成引用」）：把此刻的状态记在 [`run_ref`]`(run, seq)` 上，不动分支、不动工作区、不动真正的暂存区。
///
/// - 工作区有改动：用一个临时的 `GIT_INDEX_FILE`（`tempfile` 建在系统临时目录里，用完删掉）。临时索引从真正的索引**拷贝**
///   （`rev-parse --git-path index`；没有索引文件时用 `read-tree HEAD`）：拷贝带着文件的 stat 信息，`add -A` 只重新读真正变了的文件，
///   不会把每个已跟踪文件都过一遍 clean 过滤器（大仓库、LFS 里会超时）。然后 `add -A`、`write-tree`，再
///   `commit-tree <tree> -p HEAD [-p <旧引用>] --no-gpg-sign`，作者和提交者用固定身份 [`SAVE_IDENTITY_NAME`] /
///   [`SAVE_IDENTITY_EMAIL`]（环境变量 `GIT_AUTHOR_*` / `GIT_COMMITTER_*`），提交信息 `anycon: saved #<seq>` 加正文 `Run: <运行 id>`。
/// - 工作区干净但 HEAD 不是 `input_sha`（这一步自己提交过），或者存下来的树和 HEAD 的树一样：存 HEAD。
/// - 工作区干净、HEAD 就是 `input_sha`：什么都不存，返回 `None`（已有的同名引用保持不变：上一次崩溃之前存过的仍然有效）。
///
/// 同名引用已经有了（上一次恢复到一半就停了，重来时再存）：新的提交把旧的值作为第二个父提交，旧的内容不会因为被覆盖而
/// 丢；新旧两次的树一样就什么都不改，返回旧的值。写引用用比较并交换（`update-ref <名字> <新> <旧>`，旧的不存在时旧值写空串），
/// 引用在中间被别人改了就失败。
///
/// 返回存下的提交。任何一步失败 → `State`。不先做 [`check_state`]：调用方用 [`discard`]，它负责顺序。
pub async fn save_ref(git: &Git, d: &RunDir, seq: u64, input_sha: &str) -> Result<Option<String>, RunGitError> {
    let sc = Sc::of(d);
    let name = run_ref(&d.run_id, seq);
    let current = head(git, d).await?;
    let current_tree = rev_parse(git, sc, &format!("{current}^{{tree}}")).await?.ok_or_else(|| state("git failed"))?;
    // 工作区有改动时的树；没有改动、或者和 HEAD 的树一样就是 `None`
    let dirty_tree = if is_dirty(git, d).await? {
        let tmp = tempfile::tempdir().map_err(|_| state("could not create a temporary directory"))?;
        let index = tmp.path().join("index");
        let index_str = index.to_string_lossy().into_owned();
        let index_env = [("GIT_INDEX_FILE", index_str.as_str())];
        let copied = match run_ok(git, sc, &["rev-parse", "--git-path", "index"], &[]).await {
            Ok(out) => copy_index(&d.path().join(out.text()), &index).is_ok(),
            Err(_) => false,
        };
        if copied {
            // 拷贝带着「假定未改」位，刷新后 add 才能看到改动；合并打断的索引允许未解决条目，随后只在临时索引里 add。
            mutate(git, sc, &["update-index", "-q", "--unmerged", "--really-refresh"], &index_env, COMMIT_TIMEOUT)
                .await?;
        } else {
            mutate(git, sc, &["read-tree", "HEAD"], &index_env, GIT_TIMEOUT).await?;
        }
        mutate(git, sc, &["add", "-A"], &index_env, COMMIT_TIMEOUT).await?;
        let tree = mutate(git, sc, &["write-tree"], &index_env, GIT_TIMEOUT).await?.text();
        (tree != current_tree).then_some(tree)
    } else {
        None
    };
    if dirty_tree.is_none() && current == input_sha {
        return Ok(None);
    }
    let old = rev_parse(git, sc, &format!("{name}^{{commit}}")).await?;
    let target_tree = dirty_tree.clone().unwrap_or_else(|| current_tree.clone());
    let new = match &old {
        // 已经存过同样的内容
        Some(o) if *o == current && dirty_tree.is_none() => return Ok(Some(o.clone())),
        Some(o) if rev_parse(git, sc, &format!("{o}^{{tree}}")).await?.as_deref() == Some(target_tree.as_str()) => {
            return Ok(Some(o.clone()));
        }
        None if dirty_tree.is_none() => current.clone(),
        _ => {
            let subject = format!("anycon: saved #{seq}");
            let body = format!("Run: {}", d.run_id);
            let mut args = vec!["commit-tree", target_tree.as_str(), "-p", current.as_str()];
            if let Some(o) = old.as_deref().filter(|o| *o != current) {
                args.extend(["-p", o]);
            }
            args.extend(["--no-gpg-sign", "-m", &subject, "-m", &body]);
            let identity = [
                ("GIT_AUTHOR_NAME", SAVE_IDENTITY_NAME),
                ("GIT_AUTHOR_EMAIL", SAVE_IDENTITY_EMAIL),
                ("GIT_COMMITTER_NAME", SAVE_IDENTITY_NAME),
                ("GIT_COMMITTER_EMAIL", SAVE_IDENTITY_EMAIL),
            ];
            mutate(git, sc, &args, &identity, GIT_TIMEOUT).await?.text()
        }
    };
    #[cfg(test)]
    tests::race_before_update(git, sc, &d.run_id, &name).await;
    let expected_old = old.as_deref().unwrap_or("");
    mutate(git, sc, &["update-ref", &name, &new, expected_old], &[], GIT_TIMEOUT).await?;
    Ok(Some(new))
}

/// 把分支和工作区恢复到 `sha`：`reset --hard <sha> --`，再 `clean -fd`（不带 `-x`：被忽略的文件留着；也不带第二个 `-f`：
/// 没被跟踪的嵌套仓库留着，所以 [`discard`] 之后还要再看一次工作区干不干净）。失败 → `State`。
/// 不检查、不存：只应在 [`save_ref`] 成功之后调用（[`discard`] 保证这一点）。
pub async fn reset_to(git: &Git, d: &RunDir, sha: &str) -> Result<(), RunGitError> {
    if !is_hex_oid(sha) {
        return Err(state("not a commit id"));
    }
    let sc = Sc::of(d);
    // `--`：工作区里恰好有个叫 `<sha>` 的文件时，不加会因为参数有歧义而失败
    mutate(git, sc, &["reset", "--hard", "--quiet", sha, "--"], &[], GIT_TIMEOUT).await?;
    mutate(git, sc, &["clean", "-fdq"], &[], GIT_TIMEOUT).await?;
    Ok(())
}

/// 丢弃一条执行的改动（§ 30.8「提交」第 3 步 `changes = discard`，以及「失败和重来」里重来之前的恢复）：
/// [`check_state`] → 工作区有改动、或者 HEAD 不是 `input_sha` 时 [`save_ref`]`(seq)` → [`reset_to`]`(input_sha)` → 再看一次
/// 工作区，还有改动（没被跟踪的嵌套仓库、`reset` 碰不到的子模块工作区）→ `State`，不让下一步在残留上开始。这两处检查都用
/// `--ignore-submodules=none`（子模块里的改动也算，和 [`is_dirty`] 不同），所以只有子模块里有改动时 `discard` 也停下，由人去清理。
/// 存不成就不恢复（宁可停下，不丢改动），返回 `State`。已经是 `input_sha` 且干净时什么都不做。
///
/// 返回存下的提交（没存为 `None`）。之后分支上的提交就是 `input_sha`（执行的 `output_sha`）。幂等：恢复完成之后再调一次什么都不做。
/// `seq` 是被丢弃的那条执行（重来时是失败的那条，不是新建的那条）。
pub async fn discard(git: &Git, d: &RunDir, seq: u64, input_sha: &str) -> Result<Option<String>, RunGitError> {
    check_state(git, d).await?;
    // 这里的检查是严格的（子模块里的改动也算）：`reset` 碰不到子模块的工作区，留着的话下一步就在残留上开始
    let dirty = status_dirty(git, d, "none").await?;
    let moved = head(git, d).await? != input_sha;
    let saved = if dirty || moved { save_ref(git, d, seq, input_sha).await? } else { None };
    if dirty || moved {
        reset_to(git, d, input_sha).await?;
        if status_dirty(git, d, "none").await? {
            return Err(state("the worktree still has changes after the reset"));
        }
    }
    Ok(saved)
}

/// 删掉一次运行存下的所有引用（`refs/anycon/flows/<运行 id>/` 下的全部，§ 30.8「存成引用」）：`for-each-ref` 列出来，
/// 逐条 `update-ref -d`（[`Git`] 不接 stdin，不用 `--stdin`）。在项目目录（主仓库）里跑：worktree 目录这时可能已经删掉了。
/// 返回删掉了几条。
///
/// 由根工作区移除，以及无根工作区的终态运行维护调用；启动扫描也会补删遗漏的引用，
/// 尽力而为：失败只记一条不带输出的警告，不让移除失败。`run_id` 必须是小写带连字符的 UUID（`flow.start` 校验过），
/// 不是就什么都不做、返回 0，免得拼出一个指向别处的前缀。
pub async fn delete_run_refs(git: &Git, project_dir: &Path, run_id: &str) -> Result<usize, RunGitError> {
    if crate::todos::check_id(run_id).is_err() {
        return Ok(0);
    }
    let sc = Sc { dir: project_dir, project: project_dir };
    let prefix = format!("{REFS_PREFIX}/{run_id}/");
    let out = run_ok(git, sc, &["for-each-ref", "--format=%(refname)", &prefix], &[]).await?;
    let names: Vec<String> = out.text().lines().filter(|l| l.starts_with(&prefix)).map(str::to_string).collect();
    let (mut deleted, mut first_err) = (0, None);
    for name in &names {
        match mutate(git, sc, &["update-ref", "-d", name], &[], GIT_TIMEOUT).await {
            Ok(_) => deleted += 1,
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(deleted),
    }
}

/// 远程检查打包用的临时引用在这下面：`refs/anycon/check/<check_id>`（§ 30.22）。
pub const CHECK_REFS_PREFIX: &str = "refs/anycon/check";
/// `git bundle create` 的超时。
const BUNDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// 把 `base_sha..input_sha` 打成 bundle 写到 `out`：建临时引用（bundle 里要有引用名）、打包、不论成败删掉引用。
/// `check_id` 每次检查一个，并行的车道、同一个项目上的几个运行可以同时打包。在项目目录（主仓库）里跑。
pub async fn check_bundle(
    git: &Git,
    project_dir: &Path,
    check_id: &str,
    base_sha: &str,
    input_sha: &str,
    out: &Path,
) -> Result<(), RunGitError> {
    if crate::todos::check_id(check_id).is_err() || !is_hex_oid(base_sha) || !is_hex_oid(input_sha) {
        return Err(state("not a commit id"));
    }
    let sc = Sc { dir: project_dir, project: project_dir };
    let name = format!("{CHECK_REFS_PREFIX}/{check_id}");
    mutate(git, sc, &["update-ref", &name, input_sha], &[], GIT_TIMEOUT).await?;
    let out = out.to_string_lossy();
    let exclude = format!("^{base_sha}");
    let bundled = mutate(git, sc, &["bundle", "create", &out, &name, &exclude], &[], BUNDLE_TIMEOUT).await;
    let deleted = mutate(git, sc, &["update-ref", "-d", &name], &[], GIT_TIMEOUT).await;
    bundled?;
    deleted?;
    Ok(())
}

/// 删掉打包留下的全部临时引用。只在启动时、还没有任务在打包时调。
pub async fn delete_check_refs(git: &Git, project_dir: &Path) -> Result<usize, RunGitError> {
    let sc = Sc { dir: project_dir, project: project_dir };
    let prefix = format!("{CHECK_REFS_PREFIX}/");
    let out = run_ok(git, sc, &["for-each-ref", "--format=%(refname)", &prefix], &[]).await?;
    let names: Vec<String> = out.text().lines().filter(|l| l.starts_with(&prefix)).map(str::to_string).collect();
    for name in &names {
        mutate(git, sc, &["update-ref", "-d", name], &[], GIT_TIMEOUT).await?;
    }
    Ok(names.len())
}

// ---------------------------------------------------------------- 内部

fn state(detail: &str) -> RunGitError {
    RunGitError { kind: RunGitErrorKind::State, detail: detail.into() }
}

fn map_git_error(e: GitError) -> RunGitError {
    state(match e {
        GitError::Timeout { .. } => "git timed out",
        GitError::ConfiguredHooks => "the configured git hooks could not be listed",
        GitError::Spawn { .. } => "git could not be run",
    })
}

/// 一次调用在哪里跑，以及要从 git 输出里抹掉哪些目录。
#[derive(Clone, Copy)]
struct Sc<'a> {
    dir: &'a Path,
    project: &'a Path,
}

impl<'a> Sc<'a> {
    fn of(d: &'a RunDir) -> Sc<'a> {
        Sc { dir: &d.dir, project: &d.project_dir }
    }

    /// 把输出里的 worktree 目录和项目目录（`.git` 管理目录在它下面）换成占位符：`pause.detail` 不带本机路径。
    fn scrub(&self, text: &str, git_dirs: &[String]) -> String {
        let mut paths: Vec<(String, &str)> = vec![
            (self.dir.to_string_lossy().into_owned(), "<worktree>"),
            (self.project.to_string_lossy().into_owned(), "<project>"),
        ];
        paths.extend(git_dirs.iter().map(|g| (g.clone(), "<git-dir>")));
        // 长的先换：worktree 在项目目录下面，不能先把项目目录那一段换掉
        paths.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
        let mut text = text.to_string();
        for (raw, placeholder) in paths {
            if raw.is_empty() {
                continue;
            }
            text = text.replace(&raw, placeholder);
            if cfg!(windows) {
                text = text.replace(&raw.replace('\\', "/"), placeholder);
            }
        }
        text
    }
}

/// 这个仓库的 git 目录和公共目录（绝对路径）。只在要拼错误说明时才问：项目的 git 目录可能在项目目录外面
/// （`--separate-git-dir`、子模块检出）。问不出来就是空。
async fn git_dirs(git: &Git, sc: Sc<'_>) -> Vec<String> {
    let args = ["rev-parse", "--path-format=absolute", "--absolute-git-dir", "--git-common-dir"];
    match git.at(sc.dir).args(args).timeout(GIT_TIMEOUT).run().await {
        Ok(out) if out.success() => out.text().lines().map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

/// 退出码不是 0 → `State`，`detail` 是 git 输出的尾部（抹掉目录之后，≤ [`DETAIL_MAX_BYTES`]，含截断时的省略号）。
async fn ensure_success(git: &Git, out: &GitOut, sc: Sc<'_>) -> Result<(), RunGitError> {
    if out.success() {
        return Ok(());
    }
    let git_dirs = git_dirs(git, sc).await;
    let detail = tail_text(sc.scrub(&out.failure_text(16 * 1024), &git_dirs).as_bytes(), DETAIL_MAX_BYTES - 3);
    Err(state(if detail.is_empty() { "git failed" } else { &detail }))
}

/// 只读命令，退出码不查（调用方自己看）。
async fn run(git: &Git, sc: Sc<'_>, args: &[&str], env: &[(&str, &str)]) -> Result<GitOut, RunGitError> {
    let mut cmd = git.at(sc.dir).args(args).timeout(GIT_TIMEOUT);
    for (k, v) in env {
        cmd = cmd.env(k, v);
    }
    cmd.run().await.map_err(map_git_error)
}

/// 只读命令，退出码非 0 → `State`。
async fn run_ok(git: &Git, sc: Sc<'_>, args: &[&str], env: &[(&str, &str)]) -> Result<GitOut, RunGitError> {
    let out = run(git, sc, args, env).await?;
    ensure_success(git, &out, sc).await?;
    Ok(out)
}

/// `rev-parse --verify --quiet <spec>`：不存在是 `None`，其它失败 → `State`。
async fn rev_parse(git: &Git, sc: Sc<'_>, spec: &str) -> Result<Option<String>, RunGitError> {
    let out = run(git, sc, &["rev-parse", "--verify", "--quiet", spec], &[]).await?;
    match out.code {
        Some(0) => Ok(Some(out.text())),
        Some(1) => Ok(None),
        _ => {
            ensure_success(git, &out, sc).await?;
            Ok(None)
        }
    }
}

/// 把索引拷到 `dst`，修改时间也拷过去。git 靠「索引的修改时间 ≤ 文件的修改时间」判断一个条目是不是可能已经变了（racy）：
/// 拷贝的修改时间是「现在」的话（Linux 上的 `fs::copy`），和原来的索引在同一秒里改过的文件会被当成没变。
fn copy_index(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut from = std::fs::File::open(src)?;
    let modified = from.metadata()?.modified()?;
    let mut to = std::fs::File::create(dst)?;
    std::io::copy(&mut from, &mut to)?;
    to.set_modified(modified)
}

/// 会改东西的命令带空的 hook 目录并关掉自动维护（见模块说明）。退出码非 0 → `State`。
async fn mutate(
    git: &Git,
    sc: Sc<'_>,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
) -> Result<GitOut, RunGitError> {
    let hooks = tempfile::tempdir().map_err(|_| state("could not create a temporary directory"))?;
    let hooks_cfg = format!("core.hooksPath={}", hooks.path().to_string_lossy());
    let mut cmd = git
        .at(sc.dir)
        .args(["-c", hooks_cfg.as_str(), "-c", "gc.auto=0", "-c", "maintenance.auto=false"])
        .args(args)
        .timeout(timeout);
    for (k, v) in env {
        cmd = cmd.env(k, v);
    }
    let out = cmd.run().await.map_err(map_git_error)?;
    ensure_success(git, &out, sc).await?;
    Ok(out)
}

/// 合并是否仍在进行；只读，不把冲突状态当成 git 错误。
pub async fn merge_in_progress(git: &Git, d: &RunDir) -> Result<bool, RunGitError> {
    let out = run(git, Sc::of(d), &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"], &[]).await?;
    predicate_result(git, Sc::of(d), &out).await
}

/// 返工运行的起点提交在它建 worktree 之前只靠这个引用留着（§ 30.6「返工」）：`refs/anycon/flows/<运行 id>/start`，
/// 和存下的引用同一个前缀，清理跟着 [`delete_run_refs`]。
fn start_ref(run_id: &str) -> String {
    format!("{REFS_PREFIX}/{run_id}/start")
}

/// 写下起点引用。在项目目录（主仓库）里跑。
pub async fn pin_start(git: &Git, project: &Path, run_id: &str, sha: &str) -> Result<(), RunGitError> {
    if crate::todos::check_id(run_id).is_err() || !is_hex_oid(sha) {
        return Err(state("not a run id and a commit id"));
    }
    let sc = Sc { dir: project, project };
    mutate(git, sc, &["update-ref", &start_ref(run_id), sha], &[], GIT_TIMEOUT).await?;
    Ok(())
}

/// 去掉起点引用（开始运行没成，或者清单项删掉了）。引用不存在也算成功；别的引用不动。
pub async fn unpin_start(git: &Git, project: &Path, run_id: &str) -> Result<(), RunGitError> {
    if crate::todos::check_id(run_id).is_err() {
        return Ok(());
    }
    let sc = Sc { dir: project, project };
    mutate(git, sc, &["update-ref", "-d", &start_ref(run_id)], &[], GIT_TIMEOUT).await?;
    Ok(())
}

/// 仓库里有没有这个提交对象（`sha` 本身就是提交，不是指向提交的标签对象）。git 跑不起来或超时是错误，不当作没有。
pub async fn commit_exists(git: &Git, project: &Path, sha: &str) -> Result<bool, RunGitError> {
    if !is_hex_oid(sha) {
        return Ok(false);
    }
    let spec = format!("{sha}^{{commit}}");
    let sc = Sc { dir: project, project };
    let out = run(git, sc, &["rev-parse", "--verify", "--quiet", &spec], &[]).await?;
    Ok(out.success() && out.text() == sha)
}

/// 从项目仓库读车道分支，不依赖它的检出目录仍然存在。
pub async fn branch_head(git: &Git, project: &Path, branch: &str) -> Result<Option<String>, RunGitError> {
    rev_parse(git, Sc { dir: project, project }, &format!("refs/heads/{branch}^{{commit}}")).await
}

/// 固定大小缓冲区扫描行首；即使文件只有一条很长的行，也不会把整行读入内存。
async fn conflict_markers(file: &Path) -> Result<bool, RunGitError> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(file).await.map_err(|_| state("cannot read a conflict file"))?;
    let mut buffer = [0; 8192];
    let mut prefix = [0; 8];
    let mut len = 0;
    loop {
        let n = file.read(&mut buffer).await.map_err(|_| state("cannot read a conflict file"))?;
        if n == 0 {
            return Ok(false);
        }
        for byte in &buffer[..n] {
            if *byte == b'\n' {
                len = 0;
            } else if len < prefix.len() {
                prefix[len] = *byte;
                len += 1;
                if len == prefix.len() && (&prefix == b"<<<<<<< " || &prefix == b">>>>>>> ") {
                    return Ok(true);
                }
            }
        }
    }
}

/// 冲突路径可能已被解决为文件、删除或变成循环链接，此时它不再指向可检查的文件。
fn missing_conflict_path(error: &std::io::Error) -> bool {
    if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) {
        return true;
    }
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::ELOOP) {
        return true;
    }
    #[cfg(windows)]
    if error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_CANT_RESOLVE_FILENAME as i32) {
        return true;
    }
    false
}

/// git 的判断命令以 1 表示否，其他失败不能当作否，否则会把仓库错误误判成放弃合并。
async fn predicate_result(git: &Git, sc: Sc<'_>, out: &GitOut) -> Result<bool, RunGitError> {
    match out.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => {
            ensure_success(git, out, sc).await?;
            Ok(false)
        }
    }
}

/// 验证并收下 agent 或人解决的合并；None 表示仍有冲突或合并已被放弃。
pub async fn finish_merge(
    git: &Git,
    d: &RunDir,
    input: &str,
    tip: &str,
    node: &str,
    index: u32,
    paths: &[String],
) -> Result<Option<String>, RunGitError> {
    let sc = Sc::of(d);
    check_merge_state(git, d).await?;
    let current = head(git, d).await?;
    let ancestor = run(git, sc, &["merge-base", "--is-ancestor", input, &current], &[]).await?;
    if !predicate_result(git, sc, &ancestor).await? {
        return Ok(None);
    }
    let unresolved = run_ok(git, sc, &["diff", "--name-only", "-z", "--diff-filter=U"], &[]).await?;
    if !unresolved.stdout.is_empty() {
        return Ok(None);
    }
    let root = tokio::fs::canonicalize(d.path()).await.map_err(|_| state("cannot inspect the worktree"))?;
    for path in paths {
        let path = Path::new(path);
        if path.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
            continue;
        }
        // 只检查解析后仍在本工作区内的普通文件；链接指向外部的内容不属于本次合并。
        let file = match tokio::fs::canonicalize(d.path().join(path)).await {
            Ok(file) if file.starts_with(&root) => file,
            Ok(_) => continue,
            Err(e) if missing_conflict_path(&e) => continue,
            Err(_) => return Err(state("cannot inspect a conflict file")),
        };
        match tokio::fs::symlink_metadata(&file).await {
            Ok(m) if m.is_file() => {
                if conflict_markers(&file).await? {
                    return Ok(None);
                }
            }
            Ok(_) => {}
            Err(e) if missing_conflict_path(&e) => {}
            Err(_) => return Err(state("cannot inspect a conflict file")),
        }
    }
    if merge_in_progress(git, d).await? {
        // 只接受本次车道的合并，不能收下会话另开的合并。
        let merging = run_ok(git, sc, &["rev-parse", "MERGE_HEAD"], &[]).await?.text();
        if merging != tip {
            return Ok(None);
        }
        mutate(git, sc, &["add", "-A"], &[], COMMIT_TIMEOUT).await?;
        let subject = format!("anycon: merge {node} #{index}");
        let body = format!("Run: {}", d.run_id);
        mutate(git, sc, &["commit", "--no-verify", "--no-gpg-sign", "-m", &subject, "-m", &body], &[], COMMIT_TIMEOUT)
            .await?;
    } else {
        check_state(git, d).await?;
    }
    let sha = head(git, d).await?;
    for parent in [input, tip] {
        let out = run(git, sc, &["merge-base", "--is-ancestor", parent, &sha], &[]).await?;
        if !predicate_result(git, sc, &out).await? {
            return Ok(None);
        }
    }
    Ok(Some(sha))
}

/// 放弃的车道分支先保存到运行引用，再由工作区清理删除分支。
pub async fn save_lane_ref(git: &Git, d: &RunDir, no: u32, sha: &str) -> Result<(), RunGitError> {
    if !is_hex_oid(sha) {
        return Err(state("not a commit id"));
    }
    let name = format!("{REFS_PREFIX}/{}/lane-{no}", d.run_id);
    mutate(git, Sc::of(d), &["update-ref", &name, sha], &[], GIT_TIMEOUT).await?;
    Ok(())
}

/// 启动时按项目读一次引用索引，避免为每条已结束运行都启动 git。
pub async fn saved_runs(git: &Git, project: &Path) -> Result<std::collections::HashSet<String>, RunGitError> {
    let out = git
        .at(project)
        .args(["for-each-ref", "--format=%(refname)", REFS_PREFIX])
        .timeout(GIT_TIMEOUT)
        .cap(16 * 1024 * 1024)
        .run()
        .await
        .map_err(map_git_error)?;
    if out.truncated {
        return Err(state("flow reference index is too large"));
    }
    ensure_success(git, &out, Sc { dir: project, project }).await?;
    let prefix = format!("{REFS_PREFIX}/");
    Ok(out
        .text()
        .lines()
        .filter_map(|r| r.strip_prefix(&prefix))
        .filter_map(|r| r.split('/').next())
        .filter(|id| crate::todos::check_id(id).is_ok())
        .map(str::to_string)
        .collect())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::process::Command;
    use std::sync::Arc;

    use super::*;

    /// 一个仓库、一个运行的 worktree 和一个带身份配置的 `Git`。
    struct Fx {
        _tmp: tempfile::TempDir,
        base: PathBuf,
        repo: PathBuf,
        wt: PathBuf,
        env: HashMap<String, String>,
        git: Git,
        run: String,
        d: RunDir,
        input: String,
    }

    fn env_with(base: &Path, config: &str) -> HashMap<String, String> {
        let cfg = base.join(format!("gitconfig-{}", uuid::Uuid::new_v4()));
        std::fs::write(&cfg, config).unwrap();
        let home = base.join("home");
        std::fs::create_dir_all(&home).unwrap();
        // 继承环境（Windows 上 git 要 `SystemRoot`、`TEMP`），再盖掉会改变身份和配置的变量
        let mut env: HashMap<String, String> = std::env::vars()
            .filter(|(k, _)| {
                !(k.starts_with("GIT_") || k == "EMAIL" || k.starts_with("XDG_CONFIG") || k == "USERPROFILE")
            })
            .collect();
        env.insert("HOME".into(), home.to_string_lossy().into_owned());
        env.insert("USERPROFILE".into(), home.to_string_lossy().into_owned());
        env.insert("GIT_CONFIG_GLOBAL".into(), cfg.to_string_lossy().into_owned());
        env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
        env
    }

    const IDENTITY: &str = "[user]\n\tname = Tester\n\temail = tester@example.com\n";

    fn sh(env: &HashMap<String, String>, dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").args(args).current_dir(dir).envs(env).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    impl Fx {
        fn new() -> Fx {
            Self::build(None).expect("a plain repository can always be made")
        }

        /// 引用用 files 后端的仓库（`--ref-format` 要 git 2.45）；这个 git 不支持就是 `None`。
        fn new_files() -> Option<Fx> {
            Self::build(Some("--ref-format=files"))
        }

        fn build(init_flag: Option<&str>) -> Option<Fx> {
            let tmp = tempfile::tempdir().unwrap();
            let base = crate::sys::canonicalize(tmp.path()).unwrap();
            let env = env_with(&base, IDENTITY);
            let repo = base.join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            let mut init = Command::new("git");
            init.args(["init", "-q"]).args(init_flag).args(["-b", "main"]).current_dir(&repo).envs(&env);
            if !init.output().unwrap().status.success() {
                return None;
            }
            std::fs::write(repo.join("a.txt"), "a\n").unwrap();
            std::fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
            sh(&env, &repo, &["add", "-A"]);
            sh(&env, &repo, &["commit", "-q", "-m", "initial"]);
            let wt = base.join("wt");
            sh(&env, &repo, &["worktree", "add", "-q", "-b", "run/x", wt.to_str().unwrap()]);
            let input = sh(&env, &wt, &["rev-parse", "HEAD"]);
            let run = uuid::Uuid::new_v4().to_string();
            let d = RunDir { project_dir: repo.clone(), dir: wt.clone(), branch: "run/x".into(), run_id: run.clone() };
            let git = Git::new(Arc::new(env.clone()));
            Some(Fx { _tmp: tmp, base, repo, wt, env, git, run, d, input })
        }

        fn sh(&self, args: &[&str]) -> String {
            sh(&self.env, &self.wt, args)
        }

        fn write(&self, rel: &str, text: &str) {
            std::fs::write(self.wt.join(rel), text).unwrap();
        }

        fn state(&self) -> (String, String) {
            (self.sh(&["rev-parse", "HEAD"]), self.sh(&["status", "--porcelain=v1", "--untracked-files=all"]))
        }
    }

    fn kind(e: &RunGitError) -> RunGitErrorKind {
        e.kind
    }

    #[tokio::test]
    async fn clean_merge_has_two_parents_and_fixed_message_without_hooks() {
        let f = Fx::new();
        std::fs::write(f.repo.join("side.txt"), "side\n").unwrap();
        sh(&f.env, &f.repo, &["add", "-A"]);
        sh(&f.env, &f.repo, &["commit", "-qm", "side"]);
        let tip = sh(&f.env, &f.repo, &["rev-parse", "HEAD"]);
        let hooks = f.base.join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        f.sh(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
        f.sh(&["config", "merge.log", "true"]);
        f.sh(&["config", "merge.verifySignatures", "true"]);
        check_state(&f.git, &f.d).await.unwrap();
        assert!(!is_dirty(&f.git, &f.d).await.unwrap());
        let MergeResult::Clean(sha) = merge(&f.git, &f.d, &tip, "p", 2).await.unwrap() else { panic!("clean merge") };
        assert_ne!(sha, tip);
        assert_eq!(f.sh(&["rev-parse", "HEAD^1"]), f.input);
        assert_eq!(f.sh(&["rev-parse", "HEAD^2"]), tip);
        assert_eq!(f.sh(&["log", "-1", "--format=%B"]), format!("anycon: merge p #2\n\nRun: {}", f.run));
        assert!(f.wt.join("side.txt").exists());
    }

    #[tokio::test]
    async fn merge_conflicts_leave_the_index_and_working_tree_in_progress() {
        let f = Fx::new();
        std::fs::write(f.repo.join("a.txt"), "side\n").unwrap();
        sh(&f.env, &f.repo, &["commit", "-qam", "side"]);
        let tip = sh(&f.env, &f.repo, &["rev-parse", "HEAD"]);
        f.write("a.txt", "parent\n");
        let parent = commit_all(&f.git, &f.d, "before", 1).await.unwrap().sha;
        let MergeResult::Conflict(paths) = merge(&f.git, &f.d, &tip, "p", 2).await.unwrap() else { panic!("conflict") };
        assert_eq!(paths, vec!["a.txt"]);
        assert!(check_state(&f.git, &f.d).await.is_err());
        assert_eq!(head(&f.git, &f.d).await.unwrap(), parent);
        save_ref(&f.git, &f.d, 2, &parent).await.unwrap();
        reset_to(&f.git, &f.d, &parent).await.unwrap();
        check_state(&f.git, &f.d).await.unwrap();
        assert_eq!(std::fs::read_to_string(f.wt.join("a.txt")).unwrap(), "parent\n");
    }

    #[tokio::test]
    async fn head_is_the_branch_commit() {
        let f = Fx::new();
        assert_eq!(head(&f.git, &f.d).await.unwrap(), f.input);
    }

    #[tokio::test]
    async fn check_state_accepts_a_clean_branch_and_rejects_the_rest() {
        let f = Fx::new();
        check_state(&f.git, &f.d).await.unwrap();
        // 别的分支
        let other = RunDir { branch: "other".into(), ..f.d.clone() };
        assert_eq!(kind(&check_state(&f.git, &other).await.unwrap_err()), RunGitErrorKind::State);
        // 游离的 HEAD
        f.sh(&["checkout", "-q", "--detach"]);
        let e = check_state(&f.git, &f.d).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
        assert_eq!(e.kind.pause_reason(), FlowPauseReason::GitState);
        f.sh(&["checkout", "-q", "run/x"]);
        check_state(&f.git, &f.d).await.unwrap();
        // 停在中途的合并 / rebase / cherry-pick / revert
        for name in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-merge", "rebase-apply"] {
            let p = PathBuf::from(f.sh(&["rev-parse", "--absolute-git-dir"])).join(name);
            if name.starts_with("rebase") {
                std::fs::create_dir(&p).unwrap();
            } else {
                std::fs::write(&p, &f.input).unwrap();
            }
            let e = check_state(&f.git, &f.d).await.unwrap_err();
            assert_eq!(e.kind, RunGitErrorKind::State, "{name}");
            if p.is_dir() {
                std::fs::remove_dir(&p).unwrap();
            } else {
                std::fs::remove_file(&p).unwrap();
            }
            check_state(&f.git, &f.d).await.unwrap();
        }
    }

    #[tokio::test]
    async fn is_dirty_counts_untracked_but_not_ignored() {
        let f = Fx::new();
        assert!(!is_dirty(&f.git, &f.d).await.unwrap());
        f.write("x.log", "ignored\n");
        assert!(!is_dirty(&f.git, &f.d).await.unwrap());
        f.write("new.txt", "n\n");
        assert!(is_dirty(&f.git, &f.d).await.unwrap());
        std::fs::remove_file(f.wt.join("new.txt")).unwrap();
        f.write("a.txt", "changed\n");
        assert!(is_dirty(&f.git, &f.d).await.unwrap());
    }

    #[tokio::test]
    async fn commit_all_commits_changes_with_the_fixed_message() {
        let f = Fx::new();
        f.write("a.txt", "changed\n");
        f.write("b.txt", "b\n");
        let c = commit_all(&f.git, &f.d, "build", 3).await.unwrap();
        assert!(c.created);
        assert_ne!(c.sha, f.input);
        assert_eq!(head(&f.git, &f.d).await.unwrap(), c.sha);
        assert_eq!(f.sh(&["log", "-1", "--format=%B"]).trim_end(), format!("anycon: build #3\n\nRun: {}", f.run));
        assert_eq!(f.sh(&["log", "-1", "--format=%an <%ae>"]), "Tester <tester@example.com>");
        assert!(!is_dirty(&f.git, &f.d).await.unwrap());
        // 幂等：再来一次得到同一个 sha
        let again = commit_all(&f.git, &f.d, "build", 3).await.unwrap();
        assert_eq!(again, Committed { sha: c.sha, created: false });
    }

    #[tokio::test]
    async fn commit_all_without_changes_does_not_commit() {
        let f = Fx::new();
        let c = commit_all(&f.git, &f.d, "build", 1).await.unwrap();
        assert_eq!(c, Committed { sha: f.input.clone(), created: false });
    }

    #[tokio::test]
    async fn marker_scan_keeps_constant_memory_for_long_lines_and_checks_buffer_boundaries() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large");
        let mut file = std::fs::File::create(&path).unwrap();
        for _ in 0..4096 {
            file.write_all(&[b'x'; 8192]).unwrap();
        }
        file.write_all(b"<<<<<<< not a line prefix").unwrap();
        file.flush().unwrap();
        assert!(!conflict_markers(&path).await.unwrap());
        file.write_all(b"\n>>>>>>> marker\n").unwrap();
        file.flush().unwrap();
        assert!(conflict_markers(&path).await.unwrap());
        std::fs::write(&path, [vec![b'x'; 8190], b"\n<<<<<<< marker".to_vec()].concat()).unwrap();
        assert!(conflict_markers(&path).await.unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn marker_paths_resolve_inside_the_worktree_and_skip_symlinks_to_the_outside() {
        let f = Fx::new();
        std::fs::create_dir(f.wt.join("inner")).unwrap();
        f.write("inner/file", "<<<<<<< marker\n");
        std::os::unix::fs::symlink(f.wt.join("inner"), f.wt.join("link")).unwrap();
        let paths = vec!["link/file".into()];
        assert!(finish_merge(&f.git, &f.d, &f.input, &f.input, "p", 1, &paths).await.unwrap().is_none());
        f.write("inner/file", "resolved\n");
        assert!(finish_merge(&f.git, &f.d, &f.input, &f.input, "p", 1, &paths).await.unwrap().is_some());
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("file"), "<<<<<<< outside\n").unwrap();
        std::fs::remove_file(f.wt.join("link")).unwrap();
        std::os::unix::fs::symlink(outside.path(), f.wt.join("link")).unwrap();
        assert!(finish_merge(&f.git, &f.d, &f.input, &f.input, "p", 1, &paths).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_conflict_directory_replaced_by_a_file_has_no_markers_at_the_old_path() {
        let f = Fx::new();
        f.write("a", "resolved as a file\n");
        assert!(finish_merge(&f.git, &f.d, &f.input, &f.input, "p", 1, &["a/file".into()]).await.unwrap().is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_looping_conflict_symlink_has_no_markers() {
        let f = Fx::new();
        std::os::unix::fs::symlink("cycle", f.wt.join("cycle")).unwrap();
        assert!(finish_merge(&f.git, &f.d, &f.input, &f.input, "p", 1, &["cycle/file".into()])
            .await
            .unwrap()
            .is_some());
    }

    #[tokio::test]
    async fn commit_all_refuses_a_detached_head() {
        let f = Fx::new();
        f.sh(&["checkout", "-q", "--detach"]);
        f.write("a.txt", "changed\n");
        let e = commit_all(&f.git, &f.d, "build", 1).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
        assert!(is_dirty(&f.git, &f.d).await.unwrap(), "nothing was committed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn commit_all_runs_no_hooks() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fx::new();
        let hooks = f.base.join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let marker = f.base.join("marker");
        for name in ["pre-commit", "post-commit", "reference-transaction", "commit-msg"] {
            let p = hooks.join(name);
            std::fs::write(&p, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        f.sh(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
        // 正对照：同样的 hook，普通的 `git commit` 会跑它
        f.write("probe.txt", "p\n");
        f.sh(&["add", "probe.txt"]);
        f.sh(&["commit", "-q", "-m", "probe"]);
        assert!(marker.exists(), "the hooks must fire on a plain commit, or this test proves nothing");
        std::fs::remove_file(&marker).unwrap();
        f.write("a.txt", "changed\n");
        let c = commit_all(&f.git, &f.d, "build", 1).await.unwrap();
        assert!(c.created);
        f.write("a.txt", "changed again\n");
        save_ref(&f.git, &f.d, 1, &c.sha).await.unwrap().unwrap();
        assert!(!marker.exists(), "a hook ran");
    }

    #[tokio::test]
    async fn commit_all_ignores_gpg_signing_config() {
        let f = Fx::new();
        f.sh(&["config", "commit.gpgSign", "true"]);
        f.sh(&["config", "gpg.program", "/nonexistent/gpg"]);
        f.write("a.txt", "changed\n");
        assert!(commit_all(&f.git, &f.d, "build", 1).await.unwrap().created);
    }

    #[tokio::test]
    async fn commit_all_without_an_identity_is_a_state_error_with_a_short_detail() {
        let mut f = Fx::new();
        f.env = env_with(&f.base, "[user]\n\tuseConfigOnly = true\n");
        f.git = Git::new(Arc::new(f.env.clone()));
        f.write("a.txt", "changed\n");
        let e = commit_all(&f.git, &f.d, "build", 1).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
        assert!(!e.detail.is_empty() && e.detail.len() <= DETAIL_MAX_BYTES, "{}", e.detail);
        assert!(!e.to_string().contains(&e.detail), "Display must not carry the detail");
    }

    #[tokio::test]
    async fn save_ref_of_a_dirty_tree_leaves_branch_worktree_and_index_alone() {
        let f = Fx::new();
        f.write("a.txt", "changed\n");
        f.write("staged.txt", "s\n");
        f.sh(&["add", "staged.txt"]);
        f.write("untracked.txt", "u\n");
        let before = f.state();
        let staged_before = f.sh(&["diff", "--cached", "--name-only"]);
        let saved = save_ref(&f.git, &f.d, 2, &f.input).await.unwrap().unwrap();
        assert_eq!(f.state(), before);
        assert_eq!(f.sh(&["diff", "--cached", "--name-only"]), staged_before);
        assert_eq!(f.sh(&["rev-parse", &run_ref(&f.run, 2)]), saved);
        assert_eq!(f.sh(&["rev-parse", &format!("{saved}^")]), f.input);
        for file in ["a.txt", "staged.txt", "untracked.txt"] {
            let want = std::fs::read_to_string(f.wt.join(file)).unwrap();
            assert_eq!(f.sh(&["show", &format!("{saved}:{file}")]), want.trim_end(), "{file}");
        }
        assert_eq!(
            f.sh(&["log", "-1", "--format=%an <%ae> %cn <%ce>", &saved]),
            "anycon <anycon@localhost> anycon <anycon@localhost>"
        );
        assert_eq!(
            f.sh(&["log", "-1", "--format=%B", &saved]).trim_end(),
            format!("anycon: saved #2\n\nRun: {}", f.run)
        );
    }

    #[tokio::test]
    async fn save_ref_of_a_clean_tree_with_a_moved_head_points_at_head() {
        let f = Fx::new();
        f.write("a.txt", "changed\n");
        let c = commit_all(&f.git, &f.d, "build", 1).await.unwrap();
        let saved = save_ref(&f.git, &f.d, 1, &f.input).await.unwrap();
        assert_eq!(saved.as_deref(), Some(c.sha.as_str()));
        assert_eq!(f.sh(&["rev-parse", &run_ref(&f.run, 1)]), c.sha);
    }

    #[tokio::test]
    async fn save_ref_of_a_clean_tree_at_the_input_saves_nothing() {
        let f = Fx::new();
        let name = run_ref(&f.run, 1);
        f.sh(&["update-ref", &name, &f.input]);
        assert_eq!(save_ref(&f.git, &f.d, 1, &f.input).await.unwrap(), None);
        assert_eq!(f.sh(&["rev-parse", &name]), f.input, "an existing ref stays");
    }

    #[tokio::test]
    async fn reset_to_restores_tracked_files_and_removes_untracked_but_keeps_ignored() {
        let f = Fx::new();
        f.write("a.txt", "changed\n");
        f.write("new.txt", "n\n");
        std::fs::create_dir(f.wt.join("dir")).unwrap();
        f.write("dir/n.txt", "n\n");
        f.write("keep.log", "ignored\n");
        reset_to(&f.git, &f.d, &f.input).await.unwrap();
        assert_eq!(std::fs::read_to_string(f.wt.join("a.txt")).unwrap(), "a\n");
        assert!(!f.wt.join("new.txt").exists() && !f.wt.join("dir").exists());
        assert!(f.wt.join("keep.log").exists());
        assert!(reset_to(&f.git, &f.d, "--hard").await.is_err());
    }

    #[tokio::test]
    async fn discard_saves_then_resets_and_is_idempotent() {
        let f = Fx::new();
        f.write("a.txt", "changed\n");
        let c = commit_all(&f.git, &f.d, "build", 1).await.unwrap();
        f.write("c.txt", "c\n");
        let saved = discard(&f.git, &f.d, 1, &f.input).await.unwrap().unwrap();
        assert_ne!(saved, c.sha, "the uncommitted work is saved on top of HEAD");
        assert_eq!(f.sh(&["rev-parse", &format!("{saved}^")]), c.sha);
        assert_eq!(head(&f.git, &f.d).await.unwrap(), f.input);
        assert!(!is_dirty(&f.git, &f.d).await.unwrap());
        assert_eq!(discard(&f.git, &f.d, 1, &f.input).await.unwrap(), None);
        assert_eq!(f.sh(&["rev-parse", &run_ref(&f.run, 1)]), saved, "the ref is kept");
    }

    #[tokio::test]
    async fn discard_does_not_reset_when_the_save_fails() {
        // 这个测试靠 files 引用后端（`.git/refs/...` 下的普通文件）造出失败
        let Some(f) = Fx::new_files() else {
            eprintln!("skipped: this git cannot create a repository with --ref-format=files");
            return;
        };
        // `refs/anycon/flows/<run>` 是个普通文件：`<run>/<seq>` 建不出来
        let flows = f.repo.join(".git/refs/anycon/flows");
        std::fs::create_dir_all(&flows).unwrap();
        std::fs::write(flows.join(&f.run), "x").unwrap();
        f.write("a.txt", "changed\n");
        f.write("new.txt", "n\n");
        let before = f.state();
        let e = discard(&f.git, &f.d, 1, &f.input).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
        assert_eq!(f.state(), before);
        assert_eq!(std::fs::read_to_string(f.wt.join("a.txt")).unwrap(), "changed\n");
    }

    #[tokio::test]
    async fn delete_run_refs_removes_one_runs_refs_only() {
        let f = Fx::new();
        let other = uuid::Uuid::new_v4().to_string();
        for (run, seq) in [(&f.run, 1), (&f.run, 2), (&other, 1)] {
            f.sh(&["update-ref", &run_ref(run, seq), &f.input]);
        }
        assert_eq!(delete_run_refs(&f.git, &f.repo, &f.run).await.unwrap(), 2);
        let left = f.sh(&["for-each-ref", "--format=%(refname)", "refs/anycon"]);
        assert_eq!(left, run_ref(&other, 1));
        assert_eq!(delete_run_refs(&f.git, &f.repo, &f.run).await.unwrap(), 0);
        // 不是规范 UUID：什么都不做
        assert_eq!(delete_run_refs(&f.git, &f.repo, "..").await.unwrap(), 0);
        assert_eq!(delete_run_refs(&f.git, &f.repo, "").await.unwrap(), 0);
        assert_eq!(f.sh(&["for-each-ref", "--format=%(refname)", "refs/anycon"]), run_ref(&other, 1));
    }

    /// 配置里的 hook（`hook.<名字>.command`）不受 `core.hooksPath` 和 `--no-verify` 管。
    #[cfg(unix)]
    #[tokio::test]
    async fn config_hooks_do_not_run() {
        let f = Fx::new();
        let marker = f.base.join("marker");
        for (name, event) in [("x", "post-commit"), ("y", "reference-transaction"), ("z", "prepare-commit-msg")] {
            f.sh(&["config", &format!("hook.{name}.command"), &format!("touch '{}'", marker.display())]);
            f.sh(&["config", &format!("hook.{name}.event"), event]);
        }
        // 正对照：普通的 `git commit` 会跑它们；这个 git 不支持配置式 hook 就跳过
        f.write("probe.txt", "p\n");
        f.sh(&["add", "probe.txt"]);
        f.sh(&["commit", "-q", "-m", "probe"]);
        if !marker.exists() {
            eprintln!("skipped: this git does not run config-based hooks");
            return;
        }
        std::fs::remove_file(&marker).unwrap();
        f.write("a.txt", "changed\n");
        let c = commit_all(&f.git, &f.d, "build", 1).await.unwrap();
        assert!(c.created);
        f.write("a.txt", "changed again\n");
        save_ref(&f.git, &f.d, 1, &c.sha).await.unwrap().unwrap();
        discard(&f.git, &f.d, 2, &f.input).await.unwrap();
        assert!(!marker.exists(), "a configured hook ran");
    }

    #[tokio::test]
    async fn save_ref_never_overwrites_an_earlier_save_of_the_same_step() {
        let f = Fx::new();
        let name = run_ref(&f.run, 1);
        f.write("a.txt", "first\n");
        let first = save_ref(&f.git, &f.d, 1, &f.input).await.unwrap().unwrap();
        // 同样的内容再存一次：引用不动
        assert_eq!(save_ref(&f.git, &f.d, 1, &f.input).await.unwrap(), Some(first.clone()));
        assert_eq!(f.sh(&["rev-parse", &name]), first);
        // 不一样的内容：旧的还能从引用到达
        f.write("b.txt", "second\n");
        let second = save_ref(&f.git, &f.d, 1, &f.input).await.unwrap().unwrap();
        assert_ne!(second, first);
        assert_eq!(f.sh(&["rev-parse", &name]), second);
        assert_eq!(f.sh(&["rev-parse", &format!("{second}^1")]), f.input);
        assert_eq!(f.sh(&["rev-parse", &format!("{second}^2")]), first);
        assert_eq!(f.sh(&["show", &format!("{first}:a.txt")]), "first");
    }

    #[tokio::test]
    async fn save_ref_fails_cleanly_when_the_ref_moved_underneath() {
        let f = Fx::new();
        let name = run_ref(&f.run, 1);
        f.write("a.txt", "first\n");
        let first = save_ref(&f.git, &f.d, 1, &f.input).await.unwrap().unwrap();
        // 在 `save_ref` 读到旧值之后、写之前，引用被挪走：用交换比较的语义验证（旧值对不上就失败）
        let other = f.sh(&["commit-tree", &format!("{}^{{tree}}", f.input), "-m", "other"]);
        let sc = Sc::of(&f.d);
        let e = mutate(&f.git, sc, &["update-ref", &name, &other, &f.input], &[], GIT_TIMEOUT).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
        assert_eq!(f.sh(&["rev-parse", &name]), first);
        // 引用不该存在却存在
        let e = mutate(&f.git, sc, &["update-ref", &name, &other, ""], &[], GIT_TIMEOUT).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
    }

    #[tokio::test]
    async fn save_ref_works_without_a_configured_identity() {
        let mut f = Fx::new();
        f.env = env_with(&f.base, "[user]\n\tuseConfigOnly = true\n");
        f.git = Git::new(Arc::new(f.env.clone()));
        f.write("a.txt", "changed\n");
        assert!(save_ref(&f.git, &f.d, 1, &f.input).await.unwrap().is_some());
    }

    /// 在 worktree 里加一个子模块 `sm` 并提交；返回新的 HEAD。
    fn add_submodule(f: &Fx) -> String {
        let sub = f.base.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        sh(&f.env, &sub, &["init", "-q", "-b", "main"]);
        std::fs::write(sub.join("s.txt"), "s\n").unwrap();
        sh(&f.env, &sub, &["add", "-A"]);
        sh(&f.env, &sub, &["commit", "-q", "-m", "sub"]);
        f.sh(&["-c", "protocol.file.allow=always", "submodule", "add", "-q", sub.to_str().unwrap(), "sm"]);
        f.sh(&["commit", "-q", "-m", "add submodule"]);
        f.sh(&["rev-parse", "HEAD"])
    }

    #[tokio::test]
    async fn commit_all_with_only_a_dirty_submodule_commits_nothing() {
        let f = Fx::new();
        let input = add_submodule(&f);
        std::fs::write(f.wt.join("sm/s.txt"), "changed inside\n").unwrap();
        assert!(!is_dirty(&f.git, &f.d).await.unwrap());
        let c = commit_all(&f.git, &f.d, "build", 1).await.unwrap();
        assert_eq!(c, Committed { sha: input, created: false });
    }

    #[tokio::test]
    async fn discard_stops_while_a_submodule_is_still_dirty() {
        let f = Fx::new();
        let input = add_submodule(&f);
        // 只有子模块里有改动：`discard` 也停下，由人去清理
        std::fs::write(f.wt.join("sm/s.txt"), "changed inside\n").unwrap();
        let e = discard(&f.git, &f.d, 1, &input).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
        assert!(e.detail.contains("still has changes"), "{}", e.detail);
        // 加上自己的改动：改动照样存下，之后仍然因为子模块停下
        f.write("a.txt", "changed\n");
        let e = discard(&f.git, &f.d, 2, &input).await.unwrap_err();
        assert!(e.detail.contains("still has changes"), "{}", e.detail);
        assert_eq!(f.sh(&["show", &format!("{}:a.txt", run_ref(&f.run, 2))]), "changed");
    }

    #[tokio::test]
    async fn commit_all_with_a_staged_then_reverted_file_commits_nothing() {
        let f = Fx::new();
        f.write("temp.txt", "t\n");
        f.sh(&["add", "temp.txt"]);
        std::fs::remove_file(f.wt.join("temp.txt")).unwrap();
        assert!(is_dirty(&f.git, &f.d).await.unwrap());
        let c = commit_all(&f.git, &f.d, "build", 1).await.unwrap();
        assert_eq!(c, Committed { sha: f.input.clone(), created: false });
        assert!(!is_dirty(&f.git, &f.d).await.unwrap());
    }

    #[tokio::test]
    async fn discard_fails_while_an_untracked_nested_repo_remains() {
        let f = Fx::new();
        let nested = f.wt.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        sh(&f.env, &nested, &["init", "-q", "-b", "main"]);
        std::fs::write(nested.join("n.txt"), "n\n").unwrap();
        sh(&f.env, &nested, &["add", "-A"]);
        sh(&f.env, &nested, &["commit", "-q", "-m", "nested"]);
        let e = discard(&f.git, &f.d, 1, &f.input).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
        assert!(e.detail.contains("still has changes"), "{}", e.detail);
        assert!(nested.exists());
    }

    #[tokio::test]
    async fn reset_to_works_when_a_file_is_named_like_the_commit() {
        let f = Fx::new();
        f.write(&f.input, "confusing\n");
        f.write("a.txt", "changed\n");
        reset_to(&f.git, &f.d, &f.input).await.unwrap();
        assert_eq!(std::fs::read_to_string(f.wt.join("a.txt")).unwrap(), "a\n");
        assert!(!f.wt.join(&f.input).exists());
    }

    #[tokio::test]
    async fn check_state_rejects_unresolved_conflicts_without_merge_head() {
        let f = Fx::new();
        f.write("a.txt", "stashed\n");
        f.sh(&["stash", "push", "-q"]);
        f.write("a.txt", "committed\n");
        f.sh(&["commit", "-qam", "other change"]);
        let out = Command::new("git").args(["stash", "pop"]).current_dir(&f.wt).envs(&f.env).output().unwrap();
        assert!(!out.status.success(), "the pop must conflict");
        assert!(!PathBuf::from(f.sh(&["rev-parse", "--absolute-git-dir"])).join("MERGE_HEAD").exists());
        let e = check_state(&f.git, &f.d).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
        assert!(commit_all(&f.git, &f.d, "build", 1).await.is_err());
    }

    #[tokio::test]
    async fn error_details_carry_no_local_paths() {
        let f = Fx::new();
        let git_dir = f.sh(&["rev-parse", "--absolute-git-dir"]);
        std::fs::write(PathBuf::from(&git_dir).join("index.lock"), "").unwrap();
        f.write("a.txt", "changed\n");
        let e = commit_all(&f.git, &f.d, "build", 1).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
        let base = f.base.to_string_lossy();
        assert!(!e.detail.contains(base.as_ref()), "{}", e.detail);
        assert!(e.detail.contains("<git-dir>"), "{}", e.detail);
    }

    /// `save_ref` 读了旧引用之后、写之前，引用被别人挪走的测试用的钩子：（运行 id，要写进引用的提交）。
    static RACE: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

    pub(super) async fn race_before_update(git: &Git, sc: Sc<'_>, run_id: &str, name: &str) {
        let target = {
            let mut race = RACE.lock().unwrap();
            race.iter().position(|(r, _)| r == run_id).map(|i| race.remove(i).1)
        };
        if let Some(sha) = target {
            mutate(git, sc, &["update-ref", name, &sha], &[], GIT_TIMEOUT).await.unwrap();
        }
    }

    #[tokio::test]
    async fn save_ref_fails_when_the_ref_moves_between_the_read_and_the_write() {
        let f = Fx::new();
        let name = run_ref(&f.run, 1);
        f.write("a.txt", "first\n");
        let first = save_ref(&f.git, &f.d, 1, &f.input).await.unwrap().unwrap();
        let other = f.sh(&["commit-tree", &format!("{}^{{tree}}", f.input), "-m", "other"]);
        f.write("b.txt", "second\n");
        RACE.lock().unwrap().push((f.run.clone(), other.clone()));
        let e = save_ref(&f.git, &f.d, 1, &f.input).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
        assert_eq!(f.sh(&["rev-parse", &name]), other, "the other writer's value is not overwritten");
        assert_ne!(other, first);
        // 引用不存在时同理：别人先建了它
        let name2 = run_ref(&f.run, 2);
        RACE.lock().unwrap().push((f.run.clone(), other.clone()));
        f.write("c.txt", "third\n");
        assert!(save_ref(&f.git, &f.d, 2, &f.input).await.is_err());
        assert_eq!(f.sh(&["rev-parse", &name2]), other);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn commit_all_sees_a_binary_change_a_textconv_driver_would_hide() {
        let f = Fx::new();
        f.write(".gitattributes", "*.bin diff=meta\n");
        f.write("a.bin", "one\n");
        f.sh(&["add", "-A"]);
        f.sh(&["commit", "-q", "-m", "bin"]);
        f.sh(&["config", "diff.meta.textconv", "echo constant #"]);
        f.write("a.bin", "two\n");
        let c = commit_all(&f.git, &f.d, "build", 1).await.unwrap();
        assert!(c.created);
        assert!(!is_dirty(&f.git, &f.d).await.unwrap());
        assert_eq!(f.sh(&["show", "HEAD:a.bin"]), "two");
    }

    #[tokio::test]
    async fn commit_all_works_with_a_file_named_head() {
        let f = Fx::new();
        f.write("HEAD", "x\n");
        let c = commit_all(&f.git, &f.d, "build", 1).await.unwrap();
        assert!(c.created);
        assert_eq!(f.sh(&["show", "HEAD:HEAD"]), "x");
    }

    #[tokio::test]
    async fn discard_saves_edits_to_assume_unchanged_files() {
        let f = Fx::new();
        f.sh(&["update-index", "--assume-unchanged", "a.txt"]);
        f.write("a.txt", "edited behind git's back\n");
        f.write("b.txt", "b\n");
        let saved = discard(&f.git, &f.d, 1, &f.input).await.unwrap().unwrap();
        assert_eq!(f.sh(&["show", &format!("{saved}:a.txt")]), "edited behind git's back");
        assert_eq!(f.sh(&["show", &format!("{saved}:b.txt")]), "b");
        assert_eq!(std::fs::read_to_string(f.wt.join("a.txt")).unwrap(), "a\n");
    }

    fn set_mtime(path: &Path, t: std::time::SystemTime) {
        std::fs::File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn copy_index_keeps_the_modification_time() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        std::fs::write(&src, b"index bytes").unwrap();
        let past = std::time::SystemTime::now() - Duration::from_secs(3600);
        set_mtime(&src, past);
        copy_index(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"index bytes");
        assert_eq!(std::fs::metadata(&dst).unwrap().modified().unwrap(), past);
    }

    /// 索引和文件的修改时间相同（racy）、大小也不变的改动照样要存下来。没法在测试里造出「ctime 也在同一秒」的确定情形，
    /// 所以这里只验证端到端的结果；确定的部分由 `copy_index_keeps_the_modification_time` 守着。
    #[tokio::test]
    async fn save_ref_captures_a_same_size_edit_made_right_after_staging() {
        let f = Fx::new();
        f.write("f.txt", "a\n");
        f.sh(&["add", "f.txt"]);
        let index = f.wt.join(f.sh(&["rev-parse", "--git-path", "index"]));
        let t = std::time::SystemTime::now() - Duration::from_secs(5);
        set_mtime(&f.wt.join("f.txt"), t);
        set_mtime(&index, t);
        f.write("f.txt", "b\n");
        set_mtime(&f.wt.join("f.txt"), t);
        let saved = save_ref(&f.git, &f.d, 1, &f.input).await.unwrap().unwrap();
        assert_eq!(f.sh(&["show", &format!("{saved}:f.txt")]), "b");
    }

    #[tokio::test]
    async fn a_hook_with_a_name_that_is_not_utf8_stops_the_commit() {
        let f = Fx::new();
        let config = f.repo.join(".git/config");
        let mut text = std::fs::read(&config).unwrap();
        text.extend_from_slice(b"[hook \"x\xff\"]\n\tcommand = true\n\tevent = post-commit\n");
        std::fs::write(&config, text).unwrap();
        f.write("a.txt", "changed\n");
        let e = commit_all(&f.git, &f.d, "build", 1).await.unwrap_err();
        assert_eq!(e.kind, RunGitErrorKind::State);
        assert!(is_dirty(&f.git, &f.d).await.unwrap(), "nothing was committed");
    }

    #[tokio::test]
    async fn error_details_hide_a_git_dir_outside_the_project() {
        let f = Fx::new();
        let git_dir = f.sh(&["rev-parse", "--absolute-git-dir"]);
        std::fs::write(PathBuf::from(&git_dir).join("index.lock"), "").unwrap();
        f.write("a.txt", "changed\n");
        // 项目目录指向别处：仓库的 `.git` 不在它下面
        let d = RunDir { project_dir: f.base.join("elsewhere"), ..f.d.clone() };
        let e = commit_all(&f.git, &d, "build", 1).await.unwrap_err();
        let repo = f.repo.to_string_lossy();
        assert!(!e.detail.contains(repo.as_ref()), "{}", e.detail);
        assert!(e.detail.contains("<git-dir>"), "{}", e.detail);
    }
}
