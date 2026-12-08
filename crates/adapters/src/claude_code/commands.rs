//! 斜杠命令清单：`initialize` 回执里的 `commands[]` → [`CommandInfo`]（docs/spec/daemon.md § 5.4）。
//!
//! 这份清单和 `-p` 会话里 `system/init.slash_commands` 是同一组，也就是 headless 模式下 CLI 真正接受的命令；
//! 不在里面的（比如 `/btw`）作为用户消息发过去只会得到「isn't available in this environment」。
//! 过滤规则：
//! - 没有名字、名字以 `_` 开头（内部命令）、重名的（留第一个）都不要，顺序照 CLI 给的；
//! - 下面 [`HIDDEN`] 里的命令不列：anycon 自己有控件或会话处理的，以及只对终端界面有意义或内部的；
//! - 描述只取第一行（技能的描述常有上千字、多行），参数提示去掉首尾空白，两者都按字符数截断；
//! - 总数封顶 [`MAX_COMMANDS`]，给装了很多技能的用户限定 `agent.list` 的体积。
//!
//! 探测在临时目录里起 `claude`，所以项目里的命令 / 技能不在清单里。

use anycon_protocol::CommandInfo;
use serde_json::Value;

/// 清单最多给多少条。
pub const MAX_COMMANDS: usize = 300;
/// 描述最多多少个字符（超出的补 `…`）。
const MAX_DESCRIPTION_CHARS: usize = 160;
/// 参数提示最多多少个字符（超出的补 `…`）。
const MAX_HINT_CHARS: usize = 80;

/// 不列出的命令。
const HIDDEN: &[&str] = &[
    // anycon 自己有控件：模型、思考强度、fast 模式、advisor 在输入框的选项里改；用命令改了，anycon 的选项不知道，
    // 进程重启后又被 anycon 的值盖回去
    "model",
    "effort",
    "fast",
    "advisor",
    // `/config key=value` 按键改 Claude Code 的设置，同样能绕过 anycon 的选项改模型、权限
    "config",
    // `/clear` 在 daemon 下会换掉原生会话，和 anycon 的会话对不上
    "clear",
    // 只对终端界面有意义，或是内部命令
    "color",
    "focus",
    "heapdump",
    "workflow-launch-exec",
];

/// 取第一个非空行，去首尾空白，按字符数截断；空则 `None`。
fn first_line(s: &str, max: usize) -> Option<String> {
    let line = s.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(cap(line, max))
}

fn cap(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// CLI 的 `commands[]` → 清单。单项解析不了的跳过。
pub fn from_cli(rows: &[Value]) -> Vec<CommandInfo> {
    let mut out: Vec<CommandInfo> = Vec::new();
    for row in rows {
        let Some(name) = row.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()) else {
            continue;
        };
        if name.starts_with('_') || HIDDEN.contains(&name) || out.iter().any(|c| c.name == name) {
            continue;
        }
        let description =
            row.get("description").and_then(Value::as_str).and_then(|s| first_line(s, MAX_DESCRIPTION_CHARS));
        let argument_hint = row
            .get("argumentHint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| cap(s, MAX_HINT_CHARS));
        out.push(CommandInfo { name: name.to_string(), description, argument_hint });
        if out.len() >= MAX_COMMANDS {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(v: &[CommandInfo]) -> Vec<&str> {
        v.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn skips_nameless_underscore_and_duplicate_entries_and_keeps_order() {
        let rows = vec![
            json!({"name": "b"}),
            json!({"description": "no name"}),
            json!({"name": ""}),
            json!({"name": 7}),
            json!({"name": "__remote-workflow"}),
            json!({"name": "_x"}),
            json!({"name": "a", "description": "first"}),
            json!({"name": "a", "description": "second"}),
        ];
        let got = from_cli(&rows);
        assert_eq!(names(&got), ["b", "a"]);
        assert_eq!(got[1].description.as_deref(), Some("first"));
    }

    #[test]
    fn hides_commands_anycon_handles_itself_and_terminal_only_ones() {
        let rows: Vec<Value> = [
            "model",
            "effort",
            "fast",
            "advisor",
            "config",
            "clear",
            "color",
            "focus",
            "heapdump",
            "workflow-launch-exec",
            "goal",
        ]
        .iter()
        .map(|n| json!({ "name": n }))
        .collect();
        assert_eq!(names(&from_cli(&rows)), ["goal"]);
    }

    #[test]
    fn description_is_the_first_non_empty_line_capped_on_a_char_boundary() {
        let long = "界".repeat(200);
        let rows = vec![
            json!({"name": "multi", "description": "\n  first line  \nsecond"}),
            json!({"name": "long", "description": long}),
            json!({"name": "exact", "description": "x".repeat(160)}),
            json!({"name": "blank", "description": " \n "}),
            json!({"name": "none"}),
        ];
        let got = from_cli(&rows);
        assert_eq!(got[0].description.as_deref(), Some("first line"));
        assert_eq!(got[1].description.as_deref(), Some(format!("{}…", "界".repeat(160)).as_str()));
        assert_eq!(got[2].description.as_deref(), Some("x".repeat(160).as_str()));
        assert_eq!(got[3].description, None);
        assert_eq!(got[4].description, None);
    }

    #[test]
    fn argument_hint_is_trimmed_capped_and_empty_means_none() {
        let rows = vec![
            json!({"name": "a", "argumentHint": "  <text>  "}),
            json!({"name": "b", "argumentHint": ""}),
            json!({"name": "c", "argumentHint": "   "}),
            json!({"name": "d", "argumentHint": "界".repeat(100)}),
            json!({"name": "e"}),
        ];
        let got = from_cli(&rows);
        assert_eq!(got[0].argument_hint.as_deref(), Some("<text>"));
        assert_eq!(got[1].argument_hint, None);
        assert_eq!(got[2].argument_hint, None);
        assert_eq!(got[3].argument_hint.as_deref(), Some(format!("{}…", "界".repeat(80)).as_str()));
        assert_eq!(got[4].argument_hint, None);
    }

    #[test]
    fn the_list_is_capped() {
        let rows: Vec<Value> = (0..MAX_COMMANDS + 50).map(|i| json!({ "name": format!("cmd{i}") })).collect();
        let got = from_cli(&rows);
        assert_eq!(got.len(), MAX_COMMANDS);
        assert_eq!(got[0].name, "cmd0");
    }

    /// 录制的 `initialize` 回执（`tests/fixtures/claude/real_initialize.json`）过滤后的结果。
    #[test]
    fn the_recorded_reply_becomes_the_expected_list() {
        let line: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/claude/real_initialize.json")).unwrap();
        let rows = line["response"]["response"]["commands"].as_array().unwrap();
        let got = from_cli(rows);
        assert_eq!(
            names(&got),
            ["compact", "context", "goal", "usage", "code-review", "example-skill-a", "example-skill-b"]
        );
        assert_eq!(got[0].argument_hint.as_deref(), Some("<optional custom summarization instructions>"));
        assert_eq!(got[1].argument_hint, None);
        assert!(got[4].argument_hint.as_deref().unwrap().chars().count() <= 81);
        let a = &got[5];
        assert!(!a.description.as_deref().unwrap().contains('\n'));
        assert!(a.description.as_deref().unwrap().ends_with('…'));
        assert!(a.description.as_deref().unwrap().chars().count() <= 161);
        assert_eq!(got[6].description.as_deref(), Some("Placeholder skill B."));
    }
}
