//! 流程（docs/spec/daemon.md § 28，ADR-79）。
//!
//! 定义这一半：校验（[`validate`]，纯函数，§ 28.3）、内置模板（[`builtin`]，§ 28.4）、
//! 存储（[`store`]，§ 28.13）和 `flow.*` 的处理（[`rpc`]，§ 28.12）。
//! 运行这一半现在只有纯函数：调度核心（[`engine`]）、消息（[`compose`]）和取输出（[`output`]）。
//! 注意它和 `flow.rs` 无关：那个是出站流控模块。

pub mod builtin;
pub mod compose;
pub mod engine;
pub mod output;
pub mod rpc;
pub mod store;
pub mod validate;
