//! 从 agent 的回复里取声明的输出（docs/spec/daemon.md § 29.8「取输出」）：找最后一个完整的 `anycon-output` 围栏块，
//! 按步骤声明的字段校验，另取这一步的报告。纯函数；回复是 agent 写的，按不可信的数据处理。

use std::collections::BTreeMap;

use anycon_protocol::FlowOutput;
use serde_json::{Map, Value};

/// 只在文字的最后这么多字节里找输出块（1 MiB）。
pub const SCAN_MAX_BYTES: usize = 1024 * 1024;
/// `report` 的上限。
pub const REPORT_MAX_BYTES: usize = 4096;
/// `list` 条目里每个字段的上限。
pub const LIST_FIELD_MAX_BYTES: usize = 2048;
/// `text` 没写 `max_bytes` 时的上限。
pub const TEXT_DEFAULT_MAX_BYTES: usize = 4096;

const INFO: &str = "anycon-output";

/// 输出不合格的原因；补要的消息只说这个（§ 29.8）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputProblem {
    /// 没有完整的输出块。
    Missing,
    /// 块里不是一个 JSON 对象。
    Json,
    /// 某个字段缺失或不合格；名字形如 `items[2].title`。
    Field(String),
}

/// 这一步的报告：最后一轮的文字去掉输出块之后的开头。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub text: String,
    pub truncated: bool,
}

/// 一个完整块在原文里的位置（字节偏移）。
struct Block {
    /// 开始围栏行的行首。
    open_start: usize,
    /// 内容起点（开始围栏行之后）。
    content_start: usize,
    /// 内容终点（结束围栏行的行首）。
    content_end: usize,
    /// 结束围栏行之后（含它的换行）。
    close_end: usize,
}

/// 不超过 `max` 字节的、落在码点边界上的前缀。
fn truncate_at_boundary(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// 围栏行：至多 3 个空格缩进，然后是反引号。返回（反引号个数，其后的内容）。
fn fence_line(line: &str) -> Option<(usize, &str)> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let indent = line.bytes().take_while(|b| *b == b' ').count();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let ticks = rest.bytes().take_while(|b| *b == b'`').count();
    if ticks < 3 {
        return None;
    }
    Some((ticks, &rest[ticks..]))
}

/// 在最后 [`SCAN_MAX_BYTES`] 字节里找最后一个完整块。窗口起点落在码点边界上；
/// 起点若在一行中间，这半行不参与（不会被当成开始围栏）。
///
/// 只扫一遍，像 CommonMark 那样带围栏状态：块外遇到 `anycon-output` 开始围栏就进块并记下反引号数；
/// 块内只认结束围栏，块里的内容行不会开新块；结束后这个块成为最新的完整块。
/// 到末尾还没关的开始围栏不产生块，更早的完整块仍然有效。耗时与文字长度成正比：文字是 agent 写的。
fn locate(text: &str) -> Option<Block> {
    let mut window = text.len().saturating_sub(SCAN_MAX_BYTES);
    while !text.is_char_boundary(window) {
        window += 1;
    }
    let mut pos = window;
    if window > 0 && text.as_bytes()[window - 1] != b'\n' {
        pos = text[window..].find('\n').map_or(text.len(), |i| window + i + 1);
    }
    let mut best: Option<Block> = None;
    // 块内：（开始围栏行首、内容起点、反引号数）
    let mut open: Option<(usize, usize, usize)> = None;
    while pos < text.len() {
        let next = text[pos..].find('\n').map_or(text.len(), |i| pos + i + 1);
        let end = if text.as_bytes()[next - 1] == b'\n' { next - 1 } else { next };
        if let Some((fence_start, content_start, ticks)) = open {
            if fence_line(&text[pos..end]).is_some_and(|(n, tail)| n >= ticks && tail.trim().is_empty()) {
                best = Some(Block { open_start: fence_start, content_start, content_end: pos, close_end: next });
                open = None;
            }
        } else if let Some((ticks, info)) = fence_line(&text[pos..end]) {
            if info.trim_end() == INFO {
                open = Some((pos, next, ticks));
            }
        }
        pos = next;
    }
    best
}

/// 最后 [`SCAN_MAX_BYTES`] 字节里最后一个完整 `anycon-output` 块的内容（围栏行之间的行）。
/// 没有结束围栏的开始围栏不算；更早的完整块仍然有效。
pub fn find_block(text: &str) -> Option<&str> {
    let b = locate(text)?;
    let content = &text[b.content_start..b.content_end];
    let content = content.strip_suffix('\n').unwrap_or(content);
    Some(content.strip_suffix('\r').unwrap_or(content))
}

/// 把块的内容按声明校验成字段值。只保留声明的字段；文字在码点边界截断。
pub fn parse_outputs(
    block: &str,
    decl: &BTreeMap<String, FlowOutput>,
) -> Result<BTreeMap<String, Value>, OutputProblem> {
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(block) else {
        return Err(OutputProblem::Json);
    };
    let mut out = BTreeMap::new();
    for (name, spec) in decl {
        let bad = || OutputProblem::Field(name.clone());
        let v = obj.get(name).ok_or_else(bad)?;
        let checked = match spec {
            FlowOutput::Enum { values } => match v.as_str() {
                Some(s) if values.iter().any(|x| x == s) => v.clone(),
                _ => return Err(bad()),
            },
            FlowOutput::Number => {
                if !v.is_number() {
                    return Err(bad());
                }
                v.clone()
            }
            FlowOutput::Text { max_bytes } => {
                let s = v.as_str().ok_or_else(bad)?;
                let max = max_bytes.map_or(TEXT_DEFAULT_MAX_BYTES, |m| m as usize);
                Value::String(truncate_at_boundary(s, max).to_string())
            }
            FlowOutput::List { max_items, fields } => {
                let items = v.as_array().filter(|a| a.len() <= *max_items as usize).ok_or_else(bad)?;
                let mut kept = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    let k = i + 1;
                    let o = item.as_object().ok_or_else(|| OutputProblem::Field(format!("{name}[{k}]")))?;
                    let mut m = Map::new();
                    for f in fields {
                        let s = o
                            .get(f)
                            .and_then(Value::as_str)
                            .ok_or_else(|| OutputProblem::Field(format!("{name}[{k}].{f}")))?;
                        m.insert(f.clone(), Value::String(truncate_at_boundary(s, LIST_FIELD_MAX_BYTES).to_string()));
                    }
                    kept.push(Value::Object(m));
                }
                Value::Array(kept)
            }
            FlowOutput::Unknown => return Err(bad()),
        };
        out.insert(name.clone(), checked);
    }
    Ok(out)
}

/// `turns_newest_first`：这次执行每一轮的最后一个文字块，最新的在前。`decl` 为空时直接返回 `(None, 空)`，不看文字。
/// 否则取第一个含完整块的轮来校验，返回它的下标和字段值；都没有就是 [`OutputProblem::Missing`]。
pub fn extract(
    turns_newest_first: &[&str],
    decl: &BTreeMap<String, FlowOutput>,
) -> Result<(Option<usize>, BTreeMap<String, Value>), OutputProblem> {
    if decl.is_empty() {
        return Ok((None, BTreeMap::new()));
    }
    let (i, block) = turns_newest_first
        .iter()
        .enumerate()
        .find_map(|(i, t)| find_block(t).map(|b| (i, b)))
        .ok_or(OutputProblem::Missing)?;
    Ok((Some(i), parse_outputs(block, decl)?))
}

/// 一轮的文字去掉最后一个完整输出块（含围栏行）、去掉首尾空白。
fn without_block(text: &str) -> String {
    let rest = match locate(text) {
        Some(b) => format!("{}{}", &text[..b.open_start], &text[b.close_end..]),
        None => text.to_string(),
    };
    rest.trim().to_string()
}

/// 这一步的报告，取开头 [`REPORT_MAX_BYTES`] 字节。`from` 是 [`extract`] 取到输出的那一轮（在范围内时）：
/// 报告取自它。否则取最新的、去掉块之后不为空的一轮；都没有就是空报告。
///
/// 调用方传什么（docs/spec/daemon.md § 29.8）：有 `from` 时传和 [`extract`] 同一份全部轮次；没有声明输出时只传 daemon
/// 发消息开的轮次（第一条消息、补要、续做），不传 agent 自己开的轮次：后台任务结束后 agent 多开的那一轮常常只说一句
/// 「任务完成了」，不能让它顶掉真正的总结。
pub fn report(turns_newest_first: &[&str], from: Option<usize>) -> Report {
    let rest = match from.and_then(|i| turns_newest_first.get(i)) {
        Some(t) => without_block(t),
        None => turns_newest_first.iter().map(|t| without_block(t)).find(|t| !t.is_empty()).unwrap_or_default(),
    };
    let cut = truncate_at_boundary(&rest, REPORT_MAX_BYTES);
    Report { truncated: cut.len() < rest.len(), text: cut.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decl() -> BTreeMap<String, FlowOutput> {
        let mut d = BTreeMap::new();
        d.insert("verdict".to_string(), FlowOutput::Enum { values: vec!["pass".into(), "fail".into()] });
        d.insert("notes".to_string(), FlowOutput::Text { max_bytes: Some(10) });
        d
    }

    fn list_decl(max_items: u32) -> BTreeMap<String, FlowOutput> {
        let mut d = BTreeMap::new();
        d.insert("items".to_string(), FlowOutput::List { max_items, fields: vec!["title".into(), "body".into()] });
        d
    }

    const OK: &str = "```anycon-output\n{\"verdict\": \"pass\", \"notes\": \"hi\"}\n```";

    #[test]
    fn finds_block_at_end_of_long_reply() {
        let text = format!("{}\n\n{OK}\n", "work done.\n".repeat(5000));
        assert_eq!(find_block(&text), Some("{\"verdict\": \"pass\", \"notes\": \"hi\"}"));
    }

    #[test]
    fn later_block_wins_over_example() {
        let text =
            "Example:\n```anycon-output\n{\"verdict\": \"fail\"}\n```\nreal:\n```anycon-output\n{\"a\": 1}\n```\n";
        assert_eq!(find_block(text), Some("{\"a\": 1}"));
    }

    #[test]
    fn unclosed_later_block_is_ignored() {
        let text = "```anycon-output\n{\"a\": 1}\n```\nthen\n```anycon-output\n{\"b\": 2}\n";
        assert_eq!(find_block(text), Some("{\"a\": 1}"));
    }

    #[test]
    fn fence_variants() {
        assert_eq!(
            find_block("````anycon-output\n{\"a\": 1}\n```\n{\"b\": 2}\n````"),
            Some("{\"a\": 1}\n```\n{\"b\": 2}")
        );
        assert_eq!(find_block("   ```anycon-output  \n{\"a\": 1}\n  ```  \n"), Some("{\"a\": 1}"));
        assert_eq!(find_block("    ```anycon-output\n{\"a\": 1}\n```"), None);
        assert_eq!(find_block("```anycon-output extra\n{}\n```"), None);
        assert_eq!(find_block("```anycon-output\r\n{\"a\": 1}\r\n```\r\n"), Some("{\"a\": 1}"));
        assert_eq!(find_block("```json\n{}\n```"), None);
    }

    #[test]
    fn missing_when_no_block() {
        assert_eq!(extract(&["nothing here", "```anycon-output\n{}"], &decl()), Err(OutputProblem::Missing));
        assert_eq!(extract(&[], &decl()), Err(OutputProblem::Missing));
    }

    #[test]
    fn json_problems() {
        assert_eq!(parse_outputs("not json", &decl()), Err(OutputProblem::Json));
        assert_eq!(parse_outputs("[1]", &decl()), Err(OutputProblem::Json));
        assert_eq!(parse_outputs("", &decl()), Err(OutputProblem::Json));
    }

    #[test]
    fn field_problems() {
        let f = |s: &str| Err(OutputProblem::Field(s.to_string()));
        assert_eq!(parse_outputs("{\"notes\": \"x\"}", &decl()), f("verdict"));
        assert_eq!(parse_outputs("{\"verdict\": \"maybe\", \"notes\": \"x\"}", &decl()), f("verdict"));
        assert_eq!(parse_outputs("{\"verdict\": 1, \"notes\": \"x\"}", &decl()), f("verdict"));
        assert_eq!(parse_outputs("{\"verdict\": \"pass\", \"notes\": 3}", &decl()), f("notes"));
        let mut n = BTreeMap::new();
        n.insert("n".to_string(), FlowOutput::Number);
        assert_eq!(parse_outputs("{\"n\": \"3\"}", &n), f("n"));
        assert_eq!(parse_outputs("{\"n\": 3.5}", &n).unwrap()["n"], serde_json::json!(3.5));
        let mut u = BTreeMap::new();
        u.insert("u".to_string(), FlowOutput::Unknown);
        assert_eq!(parse_outputs("{\"u\": 1}", &u), f("u"));
        let l = list_decl(2);
        assert_eq!(parse_outputs("{\"items\": {}}", &l), f("items"));
        assert_eq!(
            parse_outputs("{\"items\": [{\"title\":\"a\",\"body\":\"b\"},{\"title\":\"a\",\"body\":\"b\"},{}]}", &l),
            f("items")
        );
        assert_eq!(parse_outputs("{\"items\": [{\"title\":\"a\",\"body\":\"b\"}, 5]}", &l), f("items[2]"));
        assert_eq!(parse_outputs("{\"items\": [{\"title\":\"a\"}]}", &l), f("items[1].body"));
        assert_eq!(parse_outputs("{\"items\": [{\"title\":\"a\",\"body\":2}]}", &l), f("items[1].body"));
        assert_eq!(parse_outputs("{\"items\": []}", &l).unwrap()["items"], serde_json::json!([]));
    }

    #[test]
    fn first_problem_in_map_order() {
        // notes 在 verdict 之前
        assert_eq!(parse_outputs("{}", &decl()), Err(OutputProblem::Field("notes".into())));
    }

    #[test]
    fn truncates_at_char_boundary() {
        // 10 字节上限：9 个 ASCII + 一个 3 字节字符，只能留下 9 个
        let json = serde_json::json!({"verdict": "pass", "notes": "aaaaaaaaa字b"}).to_string();
        assert_eq!(parse_outputs(&json, &decl()).unwrap()["notes"], "aaaaaaaaa");
        let long = "字".repeat(1000);
        let json = serde_json::json!({"items": [{"title": long, "body": "x"}]}).to_string();
        let got = parse_outputs(&json, &list_decl(1)).unwrap();
        // 2048 / 3 = 682 个码点
        assert_eq!(got["items"][0]["title"].as_str().unwrap().len(), 682 * 3);
    }

    #[test]
    fn extra_keys_are_dropped() {
        let json = "{\"verdict\": \"pass\", \"notes\": \"n\", \"extra\": 1}";
        let got = parse_outputs(json, &decl()).unwrap();
        assert_eq!(got.keys().collect::<Vec<_>>(), ["notes", "verdict"]);
        let l = list_decl(1);
        let got = parse_outputs("{\"items\": [{\"title\":\"a\",\"body\":\"b\",\"z\":\"c\"}]}", &l).unwrap();
        assert_eq!(got["items"], serde_json::json!([{"title": "a", "body": "b"}]));
    }

    #[test]
    fn extract_falls_back_to_older_turn() {
        let (i, got) = extract(&["Background task finished.", OK, "older"], &decl()).unwrap();
        assert_eq!(i, Some(1));
        assert_eq!(got["verdict"], "pass");
        // 最新一轮有块时只看它
        let newer = "```anycon-output\n{\"verdict\": \"fail\", \"notes\": \"\"}\n```";
        assert_eq!(extract(&[newer, OK], &decl()).unwrap().1["verdict"], "fail");
    }

    #[test]
    fn extract_with_empty_decl_ignores_text() {
        assert_eq!(extract(&["```anycon-output\nbroken\n```"], &BTreeMap::new()), Ok((None, BTreeMap::new())));
        assert_eq!(extract(&[], &BTreeMap::new()), Ok((None, BTreeMap::new())));
    }

    #[test]
    fn scan_window_is_last_mebibyte() {
        let block = "```anycon-output\n{\"a\": 1}\n```\n";
        let early = format!("{block}{}", "x\n".repeat(SCAN_MAX_BYTES / 2 + 10));
        assert_eq!(find_block(&early), None);
        let inside = format!("{}{block}", "x\n".repeat(SCAN_MAX_BYTES / 4));
        assert_eq!(find_block(&inside), Some("{\"a\": 1}"));
        // 窗口起点落在多字节字符中间也不会 panic
        let multi = format!("{}\n{block}", "字".repeat(SCAN_MAX_BYTES / 3));
        assert_eq!(find_block(&multi), Some("{\"a\": 1}"));
    }

    #[test]
    fn report_removes_block_and_trims() {
        let r = report(&[&format!("\n  Done: fixed it.\n\n{OK}\n\n")], None);
        assert_eq!(r, Report { text: "Done: fixed it.".into(), truncated: false });
        let r = report(&["before\n```anycon-output\n{}\n```\nafter"], None);
        assert_eq!(r.text, "before\nafter");
        assert_eq!(report(&["  no block  "], None).text, "no block");
        assert_eq!(report(&[], None).text, "");
    }

    #[test]
    fn report_comes_from_the_turn_with_the_outputs() {
        let turns = ["The background task finished.".to_string(), format!("Summary of the work.\n{OK}")];
        let refs: Vec<&str> = turns.iter().map(String::as_str).collect();
        let (from, _) = extract(&refs, &decl()).unwrap();
        assert_eq!(report(&refs, from).text, "Summary of the work.");
        // 越界的下标当没给
        assert_eq!(report(&refs, Some(9)).text, "The background task finished.");
    }

    #[test]
    fn report_without_outputs_skips_blank_newest_turns() {
        let turns = ["  \n", OK, "Real summary."];
        // 第二轮只有块，去掉之后为空，也跳过
        assert_eq!(report(&turns, None).text, "Real summary.");
    }

    #[test]
    fn repeated_openings_are_linear() {
        // 不断言耗时（负载高时会误报）：平方级的实现在 debug 下要跑几分钟，靠测试超时就能发现。
        let opens = "```anycon-output\n".repeat(SCAN_MAX_BYTES / 17);
        assert_eq!(find_block(&opens), None);
        assert!(report(&[&opens], None).truncated);
        let pairs = "```anycon-output\n```\n".repeat(SCAN_MAX_BYTES / 21);
        assert_eq!(find_block(&pairs), Some(""));
    }

    #[test]
    fn opening_line_inside_a_block_does_not_start_a_new_block() {
        let text = "```anycon-output\n```anycon-output\n{\"a\": 1}\n```\n";
        assert_eq!(find_block(text), Some("```anycon-output\n{\"a\": 1}"));
    }

    #[test]
    fn lone_cr_is_not_a_line_break_before_the_info_string() {
        assert_eq!(find_block("```\ranycon-output\n{}\n```"), None);
    }

    #[test]
    fn window_starting_inside_an_opening_line_does_not_open() {
        // 窗口起点正好落在 "``````anycon-output" 的第四个反引号上：剩下的半行看起来是开始围栏
        let line = "``````anycon-output";
        let head = "\n{\"a\": 1}\n``````\n";
        // 窗口起点 = 总长 - SCAN_MAX_BYTES = 第四个反引号的位置，所以开始围栏行之后正好还剩 SCAN_MAX_BYTES - 16 字节
        let filler = "y".repeat(SCAN_MAX_BYTES - (line.len() - 3) - head.len());
        let text = format!("x\n{line}{head}{filler}");
        assert_eq!(text.len() - SCAN_MAX_BYTES, 2 + 3);
        assert_eq!(find_block(&text), None);
        // 对照：窗口再往前一点，整行都在窗口里，块被找到
        let text = format!("x\n{line}{head}{}", &filler[3..]);
        assert_eq!(find_block(&text), Some("{\"a\": 1}"));
    }

    #[test]
    fn report_truncates_at_char_boundary() {
        // 4095 个 ASCII 后接 3 字节字符：4096 落在字符中间
        let text = format!("{}字tail", "a".repeat(REPORT_MAX_BYTES - 1));
        let r = report(&[&text], None);
        assert!(r.truncated);
        assert_eq!(r.text.len(), REPORT_MAX_BYTES - 1);
        let exact = "b".repeat(REPORT_MAX_BYTES);
        assert!(!report(&[&exact], None).truncated);
    }
}
