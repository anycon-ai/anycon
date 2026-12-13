//! 每个 worktree 一份的共享状态：`worktrees` 表那一行的内存副本，加上正在进行的 worktree 操作（git 忙标记）。
//!
//! 会话通过 [`WtCells`] 注册表按 worktree id 取到同一个 [`WtCell`]，所以指向同一行的几个会话看到同一份状态：
//! 目录丢了，所有会话的摘要都是 `missing`；一个会话在同步 base，别的会话的 `send` 也被挡住。
//! 普通会话各有各的 worktree 行，每个行只有一个会话持有它，行为和「每个会话自己一份」完全一样。
//!
//! 运行的 worktree 还有「一个 turn」的队列（`turn_owner` / `waiters`，docs/spec/daemon.md § 30.11）：同一时刻只有一个会话拥有
//! worktree 的 turn，别的排队。所有者不再要它时，如果它的 agent 进程还在关闭，worktree 先进入**排空**状态
//! （`draining` 计数）：排空期间不交给下一个会话、也不让 daemon 自己做 git 操作，等进程确认关完（[`WtCell::drain_done`]）才交接，
//! 免得新的一步在改文件、旧进程还在写。
//!
//! **锁**：[`WtCell`] 里的 `std::sync::Mutex` 是叶子锁——只在临界区里拷出 / 改写一行，不跨 `.await`，
//! 持有期间不取任何别的锁。会话锁 → 叶子锁是唯一允许的顺序。注册表的锁同样是叶子锁，且不会和某个 cell 的锁嵌套。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, Weak};

use crate::store::WorktreeRow;

use super::WtBusy;

/// 注册表里的死条目累积到这个数量就顺手清一遍，避免 map 无限增长。
const PRUNE_THRESHOLD: usize = 64;

struct WtInner {
    row: WorktreeRow,
    busy: Option<WtBusy>,
    /// 现在拥有这个 worktree 的「一个 turn」的会话（只有运行的 worktree 用，daemon.md § 30.11）：从拿到所有权到 turn 结束。
    turn_owner: Option<String>,
    /// 等着这个 worktree 的会话，先到先得。只在内存里：重启之后是空的，会话走各自的恢复路径。
    waiters: VecDeque<String>,
    /// 正在排空的数量：旧所有者（或被收掉进程的会话）的 agent 进程还没确认关完。用计数而不是布尔：排空可以重叠
    /// （比如 agent 自己开的 turn 在排空期间记下了所有权，随后那个会话又被重启）。
    draining: u32,
}

impl WtInner {
    /// 没有人拥有 turn、没有 daemon 自己的 git 操作（`Committing`）在占着、也没有进程在排空：可以把所有权交出去。
    ///
    /// 只看 `Committing`：它只通过 `Sessions::wt_end_flow_git` 放开，放开时会把所有权交给排头的会话，所以不会有人一直等下去。
    /// `Creating`（建 / 重建目录）不挡 turn：放开它的地方不会推进队列，挡了就没人叫醒等着的会话；
    /// 目录没建好时 turn 自己会在 `prepare_worktree` 里等建完或失败。
    fn turn_free(&self) -> bool {
        self.turn_owner.is_none() && self.busy != Some(WtBusy::Committing) && self.draining == 0
    }

    /// 所有权空着、worktree 也不忙：交给第一个等着的会话，返回它。
    fn advance(&mut self) -> Option<String> {
        if !self.turn_free() {
            return None;
        }
        let next = self.waiters.pop_front()?;
        self.turn_owner = Some(next.clone());
        Some(next)
    }
}

/// 一个 worktree 的共享状态。
pub struct WtCell {
    id: String,
    inner: Mutex<WtInner>,
}

impl WtCell {
    fn new(row: WorktreeRow) -> Self {
        Self {
            id: row.id.clone(),
            inner: Mutex::new(WtInner { row, busy: None, turn_owner: None, waiters: VecDeque::new(), draining: 0 }),
        }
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
        let WtInner { row, busy, .. } = &mut *g;
        f(row, busy)
    }

    /// 正在进行的 worktree 操作。
    pub fn busy(&self) -> Option<WtBusy> {
        self.lock().busy
    }

    /// 没有人占着时占上 `kind`；已经有人占着就返回占着的那一个，标记不变。
    pub(crate) fn try_claim(&self, kind: WtBusy) -> Result<(), WtBusy> {
        claim(&mut self.lock().busy, kind)
    }

    /// 这是运行的 worktree（`run_id` 有值）：只有它有「一个 turn」的队列。
    pub(crate) fn is_run(&self) -> bool {
        self.lock().row.run_id.is_some()
    }

    /// 会话要在这个 worktree 里开 turn：所有权空着、没有 daemon 的 git 操作（`Committing`）在占着、没有进程在排空、前面没有别人在等，
    /// 就拿到所有权（返回 `true`）；已经是它的也算。否则排到队尾（只排一次）并返回 `false`。一次临界区做完。
    pub(crate) fn turn_claim(&self, sid: &str) -> bool {
        let mut g = self.lock();
        if g.turn_owner.as_deref() == Some(sid) {
            return true;
        }
        if g.turn_free() && g.waiters.front().is_none_or(|w| w == sid) {
            if g.waiters.front().is_some_and(|w| w == sid) {
                g.waiters.pop_front();
            }
            g.turn_owner = Some(sid.to_string());
            return true;
        }
        if !g.waiters.iter().any(|w| w == sid) {
            g.waiters.push_back(sid.to_string());
        }
        false
    }

    /// agent 自己开的 turn：daemon 拦不住它，所以只在所有权空着时记下，被别人占着就不管（不排队、不阻塞）。
    /// 排空期间也照样记下（进程是 agent 的，拦不住）：排空结束时 `advance` 看到所有者已经有了就不动，之后它正常收尾时再交接。
    pub(crate) fn turn_take_if_free(&self, sid: &str) {
        let mut g = self.lock();
        if g.turn_owner.is_none() {
            g.waiters.retain(|w| w != sid);
            g.turn_owner = Some(sid.to_string());
        }
    }

    /// 会话不再要这个 worktree 的 turn（结束、取消、删除、重启……）：离开等待队列；如果它是所有者就放开所有权，
    /// 并在同一个临界区里把所有权交给第一个等着的会话（中间没有空档，`wt_begin_git` 插不进来）。返回新的所有者。
    pub(crate) fn turn_release(&self, sid: &str) -> Option<String> {
        let mut g = self.lock();
        g.waiters.retain(|w| w != sid);
        if g.turn_owner.as_deref() == Some(sid) {
            g.turn_owner = None;
        }
        g.advance()
    }

    /// 会话不再要这个 worktree 的 turn，但它的 agent 进程还在关闭：离开队列、放开所有权，**不**交给下一个，
    /// 而是登记一次排空（`draining` +1）；进程确认关完后由调用方调 [`WtCell::drain_done`] 再交接。一次临界区做完。
    pub(crate) fn turn_release_draining(&self, sid: &str) {
        let mut g = self.lock();
        g.waiters.retain(|w| w != sid);
        if g.turn_owner.as_deref() == Some(sid) {
            g.turn_owner = None;
        }
        g.draining += 1;
    }

    /// 登记一次排空（没有所有权要放，比如只收掉空闲会话的进程）：到 [`WtCell::drain_done`] 为止 daemon 不在这里做 git 操作。
    pub(crate) fn drain_begin(&self) {
        self.lock().draining += 1;
    }

    /// 一次排空结束（旧进程确认关完，或关闭超时放弃等待）：计数 -1，并在同一个临界区里把空着的所有权交给排头的会话。
    pub(crate) fn drain_done(&self) -> Option<String> {
        let mut g = self.lock();
        g.draining = g.draining.saturating_sub(1);
        g.advance()
    }

    /// 正在排空的数量（测试和诊断用）。
    pub fn draining(&self) -> u32 {
        self.lock().draining
    }

    /// `sid` 刚被交到所有权、却没有接手（不想跑了）：只有它**仍然**是所有者时才放开，并在同一个临界区里交给排头的会话。
    /// 不碰等待队列：队列里的 `sid`（比如它被取消后又发了新消息而重新排队）不能因为一个过期的交接任务被抹掉。
    pub(crate) fn turn_pass_on(&self, sid: &str) -> Option<String> {
        let mut g = self.lock();
        if g.turn_owner.as_deref() != Some(sid) {
            return None;
        }
        g.turn_owner = None;
        g.advance()
    }

    /// 所有权空着时交给第一个等着的会话（`wt_end_git` 放开标记之后用）。
    pub(crate) fn turn_advance(&self) -> Option<String> {
        self.lock().advance()
    }

    /// 只把会话从队列里和所有权上抹掉，不交给别人（daemon 关闭时：不能再启动任何 turn）。
    pub(crate) fn turn_forget(&self, sid: &str) {
        let mut g = self.lock();
        g.waiters.retain(|w| w != sid);
        if g.turn_owner.as_deref() == Some(sid) {
            g.turn_owner = None;
        }
    }

    /// 会话拥有这个 worktree 的 turn，或者在排队等它。
    pub(crate) fn turn_wanted_by(&self, sid: &str) -> bool {
        let g = self.lock();
        g.turn_owner.as_deref() == Some(sid) || g.waiters.iter().any(|w| w == sid)
    }

    /// 现在拥有 turn 的会话。
    pub fn turn_owner(&self) -> Option<String> {
        self.lock().turn_owner.clone()
    }

    /// 排队等着的会话，按先后。
    pub fn turn_waiters(&self) -> Vec<String> {
        self.lock().waiters.iter().cloned().collect()
    }

    /// daemon 自己要在这个 worktree 里做 git 操作（提交、重置）：什么都不忙、没有会话拥有 turn、也没有进程在排空才占上 `kind`。一次临界区做完。
    pub(crate) fn begin_git(&self, kind: WtBusy) -> bool {
        let mut g = self.lock();
        if g.busy.is_some() || g.turn_owner.is_some() || g.draining > 0 {
            return false;
        }
        g.busy = Some(kind);
        true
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
            flow_lane: None,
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
    fn the_turn_queue_is_first_come_first_served_and_hands_over_directly() {
        let cells = WtCells::default();
        let c = cells.get_or_insert(row("w1", "x"));
        assert!(c.turn_claim("a"));
        assert!(c.turn_claim("a"), "the owner asking again keeps it");
        assert!(!c.turn_claim("b"));
        assert!(!c.turn_claim("c"));
        assert!(!c.turn_claim("b"), "queued once only");
        assert_eq!(c.turn_waiters(), ["b", "c"]);
        assert_eq!(c.turn_release("a"), Some("b".into()));
        assert_eq!((c.turn_owner().as_deref(), c.turn_waiters()), (Some("b"), vec!["c".to_string()]));
        // 一个等着的会话离开：不影响所有者，也不会被交到所有权
        assert_eq!(c.turn_release("c"), None);
        assert_eq!(c.turn_release("b"), None);
        assert_eq!((c.turn_owner(), c.turn_waiters()), (None, vec![]));
        assert!(!c.turn_wanted_by("b"));
    }

    #[test]
    fn a_later_session_does_not_jump_the_queue_and_committing_blocks_claims() {
        let cells = WtCells::default();
        let c = cells.get_or_insert(row("w1", "x"));
        assert!(c.begin_git(WtBusy::Committing));
        assert!(!c.begin_git(WtBusy::Committing), "one at a time");
        assert!(!c.turn_claim("a"));
        assert!(!c.turn_claim("b"));
        assert_eq!(c.turn_advance(), None, "nothing is handed over while committing");
        assert!(c.release(WtBusy::Committing));
        assert!(c.try_claim(WtBusy::Creating).is_ok());
        assert_eq!(c.turn_advance(), Some("a".into()), "creating does not hold turns back");
        c.turn_forget("a");
        c.turn_forget("b");
        assert!(c.release(WtBusy::Creating));
        assert!(c.turn_claim("a") && !c.turn_claim("b"));
        c.turn_forget("a");
        c.turn_forget("b");
        assert!(c.begin_git(WtBusy::Committing));
        assert!(!c.turn_claim("a"));
        assert!(!c.turn_claim("b"));
        assert!(c.release(WtBusy::Committing));
        assert!(!c.turn_claim("b"), "claims only succeed from the front");
        assert_eq!(c.turn_owner(), None, "b is behind a");
        assert_eq!(c.turn_advance(), Some("a".into()));
        assert!(!c.begin_git(WtBusy::Committing), "a turn owner blocks git work");
        c.turn_forget("a");
        assert_eq!(c.turn_waiters(), ["b"]);
        c.turn_forget("b");
        assert!(c.begin_git(WtBusy::Committing));
    }

    #[test]
    fn draining_holds_back_claims_handoffs_and_git_work_until_every_drain_is_done() {
        let cells = WtCells::default();
        let c = cells.get_or_insert(row("w1", "x"));
        assert!(c.turn_claim("a"));
        assert!(!c.turn_claim("b"));
        c.turn_release_draining("a");
        assert_eq!((c.turn_owner(), c.turn_waiters(), c.draining()), (None, vec!["b".to_string()], 1));
        assert!(!c.turn_claim("b"), "b cannot claim while the old process is closing");
        assert!(!c.begin_git(WtBusy::Committing));
        assert_eq!(c.turn_advance(), None);
        c.drain_begin();
        assert_eq!(c.drain_done(), None, "one drain is still open");
        assert!(!c.begin_git(WtBusy::Committing));
        assert_eq!(c.drain_done(), Some("b".into()));
        assert_eq!(c.draining(), 0);
        assert_eq!(c.drain_done(), None, "extra completions never go below zero");
        // 排空期间 agent 自己开的 turn 照样记下；排空结束时不会把所有权夺走
        c.turn_forget("b");
        c.drain_begin();
        c.turn_take_if_free("x");
        assert!(!c.turn_claim("y"));
        assert_eq!(c.drain_done(), None);
        assert_eq!(c.turn_owner().as_deref(), Some("x"));
    }

    #[test]
    fn passing_on_only_works_for_the_current_owner_and_leaves_the_queue_alone() {
        let cells = WtCells::default();
        let c = cells.get_or_insert(row("w1", "x"));
        assert!(c.turn_claim("a"));
        assert!(!c.turn_claim("b"));
        assert!(!c.turn_claim("c"));
        assert_eq!(c.turn_pass_on("b"), None, "b is a waiter, not the owner");
        assert_eq!(c.turn_waiters(), ["b", "c"]);
        assert_eq!(c.turn_pass_on("a"), Some("b".into()));
        assert_eq!(c.turn_pass_on("a"), None, "a stale pass-on does nothing");
        assert_eq!((c.turn_owner().as_deref(), c.turn_waiters()), (Some("b"), vec!["c".to_string()]));
        assert_eq!(c.turn_pass_on("b"), Some("c".into()));
        assert_eq!(c.turn_pass_on("c"), None);
        assert_eq!((c.turn_owner(), c.turn_waiters()), (None, vec![]));
    }

    #[test]
    fn an_agent_turn_takes_free_ownership_and_never_queues() {
        let cells = WtCells::default();
        let c = cells.get_or_insert(row("w1", "x"));
        c.turn_take_if_free("a");
        c.turn_take_if_free("b");
        assert_eq!((c.turn_owner().as_deref(), c.turn_waiters()), (Some("a"), vec![]));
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
