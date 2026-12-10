//! 流程（docs/spec/daemon.md § 29，ADR-79）。
//!
//! 定义这一半：校验（[`validate`]，纯函数，§ 29.3）、内置模板（[`builtin`]，§ 29.4）、
//! 存储（[`store`]，§ 29.13）和 `flow.*` 的处理（[`rpc`]，§ 29.12）。
//! 运行这一半：纯函数的调度核心（[`engine`]）、消息（[`compose`]）和取输出（[`output`]）；运行记录的存储（[`run_store`]）；
//! 开始一次运行（[`start`]，§ 29.6）；读取、取消和节点设置（[`runs`]，§ 29.10、§ 29.12）。运行自己的 worktree（[`worktree`]，§ 29.7）。会话发给调度器的信号（[`signal`]，§ 29.8）。运行等人时的「经过」事件和通知（[`notice`]，§ 29.11）。
//! 执行（§ 29.7–§ 29.9）：调度器（[`sched`]，每次运行一个串行的 pass、启动时的恢复、定时和兜底）、一次 pass（[`exec`]，收尾和往下走）、
//! 看一条执行的会话（[`collect`]，收尾表、取输出、卡住）、运行在自己的 worktree 里的 git 操作（[`git`]，提交、存成引用、恢复）。
//! 人的控制和限额恢复由 [`control`] 处理（§ 29.8–§ 29.10）。
//! 注意它和 `flow.rs` 无关：那个是出站流控模块。

pub mod builtin;
pub mod collect;
pub mod compose;
pub mod control;
pub mod engine;
pub mod exec;
pub mod git;
pub mod notice;
pub mod output;
pub mod rpc;
pub mod run_store;
pub mod runs;
pub mod sched;
pub mod signal;
pub mod start;
pub mod store;
pub mod validate;
pub mod worktree;
