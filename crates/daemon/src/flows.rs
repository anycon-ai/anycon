//! 流程（docs/spec/daemon.md § 28，ADR-79）。
//!
//! 现在有四部分：定义的校验（[`validate`]，纯函数，§ 28.3）、内置模板（[`builtin`]，§ 28.4）、
//! 定义的存储（[`store`]，§ 28.13）和 `flow.*` 的处理（[`rpc`]，§ 28.12）。
//! 注意它和 `flow.rs` 无关：那个是出站流控模块。

pub mod builtin;
pub mod rpc;
pub mod store;
pub mod validate;
