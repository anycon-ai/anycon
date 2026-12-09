//! 每个 worktree 一份的共享状态：`worktrees` 表那一行的内存副本，加上正在进行的 worktree 操作（git 忙标记）。
//!
//! 会话通过 [`WtCells`] 注册表按 worktree id 取到同一个 [`WtCell`]，所以指向同一行的几个会话看到同一份状态：
//! 目录丢了，所有会话的摘要都是 `missing`；一个会话在同步 base，别的会话的 `send` 也被挡住。
//! 普通会话各有各的 worktree 行，每个行只有一个会话持有它，行为和「每个会话自己一份」完全一样。
//!
//! **锁**：[`WtCell`] 里的 `std::sync::Mutex` 是叶子锁——只在临界区里拷出 / 改写一行，不跨 `.await`，
//! 持有期间不取任何别的锁。会话锁 → 叶子锁是唯一允许的顺序。注册表的锁同样是叶子锁，且不会和某个 cell 的锁嵌套。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use crate::store::WorktreeRow;

use super::WtBusy;

/// 注册表里的死条目累积到这个数量就顺手清一遍，避免 map 无限增长。
const PRUNE_THRESHOLD: usize = 64;

struct WtInner {
    row: WorktreeRow,
    busy: Option<WtBusy>,
}

/// 一个 worktree 的共享状态。
pub struct WtCell {
    id: String,
    inner: Mutex<WtInner>,
}

impl WtCell {
    fn new(row: WorktreeRow) -> Self {
        Self { id: row.id.clone(), inner: Mutex::new(WtInner { row, busy: None }) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WtInner> {
        // 临界区里没有会 panic 的代码；万一中毒，状态仍然是完整的，继续用
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// worktree id（创建后不变）。
    pub fn id(&self) -> &str {
        &self.id
    }

    /// 当前这一行的拷贝。
    pub fn row(&self) -> WorktreeRow {
        self.lock().row.clone()
    }

    /// 在叶子锁里读这一行；`f` 必须很短，且不能取别的锁。
    pub(crate) fn read<R>(&self, f: impl FnOnce(&WorktreeRow) -> R) -> R {
        f(&self.lock().row)
    }

    /// 项目改名之后：项目名和位置一起改（先写库、再对到内存里的字段）。返回改完的行（调用方拿它写库）。
    pub(crate) fn set_location(&self, project: &str, project_loc: Option<String>) -> WorktreeRow {
        let mut g = self.lock();
        g.row.project = project.to_string();
        g.row.project_loc = project_loc;
        g.row.clone()
    }

    /// 重新关联项目之后：只改项目名（目录没动，位置不变）。
    pub(crate) fn set_project(&self, project: &str) -> WorktreeRow {
        let mut g = self.lock();
        g.row.project = project.to_string();
        g.row.clone()
    }

    /// 位置只是身份信息要重新记（整个根搬了盘）：只改项目位置。
    pub(crate) fn set_project_loc(&self, project_loc: Option<String>) -> WorktreeRow {
        let mut g = self.lock();
        g.row.project_loc = project_loc;
        g.row.clone()
    }

    /// 在同一个临界区里读行、读写忙标记：「看状态再占用」必须是一次操作，否则共享同一个 worktree 的两个会话可以同时占到。
    /// `f` 必须很短，且不能取别的锁。
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut WorktreeRow, &mut Option<WtBusy>) -> R) -> R {
        let mut g = self.lock();
        let WtInner { row, busy } = &mut *g;
        f(row, busy)
    }

    /// 正在进行的 worktree 操作。
    pub(crate) fn busy(&self) -> Option<WtBusy> {
        self.lock().busy
    }

    /// 没有人占着时占上 `kind`；已经有人占着就返回占着的那一个，标记不变。
    pub(crate) fn try_claim(&self, kind: WtBusy) -> Result<(), WtBusy> {
        claim(&mut self.lock().busy, kind)
    }

    /// 只有标记正好是 `kind` 时才放开（别人占着的标记不会被误清）；返回是否放开了。
    pub(crate) fn release(&self, kind: WtBusy) -> bool {
        release(&mut self.lock().busy, kind)
    }
}

/// 占着一个忙标记的守卫：future 被丢掉（请求被取消）时放开标记，免得它一直占着。
/// 正常结束时由调用方在改状态的同一个临界区里放开标记，再 [`WtClaim::disarm`]。
pub(crate) struct WtClaim {
    cell: Arc<WtCell>,
    kind: WtBusy,
    held: bool,
}

impl WtClaim {
    /// 占 `kind`；已经有人占着返回占着的那一个。
    pub(crate) fn try_new(cell: &Arc<WtCell>, kind: WtBusy) -> Result<Self, WtBusy> {
        cell.try_claim(kind)?;
        Ok(Self { cell: cell.clone(), kind, held: true })
    }

    /// 标记已经占上了（在 [`WtCell::with`] 的临界区里占的）：接过来，由守卫负责放。
    pub(crate) fn adopt(cell: &Arc<WtCell>, kind: WtBusy) -> Self {
        Self { cell: cell.clone(), kind, held: true }
    }

    pub(crate) fn disarm(&mut self) {
        self.held = false;
    }
}

impl Drop for WtClaim {
    fn drop(&mut self) {
        if self.held {
            self.cell.release(self.kind);
        }
    }
}

/// 忙标记的占用：`None` 才能占，否则返回现在的占用者。
pub(crate) fn claim(slot: &mut Option<WtBusy>, kind: WtBusy) -> Result<(), WtBusy> {
    match *slot {
        Some(held) => Err(held),
        None => {
            *slot = Some(kind);
            Ok(())
        }
    }
}

/// 忙标记的释放：只清自己的那一种。
pub(crate) fn release(slot: &mut Option<WtBusy>, kind: WtBusy) -> bool {
    if *slot == Some(kind) {
        *slot = None;
        true
    } else {
        false
    }
}

/// 按 worktree id 索引的注册表，只持弱引用：没有会话再持有某个 worktree 的状态对象时它就自然消失。
#[derive(Default)]
pub(crate) struct WtCells(Mutex<HashMap<String, Weak<WtCell>>>);

impl WtCells {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Weak<WtCell>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 取这个 worktree 的状态对象：已有活着的就用它（`row` 被丢弃，内存里的状态比库里读出来的新），
    /// 没有（或者已经死了）就用 `row` 新建一个。
    pub(crate) fn get_or_insert(&self, row: WorktreeRow) -> Arc<WtCell> {
        let mut map = self.lock();
        if let Some(cell) = map.get(&row.id).and_then(Weak::upgrade) {
            return cell;
        }
        if map.len() >= PRUNE_THRESHOLD {
            map.retain(|_, w| w.strong_count() > 0);
        }
        let cell = Arc::new(WtCell::new(row));
        map.insert(cell.id.clone(), Arc::downgrade(&cell));
        cell
    }

    /// 活着的状态对象。
    pub(crate) fn get(&self, id: &str) -> Option<Arc<WtCell>> {
        self.lock().get(id).and_then(Weak::upgrade)
    }

    /// 所有活着的状态对象；顺手清掉死条目。
    pub(crate) fn live(&self) -> Vec<Arc<WtCell>> {
        let mut map = self.lock();
        let mut out = Vec::with_capacity(map.len());
        map.retain(|_, w| match w.upgrade() {
            Some(cell) => {
                out.push(cell);
                true
            }
            None => false,
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anycon_protocol::WorktreeState;

    fn row(id: &str, branch: &str) -> WorktreeRow {
        WorktreeRow {
            run_id: None,
            id: id.into(),
            project_loc: None,
            project: "p".into(),
            rel_path: format!(".anycon/worktrees/{id}"),
            branch: branch.into(),
            base: "refs/heads/main".into(),
            base_display: "main".into(),
            base_sha: "0".repeat(40),
            start_sha: None,
            session_id: None,
            state: WorktreeState::Active,
            identity: None,
            git_pointer: None,
            created_ms: 0,
        }
    }

    #[test]
    fn same_id_gives_same_object_while_alive() {
        let cells = WtCells::default();
        let a = cells.get_or_insert(row("w1", "one"));
        let b = cells.get_or_insert(row("w1", "ignored"));
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(b.row().branch, "one");
        assert!(Arc::ptr_eq(&a, &cells.get("w1").unwrap()));
        let c = cells.get_or_insert(row("w2", "two"));
        assert!(!Arc::ptr_eq(&a, &c));
    }

    #[test]
    fn dropped_object_is_replaced_with_the_new_row() {
        let cells = WtCells::default();
        let a = cells.get_or_insert(row("w1", "old"));
        a.with(|r, _| r.branch = "changed".into());
        drop(a);
        assert!(cells.get("w1").is_none());
        let b = cells.get_or_insert(row("w1", "new"));
        assert_eq!(b.row().branch, "new");
    }

    #[test]
    fn update_is_visible_through_every_clone() {
        let cells = WtCells::default();
        let a = cells.get_or_insert(row("w1", "x"));
        let b = cells.get_or_insert(row("w1", "x"));
        let copy = a.with(|r, _| {
            r.state = WorktreeState::Missing;
            r.clone()
        });
        assert_eq!(copy.state, WorktreeState::Missing);
        assert_eq!(b.read(|r| r.state), WorktreeState::Missing);
        a.try_claim(WtBusy::Syncing).unwrap();
        assert_eq!(b.busy(), Some(WtBusy::Syncing));
        assert!(b.release(WtBusy::Syncing));
        assert_eq!(a.busy(), None);
        b.set_location("other", Some("folder:other".into()));
        assert_eq!(a.row().project, "other");
        assert_eq!(a.row().state, WorktreeState::Missing, "moving the location leaves the state alone");
    }

    #[test]
    fn claim_is_exclusive_and_release_only_clears_its_own_kind() {
        let cells = WtCells::default();
        let a = cells.get_or_insert(row("w1", "x"));
        let b = cells.get_or_insert(row("w1", "x"));
        assert_eq!(a.try_claim(WtBusy::Syncing), Ok(()));
        assert_eq!(b.try_claim(WtBusy::Archiving), Err(WtBusy::Syncing));
        assert_eq!(a.busy(), Some(WtBusy::Syncing));
        // B 没占到，它的 release 不能清掉 A 的标记
        assert!(!b.release(WtBusy::Archiving));
        assert_eq!(a.busy(), Some(WtBusy::Syncing));
        assert!(a.release(WtBusy::Syncing));
        assert_eq!(b.try_claim(WtBusy::Archiving), Ok(()));
        assert!(!a.release(WtBusy::Syncing), "A's release must not clear the flag B holds");
        assert_eq!(b.busy(), Some(WtBusy::Archiving));
    }

    #[test]
    fn with_reads_and_claims_in_one_critical_section() {
        let cells = WtCells::default();
        let a = cells.get_or_insert(row("w1", "x"));
        let got = a.with(|r, busy| (r.state, claim(busy, WtBusy::Creating)));
        assert_eq!(got, (WorktreeState::Active, Ok(())));
        assert_eq!(a.try_claim(WtBusy::Syncing), Err(WtBusy::Creating));
    }

    #[test]
    fn live_excludes_dead_entries() {
        let cells = WtCells::default();
        let a = cells.get_or_insert(row("w1", "x"));
        let b = cells.get_or_insert(row("w2", "y"));
        drop(b);
        let live = cells.live();
        assert_eq!(live.len(), 1);
        assert!(Arc::ptr_eq(&live[0], &a));
        assert_eq!(cells.0.lock().unwrap().len(), 1);
    }

    #[test]
    fn dead_entries_are_pruned_on_insert() {
        let cells = WtCells::default();
        for i in 0..(PRUNE_THRESHOLD * 3) {
            drop(cells.get_or_insert(row(&format!("w{i}"), "x")));
        }
        assert!(cells.0.lock().unwrap().len() <= PRUNE_THRESHOLD);
    }
}
