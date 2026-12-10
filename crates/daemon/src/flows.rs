//! 流程（docs/spec/daemon.md § 28，ADR-79）。
//!
//! 定义这一半：校验（[`validate`]，纯函数，§ 28.3）、内置模板（[`builtin`]，§ 28.4）、
//! 存储（[`store`]，§ 28.13）和 `flow.*` 的处理（[`rpc`]，§ 28.12）。
//! 运行这一半：纯函数的调度核心（[`engine`]）、消息（[`compose`]）和取输出（[`output`]）；运行记录的存储（[`run_store`]）；
//! 开始一次运行（[`start`]，§ 28.6）；读取、取消和节点设置（[`runs`]，§ 28.10、§ 28.12）。运行自己的 worktree（[`worktree`]，§ 28.7）。会话发给调度器的信号（[`signal`]，§ 28.8）。运行等人时的「经过」事件和通知（[`notice`]，§ 28.11）。现在还没有调度：开始的运行停在 `running`。
//! 注意它和 `flow.rs` 无关：那个是出站流控模块。

pub mod builtin;
pub mod compose;
pub mod engine;
pub mod notice;
pub mod output;
pub mod rpc;
pub mod run_store;
pub mod runs;
pub mod signal;
pub mod start;
pub mod store;
pub mod validate;
pub mod worktree;
