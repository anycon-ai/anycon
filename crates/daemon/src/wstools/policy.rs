//! 工作区工具的放行规则（docs/spec/daemon.md § 29.7）：一次调用是直接执行，还是先问人。
//!
//! | 模式 | 读、搜索 | 写、改 | 命令 |
//! |---|---|---|---|
//! | `default` | 执行 | 问 | 问 |
//! | `accept_edits` | 执行 | 执行 | 问 |
//! | `auto` | 执行 | 执行 | 审查器放行过：执行；否则问 |
//! | `bypass`（危险模式） | 执行 | 执行 | 执行 |
//!
//! 这张表由执行工具的这一侧套用，和 agent 进程那边的权限模式无关：agent 在别的机器上，它说「用户已经同意了」不算数。
//! `auto` 行里「审查器放行过」由调用方判断（会话模式、连接的信任开关、agent 的 `reviewer`、调用的 `reviewed` 四样都成立），
//! 这里只接收判断的结果。
//!
//! 「问」的时候用户可以选「本会话都允许」：之后同一个工具在这个会话里不再问（[`SessionRules`]，和 § 9.3 按工具名放行同义）。
//! 规则只在内存里。
//!
//! 这里只管「问不问」。路径出不出工作目录是 `paths` 的事，任何模式下都一样，不在这张表里。

use std::collections::HashSet;

use anycon_protocol::{ModeInfo, ModeRisk, ToolCategory};

/// 镜像 agent 在这个节点上的权限模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// 写文件和命令都问。
    Default,
    /// 写文件直接执行，命令问。
    AcceptEdits,
    /// 写文件直接执行，命令由 agent 所在节点的审查器放行时执行，否则问（docs/spec/daemon.md § 29.14）。
    Auto,
    /// 全部直接执行。危险模式，受 `permissions.allow_dangerous_modes` 约束。
    Bypass,
}

impl Mode {
    /// 全部权限模式，按展示顺序排列。
    pub const ALL: [Mode; 4] = [Mode::Default, Mode::AcceptEdits, Mode::Auto, Mode::Bypass];

    /// 镜像 agent 一直有的三个模式。`auto` 要看连接的信任和 agent 的审查器，见 [`modes_with_auto`]。
    pub const BASE: [Mode; 3] = [Mode::Default, Mode::AcceptEdits, Mode::Bypass];

    /// 协议里的模式标识。
    pub fn id(self) -> &'static str {
        match self {
            Mode::Default => "default",
            Mode::AcceptEdits => "accept_edits",
            Mode::Auto => "auto",
            Mode::Bypass => "bypass",
        }
    }

    /// 从协议标识解析模式。
    pub fn parse(id: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.id() == id)
    }

    /// 给 `agent.list` 的描述。只有 `auto` 带 `unattended`。Twin 对镜像 agent 的排除不靠这个标记（见 `twin::settings`）。
    pub fn info(self) -> ModeInfo {
        let (label, description, risk) = match self {
            Mode::Default => ("Always Ask", "Ask before every file edit and command", ModeRisk::Normal),
            Mode::AcceptEdits => (
                "Accept Edits",
                "Edit files in the working directory without asking; ask before commands",
                ModeRisk::Normal,
            ),
            Mode::Auto => (
                "Auto",
                "The reviewer on the agent's node approves routine commands; files in the working directory are edited without asking",
                ModeRisk::Normal,
            ),
            Mode::Bypass => {
                ("Bypass Permissions", "Run every file edit and command without asking", ModeRisk::Dangerous)
            }
        };
        ModeInfo {
            id: self.id().to_string(),
            label: label.to_string(),
            description: Some(description.to_string()),
            default: self == Mode::Default,
            risk,
            unattended: self == Mode::Auto,
        }
    }
}

/// 基础三个模式的描述，缺省的在前。
pub fn modes() -> Vec<ModeInfo> {
    Mode::BASE.into_iter().map(Mode::info).collect()
}

/// 四个模式的描述：`auto` 排在 `accept_edits` 之后、`bypass` 之前。
pub fn modes_with_auto() -> Vec<ModeInfo> {
    Mode::ALL.into_iter().map(Mode::info).collect()
}

/// 本次调用的权限判断。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 直接执行。
    Run,
    /// 先发权限请求，等人答复。
    Ask,
}

/// 一个会话里用户选过「本会话都允许」的工具。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionRules {
    allowed: HashSet<String>,
}

impl SessionRules {
    /// 这个会话里以后不再为 `tool` 问。
    pub fn allow_tool(&mut self, tool: &str) {
        self.allowed.insert(tool.to_string());
    }

    /// 会话中是否已经允许该工具。
    pub fn allows(&self, tool: &str) -> bool {
        self.allowed.contains(tool)
    }
}

/// 这次调用问不问。`tool` 不是工作区工具时返回 `None`（调用方直接回错误，不问人）。
///
/// `reviewed` 是调用方此刻算出来的「审查器放行过」，只对 `auto` 模式下要审的工具（命令）有意义，别处一律忽略。
pub fn decide(mode: Mode, tool: &str, rules: &SessionRules, reviewed: bool) -> Option<Decision> {
    let asks = match (super::category(tool)?, mode) {
        (ToolCategory::FileRead | ToolCategory::Search, _) => false,
        (_, Mode::Bypass) => false,
        (ToolCategory::FileEdit, Mode::AcceptEdits | Mode::Auto) => false,
        (ToolCategory::FileEdit, Mode::Default) => true,
        (ToolCategory::Shell, Mode::Auto) => !reviewed,
        (ToolCategory::Shell, Mode::Default | Mode::AcceptEdits) => true,
        // 这里的工具只有上面四类；别的类别出现在这张表里之前一律先问
        (_, Mode::Default | Mode::AcceptEdits | Mode::Auto) => true,
    };
    Some(if asks && !rules.allows(tool) { Decision::Ask } else { Decision::Run })
}

/// 这个模式下 `tool` 的放行取决于 `reviewed`：只有 `auto` 下要审的工具（命令）。
pub fn reviews(mode: Mode, tool: &str) -> bool {
    mode == Mode::Auto && super::category(tool) == Some(ToolCategory::Shell)
}

#[cfg(test)]
mod tests {
    use super::Decision::{Ask, Run};
    use super::*;

    #[test]
    fn every_cell_of_the_table() {
        let none = SessionRules::default();
        let table = [
            (Mode::Default, [Run, Run, Run, Run, Ask, Ask, Ask]),
            (Mode::AcceptEdits, [Run, Run, Run, Run, Run, Run, Ask]),
            // 命令列是未审查的结果；已审查的在下一个测试里
            (Mode::Auto, [Run, Run, Run, Run, Run, Run, Ask]),
            (Mode::Bypass, [Run, Run, Run, Run, Run, Run, Run]),
        ];
        for (mode, expected) in table {
            for (tool, want) in ["Read", "Glob", "Grep", "Diff", "Write", "Edit", "Shell"].into_iter().zip(expected) {
                assert_eq!(decide(mode, tool, &none, false), Some(want), "{mode:?} {tool}");
            }
        }
    }

    #[test]
    fn reviewed_only_changes_commands_in_auto() {
        let none = SessionRules::default();
        for mode in Mode::ALL {
            for tool in ["Read", "Glob", "Grep", "Diff", "Write", "Edit", "Shell"] {
                let (plain, reviewed) = (decide(mode, tool, &none, false), decide(mode, tool, &none, true));
                if mode == Mode::Auto && tool == "Shell" {
                    assert_eq!((plain, reviewed), (Some(Ask), Some(Run)), "{mode:?} {tool}");
                } else {
                    assert_eq!(plain, reviewed, "{mode:?} {tool}");
                }
            }
        }
    }

    #[test]
    fn a_session_rule_turns_an_unreviewed_auto_command_into_a_run() {
        let mut rules = SessionRules::default();
        assert_eq!(decide(Mode::Auto, "Shell", &rules, false), Some(Ask));
        rules.allow_tool("Shell");
        assert_eq!(decide(Mode::Auto, "Shell", &rules, false), Some(Run));
        assert_eq!(decide(Mode::Auto, "Shell", &rules, true), Some(Run));
    }

    #[test]
    fn unknown_tools_have_no_decision() {
        for tool in ["Bash", "read", "mcp__workspace__Read", ""] {
            assert_eq!(decide(Mode::Bypass, tool, &SessionRules::default(), false), None, "{tool:?}");
        }
    }

    #[test]
    fn a_session_rule_stops_the_asking_for_that_tool_only() {
        let mut rules = SessionRules::default();
        rules.allow_tool("Shell");
        assert_eq!(decide(Mode::Default, "Shell", &rules, false), Some(Run));
        assert_eq!(decide(Mode::AcceptEdits, "Shell", &rules, false), Some(Run));
        assert_eq!(decide(Mode::Default, "Write", &rules, false), Some(Ask));
        assert_eq!(decide(Mode::Default, "Edit", &rules, false), Some(Ask));
        rules.allow_tool("Edit");
        assert_eq!(decide(Mode::Default, "Edit", &rules, false), Some(Run));
        assert_eq!(decide(Mode::Default, "Write", &rules, false), Some(Ask));
    }

    #[test]
    fn mode_ids_round_trip_and_only_bypass_is_dangerous() {
        for mode in Mode::ALL {
            assert_eq!(Mode::parse(mode.id()), Some(mode));
        }
        assert_eq!(Mode::parse("acceptEdits"), None);
        assert_eq!(Mode::parse("plan"), None);
        let infos = modes();
        assert_eq!(infos.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["default", "accept_edits", "bypass"]);
        assert_eq!(
            modes_with_auto().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["default", "accept_edits", "auto", "bypass"]
        );
        let auto = Mode::Auto.info();
        assert_eq!(auto.label, "Auto");
        assert_eq!(
            auto.description.as_deref(),
            Some("The reviewer on the agent's node approves routine commands; files in the working directory are edited without asking")
        );
        assert_eq!((auto.risk, auto.unattended, auto.default), (ModeRisk::Normal, true, false));
        assert_eq!(infos.iter().filter(|m| m.default).map(|m| m.id.as_str()).collect::<Vec<_>>(), ["default"]);
        assert_eq!(
            infos.iter().filter(|m| m.risk == ModeRisk::Dangerous).map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["bypass"]
        );
        assert!(infos.iter().all(|m| !m.unattended));
    }
}
