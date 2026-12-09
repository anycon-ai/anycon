//! 流程（docs/spec/daemon.md § 28，ADR-79）。
//!
//! 现在只有两部分：定义的校验（[`validate`]，纯函数，§ 28.3）和内置模板（[`builtin`]，§ 28.4）。
//! 注意它和 `flow.rs` 无关：那个是出站流控模块。

pub mod builtin;
pub mod validate;
