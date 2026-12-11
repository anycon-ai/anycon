//! 运行的 worktree 上的 git 辅助（docs/spec/daemon.md § 30.8、§ 30.10）：真实的 `ensure_run_worktree`、真实 `git`，不联网。
//! 逐条命令的行为在 `flows/git.rs` 的单元测试里；这里测和 worktree 记录、目录复核、移除相关的部分。

mod common;

use anycon_daemon::flows::git::{open, run_ref, RunGitErrorKind};
use anycon_daemon::flows::worktree::ensure_run_worktree;
use anycon_protocol::*;
use common::wt::*;
use serde_json::{json, Value};

const BUILTIN: &str = "builtin:plan-build-review";

fn roles_ok() -> Value {
    json!({ "planner": { "no_push": false }, "coder": { "no_push": false }, "reviewer": { "no_push": false } })
}

async fn start_run(f: &Fx) -> String {
    let mut c = f.td.local_cli_client();
    let todo: Todo = c
        .call(
            &f.td,
            methods::TODO_ADD,
            json!({ "id": uuid::Uuid::new_v4().to_string(), "title": "item", "project": "proj" }),
        )
        .await
        .unwrap();
    let p = json!({ "todo_id": todo.id, "flow_id": BUILTIN, "roles": roles_ok() });
    let r: FlowStartResult = c.call(&f.td, methods::FLOW_START, p).await.unwrap();
    r.run.id
}

async fn finish_run(f: &Fx, run: &str) {
    sqlx::query("UPDATE flow_runs SET status = 'done' WHERE id = ?")
        .bind(run)
        .execute(f.td.ctx.store.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn open_accepts_a_real_run_worktree() {
    let f = Fx::quiet().await;
    let run = start_run(&f).await;
    let row = ensure_run_worktree(&f.td.ctx, &run).await.unwrap().row();
    let d = open(&f.td.ctx.workspace, &row).unwrap();
    assert_eq!(d.run_id(), run);
    assert_eq!(d.branch(), row.branch);
    assert_eq!(d.path(), f.repo.join(&row.rel_path));
    assert_eq!(d.project_dir(), f.repo);
    f.td.shutdown().await;
}

#[tokio::test]
async fn open_rejects_a_row_that_is_not_a_run_worktree() {
    let f = Fx::quiet().await;
    let run = start_run(&f).await;
    let mut row = ensure_run_worktree(&f.td.ctx, &run).await.unwrap().row();
    row.run_id = None;
    let e = open(&f.td.ctx.workspace, &row).unwrap_err();
    assert_eq!(e.kind, RunGitErrorKind::Worktree);
    assert_eq!(e.kind.pause_reason(), FlowPauseReason::Worktree);
    f.td.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn open_rejects_a_missing_replaced_or_repointed_directory() {
    let f = Fx::quiet().await;
    let run = start_run(&f).await;
    let row = ensure_run_worktree(&f.td.ctx, &run).await.unwrap().row();
    // 运行结束了：之后接上调度器，它也不会在这个测试中途去重建 worktree（`open` 不看运行的状态）
    finish_run(&f, &run).await;
    let dir = f.repo.join(&row.rel_path);

    // `.git` 指针被改
    let pointer = dir.join(".git");
    let original = std::fs::read_to_string(&pointer).unwrap();
    std::fs::write(&pointer, "gitdir: /somewhere/else\n").unwrap();
    let e = open(&f.td.ctx.workspace, &row).unwrap_err();
    assert_eq!(e.kind, RunGitErrorKind::Worktree);
    assert!(!e.detail.contains(f.repo.to_str().unwrap()), "no paths in the detail: {}", e.detail);
    std::fs::write(&pointer, original).unwrap();
    open(&f.td.ctx.workspace, &row).unwrap();

    // 换成符号链接
    let moved = f.repo.join("moved-away");
    std::fs::rename(&dir, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &dir).unwrap();
    let e = open(&f.td.ctx.workspace, &row).unwrap_err();
    assert_eq!(e.kind, RunGitErrorKind::Worktree);
    std::fs::remove_file(&dir).unwrap();

    // 不在了
    let e = open(&f.td.ctx.workspace, &row).unwrap_err();
    assert_eq!(e.kind, RunGitErrorKind::Worktree);
    std::fs::rename(&moved, &dir).unwrap();
    open(&f.td.ctx.workspace, &row).unwrap();
    f.td.shutdown().await;
}

#[tokio::test]
async fn removing_a_finished_runs_worktree_deletes_its_saved_refs_only() {
    let mut f = Fx::quiet().await;
    let run = start_run(&f).await;
    let row = ensure_run_worktree(&f.td.ctx, &run).await.unwrap().row();
    let head = f.td.git(&f.repo, &["rev-parse", "HEAD"]);
    let other = uuid::Uuid::new_v4().to_string();
    for (r, seq) in [(&run, 1), (&run, 2), (&other, 1)] {
        f.td.git(&f.repo, &["update-ref", &run_ref(r, seq), &head]);
    }
    finish_run(&f, &run).await;
    f.call::<Empty>(methods::WORKSPACE_REMOVE_WORKTREE, json!({ "id": row.id, "force": true })).await.unwrap();
    assert!(!f.repo.join(&row.rel_path).exists());
    let left = f.td.git(&f.repo, &["for-each-ref", "--format=%(refname)", "refs/anycon"]);
    assert_eq!(left, run_ref(&other, 1));
    f.td.shutdown().await;
}
