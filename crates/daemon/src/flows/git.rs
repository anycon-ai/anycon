//! 运行在自己的 worktree 里做的 git 操作（docs/spec/daemon.md § 28.8「提交」「存成引用」「失败和重来」，§ 28.10 `git_state`）。
//!
//! 纯 git：不取锁、不读写库、不碰会话，也不知道执行和运行的状态。调用方（执行器，[`super::exec`]）负责：
//! - 不在清单锁（`todo_lock`）或任何会话锁里调用：下面的命令最长要跑 60 秒；
//! - 动工作区的操作（[`commit_all`]、[`save_ref`]、[`reset_to`]、[`discard`]）之前，agent 进程已经收掉
//!   （`Sessions::retire_agent` 得到 `Retired`，或者 agent 不能续接），并且已经用 `Sessions::wt_begin_git(cell, WtBusy::Committing)`
//!   占住了 worktree；做完用 `Sessions::wt_end_git` 放开；
//! - 每次收尾先 [`open`]（复核目录），所有操作只接受它返回的 [`RunDir`]：被换掉的目录里不跑任何 git。
//!
//! 会改东西的命令（`add`、`commit`、`commit-tree`、`update-ref`、`reset`、`clean`）都带
//! `-c core.hooksPath=<这次调用新建的空目录>`、`-c gc.auto=0`、`-c maintenance.auto=false`：
//! [`crate::gitops::Git`] 已经给每条命令加了 `core.hooksPath=/dev/null`，这里再给一个在所有平台上都可靠的空目录
//! （`--no-verify` 挡不住 `post-commit`、`reference-transaction` 这类 hook），也不让 `commit` 在后台留下 `git gc`。
//! 空目录用 `tempfile::tempdir()` 现建现删，不用 `/tmp` 下固定的路径（别的本机用户能往那里放 hook）。
//!
//! 错误只有两类（[`RunGitErrorKind`]）：`Worktree` → 运行暂停 `worktree`；`State` → 运行暂停 `git_state`。
//! [`RunGitError::detail`] 可能带 git 的 stderr 尾部（用户内容，§ 28.13）：只进 `pause.detail`，不进日志、不进审计；
//! 日志只记 `kind`。所以 [`RunGitError`] 的 `Display` 只有种类，不含 `detail`。

use std::path::{Path, PathBuf};
use std::time::Duration;

use anycon_protocol::FlowPauseReason;

use crate::gitops::Git;
use crate::store::WorktreeRow;
use crate::workspace::Workspace;

/// `add -A` 和 `commit` 各自的超时（§ 28.8「提交」）。
pub const COMMIT_TIMEOUT: Duration = Duration::from_secs(60);
/// 其余命令（`rev-parse`、`status`、`write-tree`、`commit-tree`、`update-ref`、`reset`、`clean`、`for-each-ref`）的超时。
/// `reset --hard` / `clean -fd` 在大仓库里也可能慢，和提交用同一个上限。
pub const GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// `pause.detail` 里 git 输出的上限（§ 28.8：stderr 的末尾，≤ 2 KiB）。
pub const DETAIL_MAX_BYTES: usize = 2048;
/// 存下来的引用在这下面：`refs/anycon/flows/<运行 id>/<seq>`（§ 28.8「存成引用」）。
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
/// - `row.run_id` 为空（不是运行的 worktree）、项目不在了 → `Worktree`；
/// - [`crate::worktree::verify_full`] 不是 `Ok`（目录不在、路径上有符号链接、记录没建成过、`.git` 指针对不上）→ `Worktree`，
///   `detail` 是固定的英文说明（不带路径）；
/// - 否则返回 `RunDir`。
///
/// 同步函数：只做 `lstat` 和读 `.git` 指针文件，不跑 git。调用方不持锁（文件系统操作不在锁里做）。`row` 取自 `WtCell::row()`。
pub fn open(workspace: &Workspace, row: &WorktreeRow) -> Result<RunDir, RunGitError> {
    let _ = (workspace, row);
    todo!("writer A")
}

/// 运行分支此刻的提交（`rev-parse --verify HEAD^{commit}`）。还没有提交、git 失败 → `State`。只读，不要求占 `Committing`。
pub async fn head(git: &Git, d: &RunDir) -> Result<String, RunGitError> {
    let _ = (git, d);
    todo!("writer A")
}

/// 动工作区之前先看状态（§ 28.8「提交」第 1 步）：HEAD 是 `refs/heads/<branch>` 这个符号引用（不是游离的 HEAD、不是别的分支），
/// 并且没有停在中途的合并、rebase（`rebase-merge` / `rebase-apply`）、cherry-pick、revert（看 `git rev-parse --git-path` 给出的
/// `MERGE_HEAD`、`CHERRY_PICK_HEAD`、`REVERT_HEAD` 和两个 rebase 目录在不在）。不满足 → `State`，`detail` 是固定的英文说明。
/// 只读。
pub async fn check_state(git: &Git, d: &RunDir) -> Result<(), RunGitError> {
    let _ = (git, d);
    todo!("writer A")
}

/// 工作区有没有没提交的改动（已跟踪文件的改动、暂存区、没被忽略的未跟踪文件；`status --porcelain -z --untracked-files=all`）。
/// 被忽略的文件不算。只读。
pub async fn is_dirty(git: &Git, d: &RunDir) -> Result<bool, RunGitError> {
    let _ = (git, d);
    todo!("writer A")
}

/// `changes = keep` 的提交（§ 28.8「提交」第 2 步）：先 [`check_state`]；有改动就 `add -A` 再
/// `commit --no-verify --no-gpg-sign`，提交信息第一行 `anycon: <node> #<seq>`，空一行，正文一行 `Run: <运行 id>`（不含标题、流程名）；
/// 作者和提交者用仓库自己的配置（没配 `user.email` 时提交失败 → `State`，`detail` 是 stderr 尾部）。`add` 和 `commit` 各自
/// [`COMMIT_TIMEOUT`]，超时 → `State`。没有改动就不提交，`created = false`。
///
/// 幂等：上一次已经提交过（之后崩溃、还没把执行记成 `ok`）时工作区是干净的，再调一次得到同一个 `sha`。
/// 调用方占着 `Committing`、agent 进程已经收掉。
pub async fn commit_all(git: &Git, d: &RunDir, node: &str, seq: u64) -> Result<Committed, RunGitError> {
    let _ = (git, d, node, seq);
    todo!("writer A")
}

/// 存成引用（§ 28.8「存成引用」）：把此刻的状态记在 [`run_ref`]`(run, seq)` 上，不动分支、不动工作区、不动真正的暂存区。
///
/// - 工作区有改动：用一个临时的 `GIT_INDEX_FILE`（`tempfile` 建在系统临时目录里，用完删掉），`read-tree HEAD`、`add -A`、
///   `write-tree`，再 `commit-tree <tree> -p HEAD --no-gpg-sign`，作者和提交者用固定身份 [`SAVE_IDENTITY_NAME`] /
///   [`SAVE_IDENTITY_EMAIL`]（环境变量 `GIT_AUTHOR_*` / `GIT_COMMITTER_*`），提交信息 `anycon: saved #<seq>` 加正文 `Run: <运行 id>`；
///   最后 `update-ref` 指向这个提交。
/// - 工作区干净但 HEAD 不是 `input_sha`（这一步自己提交过）：`update-ref` 指向 HEAD。
/// - 工作区干净、HEAD 就是 `input_sha`：什么都不存，返回 `None`（已有的同名引用保持不变：上一次崩溃之前存过的仍然有效）。
///
/// 返回存下的提交。任何一步失败 → `State`。不先做 [`check_state`]：调用方用 [`discard`]，它负责顺序。
pub async fn save_ref(git: &Git, d: &RunDir, seq: u64, input_sha: &str) -> Result<Option<String>, RunGitError> {
    let _ = (git, d, seq, input_sha);
    todo!("writer A")
}

/// 把分支和工作区恢复到 `sha`：`reset --hard <sha>`，再 `clean -fd`（不带 `-x`：被忽略的文件留着）。失败 → `State`。
/// 不检查、不存：只应在 [`save_ref`] 成功之后调用（[`discard`] 保证这一点）。
pub async fn reset_to(git: &Git, d: &RunDir, sha: &str) -> Result<(), RunGitError> {
    let _ = (git, d, sha);
    todo!("writer A")
}

/// 丢弃一条执行的改动（§ 28.8「提交」第 3 步 `changes = discard`，以及「失败和重来」里重来之前的恢复）：
/// [`check_state`] → 工作区有改动、或者 HEAD 不是 `input_sha` 时 [`save_ref`]`(seq)` → [`reset_to`]`(input_sha)`。
/// 存不成就不恢复（宁可停下，不丢改动），返回 `State`。已经是 `input_sha` 且干净时什么都不做。
///
/// 返回存下的提交（没存为 `None`）。之后分支上的提交就是 `input_sha`（执行的 `output_sha`）。幂等：恢复完成之后再调一次什么都不做。
/// `seq` 是被丢弃的那条执行（重来时是失败的那条，不是新建的那条）。
pub async fn discard(git: &Git, d: &RunDir, seq: u64, input_sha: &str) -> Result<Option<String>, RunGitError> {
    let _ = (git, d, seq, input_sha);
    todo!("writer A")
}

/// 删掉一次运行存下的所有引用（`refs/anycon/flows/<运行 id>/` 下的全部，§ 28.8「存成引用」）：`for-each-ref` 列出来，
/// 逐条 `update-ref -d`（[`Git`] 不接 stdin，不用 `--stdin`）。在项目目录（主仓库）里跑：worktree 目录这时可能已经删掉了。
/// 返回删掉了几条。
///
/// 由 `workspace.remove_worktree` 移除运行的 worktree 时调用（`sessions/wt.rs` 的 `remove_worktree_inner`，磁盘上的移除成功之后），
/// 尽力而为：失败只记一条不带输出的警告，不让移除失败。`run_id` 必须是小写带连字符的 UUID（`flow.start` 校验过），
/// 不是就什么都不做、返回 0，免得拼出一个指向别处的前缀。
pub async fn delete_run_refs(git: &Git, project_dir: &Path, run_id: &str) -> Result<usize, RunGitError> {
    let _ = (git, project_dir, run_id);
    todo!("writer A")
}
