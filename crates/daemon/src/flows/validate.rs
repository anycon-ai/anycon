//! 流程定义的校验（docs/spec/daemon.md § 30.3）。
//!
//! [`check`] 是纯函数：不读时钟、不做 I/O，同一份输入总是得到同样顺序的问题，任何输入都不会 panic
//! （算术一律饱和）。`flow.validate`、`flow.put` 和 `flow.start` 以后共用它。
//! 它不看 `id`、`builtin`、`created_ms`、`updated_ms`、`bounds`、`warnings` 和 `errors`。
//!
//! 问题的顺序：先是整份定义的检查（格式、名字、角色、大小），再按定义里从上到下（先序）逐个步骤和构件，
//! 最后是最坏派发次数。

use std::collections::{BTreeMap, HashMap, HashSet};

use anycon_protocol::*;

use crate::config::is_line_break_or_control;

/// 角色数量上限（下限是 1）。
pub const MAX_ROLES: usize = 8;
/// 标识符（id、角色名、输出字段名、枚举取值）的最大字符数。
pub const MAX_IDENT_CHARS: usize = 32;
/// `Flow.name`、`title` 的最大码点数。
pub const MAX_NAME_CHARS: usize = 80;
/// 角色 `label` 的最大码点数。
pub const MAX_ROLE_LABEL_CHARS: usize = 40;
/// 角色 `agent` / `model` / `thinking` / `mode` 的最大字节数。
pub const MAX_ROLE_FIELD_BYTES: usize = 200;
/// 步骤和构件合计的上限（所有种类、所有层级）。
pub const MAX_NODES: usize = 64;
/// 整份定义序列化之后的上限。
pub const MAX_FLOW_BYTES: usize = 128 * 1024;
/// `loop` / `map` / `choice` / `parallel` 的嵌套层数上限（顶层 body 里的算第 1 层）。
pub const MAX_NESTING: usize = 4;
/// `prompt` 的最大字节数。
pub const MAX_PROMPT_BYTES: usize = 8192;
/// `retries` 的上限。
pub const MAX_RETRIES: u32 = 3;
/// 一个 `agent` 或 `judge` 步骤的 `inputs` 数量上限。
pub const MAX_INPUTS: usize = 8;
/// 输入 `label` 的最大码点数。
pub const MAX_INPUT_LABEL_CHARS: usize = 60;
/// 一个 `agent` 步骤声明的输出字段数量上限。
pub const MAX_OUTPUTS: usize = 8;
/// 枚举取值个数的范围。
pub const ENUM_VALUES: std::ops::RangeInclusive<usize> = 2..=8;
/// `text` 的缺省 `max_bytes`。
pub const DEFAULT_TEXT_BYTES: u64 = 4096;
/// `text.max_bytes` 的上限。
pub const MAX_TEXT_BYTES: u32 = 16384;
/// `list.max_items` 的上限。
pub const MAX_LIST_ITEMS: u32 = 50;
/// `list.fields` 个数的范围。
pub const LIST_FIELDS: std::ops::RangeInclusive<usize> = 1..=6;
/// `list` 里每个字段按多少字节计入输出大小。
pub const LIST_FIELD_BYTES: u64 = 2048;
/// 枚举和数字输出各按多少字节计入输出大小。
pub const SCALAR_OUTPUT_BYTES: u64 = 64;
/// 一个步骤声明的各个输出合计大小上限。
pub const MAX_OUTPUTS_BYTES: u64 = 128 * 1024;
/// `gate.note` 的最大字节数。
pub const MAX_NOTE_BYTES: usize = 1024;
/// `loop.max` 的上限。
pub const MAX_LOOP_ROUNDS: u32 = 20;
/// `map.max` 的上限。
pub const MAX_MAP_ITEMS: u32 = 50;
/// `loop.until` 和 `choice` 分支的 `when` 里比较个数的范围。
pub const UNTIL_TESTS: std::ops::RangeInclusive<usize> = 1..=4;
/// 最坏派发次数的上限。
pub const MAX_DISPATCHES: u64 = 1000;
/// 同时执行的最坏上界。
pub const MAX_PARALLEL: u64 = 16;
/// `loop` / `map` / `choice` / `parallel` 嵌套的硬上限：超过它就只报一个 `size`，不再往下检查，也不序列化（深层序列化会递归）。
pub const HARD_NESTING: usize = 16;

/// 校验结果。`bounds` 只在没有错误时有值。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Validation {
    pub errors: Vec<FlowIssue>,
    pub warnings: Vec<FlowIssue>,
    pub bounds: Option<FlowBounds>,
}

/// 校验一份流程定义。
pub fn check(flow: &Flow) -> Validation {
    let mut v = Validator::default();
    let stats = stats(&flow.body);
    let too_big = v.flow_level(flow, &stats);
    if too_big {
        // 超出大小上限的输入不再逐个检查，工作量因此有界。
        return Validation { errors: v.errors, warnings: v.warnings, bounds: None };
    }
    let mut entries = Vec::new();
    collect(&flow.body, &[], &[], &mut entries);
    let mut ids: HashMap<&str, usize> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        if let Some(id) = e.node.id() {
            if is_ident(id) {
                ids.entry(id).or_insert(i);
            }
        }
    }
    let roles: HashSet<&str> = flow.roles.keys().map(String::as_str).collect();
    let mut scope = Scope { roles: &roles, entries: &entries, ids: &ids, gate_ty: vec![None; entries.len()] };
    // review gate 的 `approved` 类型按定义顺序算一遍存起来：gate 只能引用排在它前面的步骤，一遍就够。
    for (i, e) in entries.iter().enumerate() {
        if let FlowNode::Gate { form: FlowGateForm::Review, of: Some(of), .. } = e.node {
            scope.gate_ty[i] = scope.resolve(of, i, false).map(|(ty, _)| ty);
        }
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for i in 0..entries.len() {
        v.node(&scope, i, &mut seen);
    }
    let mut out = Validation { errors: v.errors, warnings: v.warnings, bounds: None };
    if out.errors.is_empty() {
        let n = worst_case(&flow.body, false);
        if n > MAX_DISPATCHES {
            out.errors.push(issue(None, FlowIssueCode::TooManyDispatches, "body"));
        }
        let parallel = worst_parallel(&flow.body).max(1);
        if parallel > MAX_PARALLEL {
            out.errors.push(issue(None, FlowIssueCode::TooParallel, "body"));
        }
        if out.errors.is_empty() {
            out.bounds = Some(FlowBounds {
                max_dispatches: n as u32,
                max_parallel: parallel as u32,
                max_judge_calls: worst_case(&flow.body, true) as u32,
            });
        }
    }
    out
}

/// 结构统计。
pub(crate) struct Stats {
    /// 步骤和构件合计（所有种类、所有层级）。
    pub(crate) nodes: usize,
    /// `loop` / `map` / `choice` / `parallel` 嵌套的最大层数。
    pub(crate) depth: usize,
}

/// 用显式的栈统计，任意深、任意宽的输入都不会爬调用栈。
pub(crate) fn stats(body: &[FlowNode]) -> Stats {
    let mut st = Stats { nodes: 0, depth: 0 };
    let mut stack: Vec<(&[FlowNode], usize)> = vec![(body, 0)];
    while let Some((nodes, depth)) = stack.pop() {
        st.depth = st.depth.max(depth);
        st.nodes = st.nodes.saturating_add(nodes.len());
        for n in nodes {
            if let FlowNode::Loop { body, .. } | FlowNode::Map { body, .. } = n {
                stack.push((body, depth + 1));
            } else if let FlowNode::Choice { branches, otherwise, .. } = n {
                stack.push((otherwise, depth + 1));
                stack.extend(branches.iter().map(|b| (b.body.as_slice(), depth + 1)));
            } else if let FlowNode::Parallel { branches, .. } = n {
                // 分支缺失的非法构件本身也占一层，硬上限仍然生效。
                st.depth = st.depth.max(depth + 1);
                stack.extend(branches.iter().map(|b| (b.body.as_slice(), depth + 1)));
            }
        }
    }
    st
}

/// 参与大小检查的字段：不含 `id`、时间戳、`bounds` 和 `warnings`，它们是 daemon 的或被忽略的。
#[derive(serde::Serialize)]
struct SizeView<'a> {
    name: &'a str,
    format: u32,
    roles: &'a BTreeMap<String, FlowRole>,
    body: &'a [FlowNode],
}

/// 写进 issue 的用户起的名字：只有合法标识符才原样给出，否则不给（`node`）或换成 `?`（`field` 里）。
pub(crate) fn name_in_field(name: &str) -> &str {
    if is_ident(name) {
        name
    } else {
        "?"
    }
}

// ---------------- 文字规则 ----------------

/// 去掉首尾空白后非空、至多 `max` 个码点、不含换行和控制字符。
fn single_line(s: &str, max: usize) -> bool {
    let t = s.trim();
    !t.is_empty() && t.chars().count() <= max && !t.chars().any(is_line_break_or_control)
}

/// 匹配 `[a-z0-9_]{1,32}`。
fn is_ident(s: &str) -> bool {
    let n = s.chars().count();
    (1..=MAX_IDENT_CHARS).contains(&n) && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// 检查命令名还允许连字符（§ 30.18）。
pub(crate) fn check_name(s: &str) -> bool {
    (1..=MAX_IDENT_CHARS).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

/// 角色的 agent / model / thinking / mode：非空、不超长、没有换行和控制字符。
fn role_field_ok(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= MAX_ROLE_FIELD_BYTES && !s.chars().any(is_line_break_or_control)
}

fn distinct_idents(items: &[String]) -> bool {
    let set: HashSet<&str> = items.iter().map(String::as_str).collect();
    set.len() == items.len() && items.iter().all(|s| is_ident(s))
}

fn issue(node: Option<&str>, code: FlowIssueCode, field: impl Into<String>) -> FlowIssue {
    FlowIssue { node: node.filter(|n| is_ident(n)).map(str::to_string), code, field: Some(field.into()) }
}

// ---------------- 结构 ----------------

/// 先序展开后的一个节点。
struct Entry<'a> {
    node: &'a FlowNode,
    /// 所属的外层（只会是 `loop` / `map`）。
    parent: Option<usize>,
    /// 外层链，从外到里，不含自己。
    chain: Vec<usize>,
    /// 分支只限制同一轮的可见性，不改变所属块。记录构件的先序编号和分支序号。
    choices: Vec<(usize, usize)>,
    /// 是否处于并行车道里，包含更深层的块和分支。
    in_lane: bool,
}

fn collect<'a>(nodes: &'a [FlowNode], chain: &[usize], choices: &[(usize, usize)], out: &mut Vec<Entry<'a>>) {
    for n in nodes {
        let idx = out.len();
        let in_lane = chain.iter().any(|&i| matches!(out[i].node, FlowNode::Map { parallel, .. } if *parallel > 1))
            || choices.iter().any(|&(i, _)| matches!(out[i].node, FlowNode::Parallel { .. }));
        out.push(Entry {
            node: n,
            parent: chain.last().copied(),
            chain: chain.to_vec(),
            choices: choices.to_vec(),
            in_lane,
        });
        if let FlowNode::Loop { body, .. } | FlowNode::Map { body, .. } = n {
            let mut c = chain.to_vec();
            c.push(idx);
            collect(body, &c, choices, out);
        } else if let FlowNode::Choice { branches, otherwise, .. } = n {
            for (i, body) in branches.iter().map(|b| &b.body).chain([otherwise]).enumerate() {
                let mut path = choices.to_vec();
                path.push((idx, i));
                collect(body, chain, &path, out);
            }
        } else if let FlowNode::Parallel { branches, .. } = n {
            for (i, branch) in branches.iter().enumerate() {
                let mut path = choices.to_vec();
                path.push((idx, i));
                collect(&branch.body, chain, &path, out);
            }
        }
    }
}

/// 同一个 choice 或 parallel 的不同分支不能在同一轮互相引用（§ 30.3）。路径的每一项是构件的先序编号和分支序号。
pub(super) fn different_branches(a: &[(usize, usize)], b: &[(usize, usize)]) -> bool {
    a.iter().any(|(id, branch)| b.iter().any(|(other, index)| id == other && branch != index))
}

struct Scope<'a> {
    roles: &'a HashSet<&'a str>,
    entries: &'a [Entry<'a>],
    /// 合法 id 到它第一次出现的位置。
    ids: &'a HashMap<&'a str, usize>,
    /// 每个 review gate 的 `approved` 的类型，按位置存放。
    gate_ty: Vec<Option<Ty<'a>>>,
}

/// 引用指向的字段的类型。
#[derive(Clone, Copy)]
enum Ty<'a> {
    Enum(&'a [String]),
    Options(&'a [FlowOption]),
    Result,
    Number,
    Text,
    List(u32),
    /// 这个版本不认识的输出类型：能被引用，但不能比较，也不是列表。
    Other,
}

fn out_ty(o: &FlowOutput) -> Ty<'_> {
    match o {
        FlowOutput::Enum { values } => Ty::Enum(values),
        FlowOutput::Number => Ty::Number,
        FlowOutput::Text { .. } => Ty::Text,
        FlowOutput::List { max_items, .. } => Ty::List(*max_items),
        FlowOutput::Unknown => Ty::Other,
    }
}

impl<'a> Scope<'a> {
    /// 目标步骤的声明输出或固定输出。
    fn field_ty(&self, target: usize, field: &str) -> Option<Ty<'a>> {
        match self.entries[target].node {
            FlowNode::Agent { outputs, .. } => outputs.get(field).map(out_ty),
            FlowNode::Gate { form: FlowGateForm::Review, .. } if field == "approved" => self.gate_ty[target],
            FlowNode::Gate { form: FlowGateForm::Question, options, .. } => match field {
                "answer" => Some(Ty::Text),
                "choice" if !options.is_empty() => Some(Ty::Options(options)),
                _ => None,
            },
            FlowNode::Check { .. } if field == "result" => Some(Ty::Result),
            FlowNode::Check { .. } if field == "output" => Some(Ty::Text),
            FlowNode::Judge { values, .. } if field == "value" => Some(Ty::Enum(values)),
            FlowNode::Judge { .. } if field == "reason" => Some(Ty::Text),
            _ => None,
        }
    }

    /// 按「能引用什么」解析 `from` 处的引用；`prev_round` 为真时还允许同一个 `loop` 体内往后或跨分支引用（上一轮）。
    fn resolve(&self, r: &FlowRef, from: usize, prev_round: bool) -> Option<(Ty<'a>, usize)> {
        let target = *self.ids.get(r.step.as_str())?;
        if target == from {
            return None;
        }
        let (t, f) = (&self.entries[target], &self.entries[from]);
        let visible = if target < from && !different_branches(&t.choices, &f.choices) {
            f.chain.starts_with(&t.chain)
        } else {
            prev_round
                && t.parent.is_some()
                && t.parent == f.parent
                && matches!(self.entries[t.parent?].node, FlowNode::Loop { .. })
        };
        if !visible {
            return None;
        }
        self.field_ty(target, &r.field).map(|ty| (ty, target))
    }

    /// `loop.until` 里的引用：只能指向直接在这个 `loop` 体里的步骤。
    fn resolve_until(&self, r: &FlowRef, loop_idx: usize) -> Option<Ty<'a>> {
        let target = *self.ids.get(r.step.as_str())?;
        if self.entries[target].parent != Some(loop_idx) {
            return None;
        }
        self.field_ty(target, &r.field)
    }
}

// ---------------- 校验 ----------------

#[derive(Default)]
struct Validator {
    errors: Vec<FlowIssue>,
    warnings: Vec<FlowIssue>,
}

impl Validator {
    fn err(&mut self, node: Option<&str>, code: FlowIssueCode, field: impl Into<String>) {
        self.errors.push(issue(node, code, field));
    }

    /// 整份定义的检查；返回 `true` 表示输入超出大小上限，不必再逐个检查步骤。
    fn flow_level(&mut self, flow: &Flow, stats: &Stats) -> bool {
        if flow.format != FLOW_FORMAT {
            self.err(None, FlowIssueCode::Format, "format");
        }
        if !single_line(&flow.name, MAX_NAME_CHARS) {
            self.err(None, FlowIssueCode::Field, "name");
        }
        let roles_ok = (1..=MAX_ROLES).contains(&flow.roles.len());
        if !roles_ok {
            self.err(None, FlowIssueCode::Size, "roles");
        }
        // 角色太多时不逐个检查，工作量因此有界。
        if flow.roles.len() <= MAX_ROLES {
            for (name, role) in &flow.roles {
                self.role(&flow.roles, name, role);
            }
        }
        if flow.body.is_empty() {
            self.err(None, FlowIssueCode::Empty, "body");
        }
        let too_deep = stats.depth > HARD_NESTING;
        let mut too_big = too_deep;
        if stats.nodes > MAX_NODES || too_deep {
            self.err(None, FlowIssueCode::Size, "body");
            too_big = true;
        }
        // 太深的定义不序列化（深层序列化会递归）。
        if !too_deep {
            let view = SizeView { name: &flow.name, format: flow.format, roles: &flow.roles, body: &flow.body };
            if serde_json::to_vec(&view).is_ok_and(|b| b.len() > MAX_FLOW_BYTES) {
                self.err(None, FlowIssueCode::Size, "flow");
                too_big = true;
            }
        }
        too_big
    }

    fn role(&mut self, roles: &BTreeMap<String, FlowRole>, name: &str, role: &FlowRole) {
        let shown = name_in_field(name);
        if !is_ident(name) {
            self.err(None, FlowIssueCode::Role, format!("roles.{shown}"));
        }
        if role.label.as_deref().is_some_and(|l| !single_line(l, MAX_ROLE_LABEL_CHARS)) {
            self.err(None, FlowIssueCode::Field, format!("roles.{shown}.label"));
        }
        for (field, value) in
            [("agent", &role.agent), ("model", &role.model), ("thinking", &role.thinking), ("mode", &role.mode)]
        {
            if value.as_deref().is_some_and(|s| !role_field_ok(s)) {
                self.err(None, FlowIssueCode::Field, format!("roles.{shown}.{field}"));
            }
        }
        if let Some(target) = &role.differ_from {
            if !differ_from_ok(roles, name, target) {
                self.err(None, FlowIssueCode::Role, format!("roles.{shown}.differ_from"));
            }
        }
    }

    fn node<'a>(&mut self, scope: &Scope<'a>, idx: usize, seen: &mut HashSet<&'a str>) {
        let entry = &scope.entries[idx];
        let node = entry.node;
        let Some(id) = node.id() else {
            self.err(None, FlowIssueCode::Unsupported, "kind");
            return;
        };
        let nid = Some(id);
        // 写法不对和重复各只报一次
        if !is_ident(id) || seen.contains(id) {
            self.err(nid, FlowIssueCode::Id, "id");
        }
        seen.insert(id);
        let title = match node {
            FlowNode::Agent { title, .. }
            | FlowNode::Gate { title, .. }
            | FlowNode::Check { title, .. }
            | FlowNode::Judge { title, .. }
            | FlowNode::Choice { title, .. }
            | FlowNode::Parallel { title, .. }
            | FlowNode::Loop { title, .. }
            | FlowNode::Map { title, .. } => title,
            FlowNode::Unknown => &None,
        };
        if title.as_deref().is_some_and(|t| !single_line(t, MAX_NAME_CHARS)) {
            self.err(nid, FlowIssueCode::Field, "title");
        }
        if matches!(
            node,
            FlowNode::Loop { .. } | FlowNode::Map { .. } | FlowNode::Choice { .. } | FlowNode::Parallel { .. }
        ) && entry.chain.len() + entry.choices.len() >= MAX_NESTING
        {
            self.err(
                nid,
                FlowIssueCode::Size,
                if matches!(node, FlowNode::Choice { .. } | FlowNode::Parallel { .. }) { "branches" } else { "body" },
            );
        }
        match node {
            FlowNode::Agent { role, prompt, inputs, outputs, changes, retries, .. } => {
                self.agent(scope, idx, id, role, prompt, inputs, outputs, *changes, *retries);
            }
            FlowNode::Gate { form, of, note, options, .. } => {
                self.gate(scope, idx, id, *form, of.as_ref(), note.as_deref());
                self.options(nid, *form, options);
            }
            FlowNode::Check { name, .. } => {
                if !check_name(name) {
                    self.err(nid, FlowIssueCode::Field, "name");
                }
            }
            FlowNode::Judge { question, values, retries, inputs, .. } => {
                if question.trim().is_empty() || question.len() > 2048 {
                    self.err(nid, FlowIssueCode::Field, "question");
                }
                if !ENUM_VALUES.contains(&values.len()) || !distinct_idents(values) {
                    self.err(nid, FlowIssueCode::Field, "values");
                }
                if *retries > MAX_RETRIES {
                    self.err(nid, FlowIssueCode::Field, "retries");
                }
                self.inputs(scope, idx, nid, inputs);
            }
            FlowNode::Choice { branches, otherwise, .. } => {
                if !(1..=8).contains(&branches.len()) {
                    self.err(nid, FlowIssueCode::Field, "branches");
                }
                if otherwise.is_empty() && branches.iter().all(|b| b.body.is_empty()) {
                    self.err(nid, FlowIssueCode::Empty, "branches");
                }
                for (i, b) in branches.iter().enumerate() {
                    if b.title.as_deref().is_some_and(|s| !single_line(s, MAX_NAME_CHARS)) {
                        self.err(nid, FlowIssueCode::Field, format!("branches[{i}].title"));
                    }
                    self.condition(nid, &format!("branches[{i}].when"), &b.when, |r| {
                        scope.resolve(r, idx, false).map(|(ty, _)| ty)
                    });
                }
            }
            FlowNode::Loop { max, until, body, .. } => self.loop_node(scope, idx, id, *max, until, body),
            FlowNode::Map { over, max, body, parallel, resolve, .. } => {
                self.map_node(scope, idx, id, over, *max, body);
                if !(1..=8).contains(parallel) {
                    self.err(nid, FlowIssueCode::Field, "parallel");
                }
                if resolve.is_some() && *parallel <= 1 {
                    self.err(nid, FlowIssueCode::Field, "resolve");
                }
                self.resolve(scope, nid, resolve.as_ref());
            }
            FlowNode::Parallel { branches, resolve, .. } => {
                if !(2..=8).contains(&branches.len()) {
                    self.err(nid, FlowIssueCode::Field, "branches");
                }
                for (i, branch) in branches.iter().enumerate() {
                    if branch.title.as_deref().is_some_and(|s| !single_line(s, MAX_NAME_CHARS)) {
                        self.err(nid, FlowIssueCode::Field, format!("branches[{i}].title"));
                    }
                    if branch.body.is_empty() {
                        self.err(nid, FlowIssueCode::Empty, format!("branches[{i}].body"));
                    }
                }
                self.resolve(scope, nid, resolve.as_ref());
            }
            FlowNode::Unknown => {}
        }
    }

    fn resolve(&mut self, scope: &Scope<'_>, node: Option<&str>, resolve: Option<&FlowResolve>) {
        let Some(resolve) = resolve else { return };
        if !scope.roles.contains(resolve.role.as_str()) {
            self.err(node, FlowIssueCode::Role, "resolve.role");
        }
        if resolve.prompt.as_ref().is_some_and(|p| p.len() > MAX_PROMPT_BYTES) {
            self.err(node, FlowIssueCode::Field, "resolve.prompt");
        }
        if resolve.retries > MAX_RETRIES {
            self.err(node, FlowIssueCode::Field, "resolve.retries");
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn agent(
        &mut self,
        scope: &Scope<'_>,
        idx: usize,
        id: &str,
        role: &str,
        prompt: &str,
        inputs: &[FlowInput],
        outputs: &BTreeMap<String, FlowOutput>,
        changes: FlowChanges,
        retries: u32,
    ) {
        let n = Some(id);
        if !scope.roles.contains(role) {
            self.err(n, FlowIssueCode::Role, "role");
        }
        if prompt.trim().is_empty() || prompt.len() > MAX_PROMPT_BYTES {
            self.err(n, FlowIssueCode::Field, "prompt");
        }
        if retries > MAX_RETRIES {
            self.err(n, FlowIssueCode::Field, "retries");
        }
        if changes == FlowChanges::Unknown {
            self.err(n, FlowIssueCode::Unsupported, "changes");
        }
        self.inputs(scope, idx, n, inputs);
        if outputs.len() > MAX_OUTPUTS {
            self.err(n, FlowIssueCode::Size, "outputs");
        }
        let mut total = 0u64;
        for (name, out) in outputs {
            if !is_ident(name) {
                self.err(n, FlowIssueCode::Field, format!("outputs.{}", name_in_field(name)));
            }
            total = total.saturating_add(self.output(n, name, out));
        }
        if total > MAX_OUTPUTS_BYTES {
            self.err(n, FlowIssueCode::Size, "outputs");
        }
    }

    /// 检查一个输出声明，返回它计入输出大小的字节数。
    fn output(&mut self, n: Option<&str>, name: &str, out: &FlowOutput) -> u64 {
        let name = name_in_field(name);
        match out {
            FlowOutput::Enum { values } => {
                if !ENUM_VALUES.contains(&values.len()) || !distinct_idents(values) {
                    self.err(n, FlowIssueCode::Field, format!("outputs.{name}.values"));
                }
                SCALAR_OUTPUT_BYTES
            }
            FlowOutput::Number => SCALAR_OUTPUT_BYTES,
            FlowOutput::Text { max_bytes } => {
                if max_bytes.is_some_and(|m| !(1..=MAX_TEXT_BYTES).contains(&m)) {
                    self.err(n, FlowIssueCode::Field, format!("outputs.{name}.max_bytes"));
                }
                max_bytes.map_or(DEFAULT_TEXT_BYTES, u64::from)
            }
            FlowOutput::List { max_items, fields } => {
                if !(1..=MAX_LIST_ITEMS).contains(max_items) {
                    self.err(n, FlowIssueCode::Field, format!("outputs.{name}.max_items"));
                }
                if !LIST_FIELDS.contains(&fields.len()) || !distinct_idents(fields) {
                    self.err(n, FlowIssueCode::Field, format!("outputs.{name}.fields"));
                }
                u64::from(*max_items).saturating_mul(fields.len() as u64).saturating_mul(LIST_FIELD_BYTES)
            }
            FlowOutput::Unknown => {
                self.err(n, FlowIssueCode::Unsupported, format!("outputs.{name}"));
                0
            }
        }
    }

    fn inputs(&mut self, scope: &Scope<'_>, idx: usize, n: Option<&str>, inputs: &[FlowInput]) {
        if inputs.len() > MAX_INPUTS {
            self.err(n, FlowIssueCode::Size, "inputs");
        }
        for (i, input) in inputs.iter().enumerate() {
            if input.label.as_deref().is_some_and(|l| !single_line(l, MAX_INPUT_LABEL_CHARS)) {
                self.err(n, FlowIssueCode::Field, format!("inputs[{i}].label"));
            }
            if scope.resolve(&input.reference, idx, true).is_none() {
                self.err(n, FlowIssueCode::Ref, format!("inputs[{i}].ref"));
            }
        }
    }

    fn options(&mut self, n: Option<&str>, form: FlowGateForm, options: &[FlowOption]) {
        if options.is_empty() {
            return;
        }
        if form != FlowGateForm::Question || !ENUM_VALUES.contains(&options.len()) {
            self.err(n, FlowIssueCode::Field, "options");
        }
        let mut seen = HashSet::new();
        for (i, o) in options.iter().enumerate() {
            if !is_ident(&o.value) || !seen.insert(&o.value) {
                self.err(n, FlowIssueCode::Field, format!("options[{i}].value"));
            }
            if o.label.as_deref().is_some_and(|s| !single_line(s, MAX_NAME_CHARS)) {
                self.err(n, FlowIssueCode::Field, format!("options[{i}].label"));
            }
        }
    }

    fn gate(
        &mut self,
        scope: &Scope<'_>,
        idx: usize,
        id: &str,
        form: FlowGateForm,
        of: Option<&FlowRef>,
        note: Option<&str>,
    ) {
        let n = Some(id);
        if form == FlowGateForm::Unknown {
            self.err(n, FlowIssueCode::Unsupported, "form");
        }
        if scope.entries[idx].in_lane {
            self.errors.push(FlowIssue {
                node: n.filter(|id| is_ident(id)).map(str::to_owned),
                code: FlowIssueCode::ParallelGate,
                field: None,
            });
        }
        match (form, of) {
            (FlowGateForm::Unknown, _) => {}
            (FlowGateForm::Review, None) => self.err(n, FlowIssueCode::GateOf, "of"),
            (FlowGateForm::Review, Some(r)) => match scope.resolve(r, idx, false) {
                None => self.err(n, FlowIssueCode::Ref, "of"),
                Some((Ty::List(_), _)) => {}
                Some(_) => self.err(n, FlowIssueCode::GateOf, "of"),
            },
            (FlowGateForm::Confirm | FlowGateForm::Question, Some(_)) => self.err(n, FlowIssueCode::GateOf, "of"),
            (FlowGateForm::Confirm | FlowGateForm::Question, None) => {}
        }
        if note.is_some_and(|s| s.len() > MAX_NOTE_BYTES)
            || (form == FlowGateForm::Question && note.is_none_or(|s| s.trim().is_empty()))
        {
            self.err(n, FlowIssueCode::Field, "note");
        }
    }

    fn loop_node(&mut self, scope: &Scope<'_>, idx: usize, id: &str, max: u32, until: &FlowCond, body: &[FlowNode]) {
        let n = Some(id);
        if !(1..=MAX_LOOP_ROUNDS).contains(&max) {
            self.err(n, FlowIssueCode::Field, "max");
        }
        if body.is_empty() || !has_agent(body) {
            self.err(n, FlowIssueCode::Empty, "body");
        }
        self.condition(n, "until", until, |r| scope.resolve_until(r, idx));
    }

    fn condition<'a>(
        &mut self,
        n: Option<&str>,
        path: &str,
        cond: &FlowCond,
        resolve: impl Fn(&FlowRef) -> Option<Ty<'a>>,
    ) {
        if !UNTIL_TESTS.contains(&cond.all.len()) {
            self.err(n, FlowIssueCode::Field, path);
        }
        for (j, t) in cond.all.iter().enumerate() {
            if t.op == FlowOp::Unknown {
                self.err(n, FlowIssueCode::Unsupported, format!("{path}[{j}].op"));
            }
            match resolve(&t.reference) {
                None => self.err(n, FlowIssueCode::Ref, format!("{path}[{j}].ref")),
                Some(ty) => {
                    if t.op != FlowOp::Unknown && !test_ok(ty, t.op, &t.value) {
                        self.err(n, FlowIssueCode::Cond, format!("{path}[{j}]"));
                    }
                }
            }
        }
    }

    fn map_node(&mut self, scope: &Scope<'_>, idx: usize, id: &str, over: &FlowRef, max: u32, body: &[FlowNode]) {
        let n = Some(id);
        if !(1..=MAX_MAP_ITEMS).contains(&max) {
            self.err(n, FlowIssueCode::Field, "max");
        }
        if body.is_empty() {
            self.err(n, FlowIssueCode::Empty, "body");
        }
        match scope.resolve(over, idx, false) {
            None => self.err(n, FlowIssueCode::Ref, "over"),
            Some((ty, target)) => {
                match ty {
                    Ty::List(items) if items > max => self.err(n, FlowIssueCode::MapOver, "max"),
                    Ty::List(_) => {}
                    _ => self.err(n, FlowIssueCode::MapOver, "over"),
                }
                if matches!(scope.entries[target].node, FlowNode::Agent { .. }) {
                    self.warnings.push(issue(n, FlowIssueCode::UngatedMap, "over"));
                }
            }
        }
    }
}

fn has_agent(nodes: &[FlowNode]) -> bool {
    nodes.iter().any(|n| match n {
        FlowNode::Agent { .. } => true,
        FlowNode::Loop { body, .. } | FlowNode::Map { body, .. } => has_agent(body),
        FlowNode::Choice { branches, otherwise, .. } => {
            branches.iter().any(|b| has_agent(&b.body)) || has_agent(otherwise)
        }
        FlowNode::Parallel { branches, .. } => branches.iter().any(|b| has_agent(&b.body)),
        _ => false,
    })
}

/// 条件里一个比较和字段类型是否对得上（§ 30.3 `cond`）。
fn test_ok(ty: Ty<'_>, op: FlowOp, value: &FlowValue) -> bool {
    match (ty, value) {
        (ty, FlowValue::Text(s)) if matches!(op, FlowOp::Eq | FlowOp::Ne) => match ty {
            Ty::Enum(values) => values.contains(s),
            Ty::Options(options) => options.iter().any(|o| o.value == *s),
            Ty::Result => matches!(s.as_str(), "pass" | "fail"),
            _ => false,
        },
        (Ty::Number, FlowValue::Number(x)) => x.is_finite(),
        _ => false,
    }
}

fn differ_from_ok(roles: &BTreeMap<String, FlowRole>, name: &str, target: &str) -> bool {
    if target == name || !roles.contains_key(target) {
        return false;
    }
    // 顺着 differ_from 走，回到自己就是成环。
    let mut cur = target;
    for _ in 0..roles.len() {
        match roles.get(cur).and_then(|r| r.differ_from.as_deref()) {
            Some(next) if next == name => return false,
            Some(next) => cur = next,
            None => return true,
        }
    }
    true
}

fn worst_case(nodes: &[FlowNode], judge: bool) -> u64 {
    nodes
        .iter()
        .map(|n| match n {
            FlowNode::Agent { retries, .. } if !judge => 1 + u64::from(*retries),
            FlowNode::Judge { retries, .. } if judge => 1 + u64::from(*retries),
            FlowNode::Choice { branches, otherwise, .. } => {
                branches.iter().map(|b| worst_case(&b.body, judge)).fold(worst_case(otherwise, judge), u64::max)
            }
            FlowNode::Loop { max, body, .. } => u64::from(*max).saturating_mul(worst_case(body, judge)),
            FlowNode::Map { max, body, resolve, .. } => u64::from(*max)
                .saturating_mul(worst_case(body, judge))
                .saturating_add(resolve_cost(resolve.as_ref(), u64::from(*max), judge)),
            FlowNode::Parallel { branches, resolve, .. } => branches
                .iter()
                .map(|b| worst_case(&b.body, judge))
                .fold(0u64, u64::saturating_add)
                .saturating_add(resolve_cost(resolve.as_ref(), branches.len() as u64, judge)),
            _ => 0,
        })
        .fold(0u64, u64::saturating_add)
}

/// 解决冲突只计入派发次数，不计入判断调用。
fn resolve_cost(resolve: Option<&FlowResolve>, count: u64, judge: bool) -> u64 {
    if judge {
        0
    } else {
        resolve.map_or(0, |r| count.saturating_mul(1 + u64::from(r.retries)))
    }
}

/// 同时占用执行名额的最坏上界，顺序位置取最大值。
fn worst_parallel(nodes: &[FlowNode]) -> u64 {
    nodes
        .iter()
        .map(|n| match n {
            FlowNode::Agent { .. } | FlowNode::Check { .. } => 1,
            FlowNode::Loop { body, .. } => worst_parallel(body),
            FlowNode::Map { body, parallel, resolve, .. } => {
                let body = worst_parallel(body);
                let lanes = if *parallel > 1 { u64::from(*parallel).saturating_mul(body.max(1)) } else { body };
                lanes.saturating_add(u64::from(resolve.is_some()))
            }
            FlowNode::Choice { branches, otherwise, .. } => {
                branches.iter().map(|b| worst_parallel(&b.body)).fold(worst_parallel(otherwise), u64::max)
            }
            FlowNode::Parallel { branches, resolve, .. } => branches
                .iter()
                .map(|b| worst_parallel(&b.body).max(1))
                .fold(0u64, u64::saturating_add)
                .saturating_add(u64::from(resolve.is_some())),
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn flow_json(roles: Value, body: Value) -> Flow {
        serde_json::from_value(json!({"name": "n", "format": 1, "roles": roles, "body": body})).unwrap()
    }

    fn jf(body: Value) -> Flow {
        flow_json(json!({"a": {}}), body)
    }

    fn ag(id: &str) -> Value {
        json!({"kind": "agent", "id": id, "role": "a", "prompt": "p"})
    }

    /// 在 `base` 上覆盖字段。
    fn with(mut base: Value, k: &str, v: Value) -> Value {
        base[k] = v;
        base
    }

    fn ag_out(id: &str, outputs: Value) -> Value {
        with(ag(id), "outputs", outputs)
    }

    fn ag_in(id: &str, step: &str, field: &str) -> Value {
        with(ag(id), "inputs", json!([{"ref": {"step": step, "field": field}}]))
    }

    fn gate_confirm(id: &str) -> Value {
        json!({"kind": "gate", "id": id, "form": "confirm"})
    }

    fn gate_review(id: &str, step: &str, field: &str) -> Value {
        json!({"kind": "gate", "id": id, "form": "review", "of": {"step": step, "field": field}})
    }

    fn test_eq(step: &str, field: &str, value: Value) -> Value {
        json!({"ref": {"step": step, "field": field}, "op": "eq", "value": value})
    }

    fn lp(id: &str, max: u32, tests: Vec<Value>, body: Value) -> Value {
        json!({"kind": "loop", "id": id, "max": max, "until": {"all": tests}, "body": body})
    }

    fn mp(id: &str, step: &str, field: &str, max: u32, body: Value) -> Value {
        json!({"kind": "map", "id": id, "over": {"step": step, "field": field}, "max": max, "body": body})
    }

    fn verdict() -> Value {
        json!({"verdict": {"type": "enum", "values": ["pass", "changes"]}})
    }

    fn list_out(n: u32) -> Value {
        json!({"items": {"type": "list", "max_items": n, "fields": ["t"]}})
    }

    fn iss(node: Option<&str>, code: FlowIssueCode, field: &str) -> FlowIssue {
        FlowIssue { node: node.map(str::to_string), code, field: Some(field.into()) }
    }

    fn errs(f: &Flow) -> Vec<FlowIssue> {
        check(f).errors
    }

    fn parallel(id: &str, bodies: Vec<Value>) -> Value {
        json!({"kind":"parallel","id":id,"branches":bodies.into_iter().map(|body| json!({"body":body})).collect::<Vec<_>>()})
    }

    fn judge(id: &str, retries: u32) -> Value {
        json!({"kind":"judge","id":id,"question":"ok?","values":["yes","no"],"retries":retries})
    }

    #[test]
    fn parallel_fields_and_resolve_validation() {
        use FlowIssueCode::*;
        let node = parallel("p", vec![json!([ag("x")]), json!([ag("y")])]);
        let cases = [
            (with(node.clone(), "branches", json!([])), Field, "branches"),
            (parallel("p", vec![json!([ag("x")])]), Field, "branches"),
            (parallel("p", vec![json!([]); 9]), Field, "branches"),
            (
                with(node.clone(), "branches", json!([{"title":" ","body":[ag("x")]},{"body":[ag("y")]}])),
                Field,
                "branches[0].title",
            ),
            (
                with(node.clone(), "branches", json!([{"title":"a\nb","body":[ag("x")]},{"body":[ag("y")]}])),
                Field,
                "branches[0].title",
            ),
            (
                with(node.clone(), "branches", json!([{"title":"字".repeat(81),"body":[ag("x")]},{"body":[ag("y")]}])),
                Field,
                "branches[0].title",
            ),
            (parallel("p", vec![json!([]), json!([ag("y")])]), Empty, "branches[0].body"),
            (parallel("p", vec![json!([ag("x")]), json!([])]), Empty, "branches[1].body"),
            (with(node.clone(), "resolve", json!({"role":"missing"})), Role, "resolve.role"),
            (with(node.clone(), "resolve", json!({"role":"a","prompt":"é".repeat(4097)})), Field, "resolve.prompt"),
            (with(node.clone(), "resolve", json!({"role":"a","retries":4})), Field, "resolve.retries"),
        ];
        for (node, code, field) in cases {
            assert_eq!(errs(&jf(json!([node]))).first(), Some(&iss(Some("p"), code, field)), "{node}");
        }
        for prompt in ["", " \n", &"é".repeat(4096)] {
            let node = with(node.clone(), "resolve", json!({"role":"a","prompt":prompt,"retries":3}));
            assert!(errs(&jf(json!([node]))).is_empty());
        }
        let map = mp("m", "items", "items", 2, json!([ag("work")]));
        for (parallelism, resolve, expected) in [
            (0, None, vec![iss(Some("m"), Field, "parallel")]),
            (9, None, vec![iss(Some("m"), Field, "parallel")]),
            (1, Some(json!({"role":"a"})), vec![iss(Some("m"), Field, "resolve")]),
            (0, Some(json!({"role":"a"})), vec![iss(Some("m"), Field, "parallel"), iss(Some("m"), Field, "resolve")]),
            (
                8,
                Some(json!({"role":"missing","prompt":"x".repeat(8193),"retries":4})),
                vec![
                    iss(Some("m"), Role, "resolve.role"),
                    iss(Some("m"), Field, "resolve.prompt"),
                    iss(Some("m"), Field, "resolve.retries"),
                ],
            ),
        ] {
            let mut node = with(map.clone(), "parallel", json!(parallelism));
            if let Some(resolve) = resolve {
                node["resolve"] = resolve;
            }
            assert_eq!(errs(&jf(json!([ag_out("items", list_out(2)), node]))), expected);
        }
    }

    #[test]
    fn parallel_issue_order_and_gate_descendants() {
        let bad = |id| json!({"kind":"check","id":id,"name":"?"});
        let p = with(parallel("p", vec![json!([bad("x")]), json!([bad("y")])]), "title", json!(""));
        assert_eq!(errs(&jf(json!([p]))).iter().filter_map(|e| e.node.as_deref()).collect::<Vec<_>>(), ["p", "x", "y"]);
        let nested = choice("c", json!([gate_confirm("g")]), json!([]));
        let round = lp("l", 2, vec![test_eq("a", "verdict", json!("pass"))], json!([ag_out("a", verdict()), nested]));
        let p = parallel("p", vec![json!([round]), json!([ag("b")])]);
        assert_eq!(
            errs(&jf(json!([question(), p]))),
            [FlowIssue { node: Some("g".into()), code: FlowIssueCode::ParallelGate, field: None }]
        );
        let map = with(mp("m", "items", "items", 2, json!([round])), "parallel", json!(2));
        assert_eq!(
            errs(&jf(json!([question(), ag_out("items", list_out(2)), map]))),
            [FlowIssue { node: Some("g".into()), code: FlowIssueCode::ParallelGate, field: None }]
        );
        // 串行 map 可以等人；外层是并行时仍然不能。
        let serial = mp("m", "items", "items", 2, json!([gate_confirm("g")]));
        assert!(errs(&jf(json!([ag_out("items", list_out(2)), serial]))).is_empty());
        let p = parallel("p", vec![json!([serial]), json!([ag("b")])]);
        assert_eq!(
            errs(&jf(json!([ag_out("items", list_out(2)), p]))),
            [FlowIssue { node: Some("g".into()), code: FlowIssueCode::ParallelGate, field: None }]
        );
    }

    #[test]
    fn unsupported_gate_form_precedes_parallel_gate_without_a_field() {
        let gate = with(gate_confirm("g"), "form", json!("future"));
        let expected = [
            iss(Some("g"), FlowIssueCode::Unsupported, "form"),
            FlowIssue { node: Some("g".into()), code: FlowIssueCode::ParallelGate, field: None },
        ];
        let p = parallel("p", vec![json!([gate]), json!([ag("a")])]);
        assert_eq!(errs(&jf(json!([p]))), expected);
        let map = with(mp("m", "items", "items", 1, json!([gate])), "parallel", json!(2));
        assert_eq!(errs(&jf(json!([ag_out("items", list_out(1)), map]))), expected);
    }

    #[test]
    fn parallel_siblings_are_invisible_to_when_over_and_inner_until() {
        let source = ag_out("src", with(list_out(1), "verdict", verdict()["verdict"].clone()));
        let condition = test_eq("src", "verdict", json!("pass"));
        let readers = json!([
            {"kind":"choice","id":"c","branches":[{"when":{"all":[condition]},"body":[ag("a")]}]},
            mp("m", "src", "items", 1, json!([ag("b")])),
            lp("inner", 2, vec![condition.clone()], json!([ag("d")]))
        ]);
        for p in [parallel("p", vec![json!([source]), readers.clone()]), parallel("p", vec![readers, json!([source])])]
        {
            let expected = [
                iss(Some("c"), FlowIssueCode::Ref, "branches[0].when[0].ref"),
                iss(Some("m"), FlowIssueCode::Ref, "over"),
                iss(Some("inner"), FlowIssueCode::Ref, "until[0].ref"),
            ];
            assert_eq!(errs(&jf(json!([p]))), expected);
            // 外层 loop 不会让这些引用变成上一轮的 inputs。
            let outer = lp("outer", 2, vec![condition.clone()], json!([p]));
            assert_eq!(errs(&jf(json!([outer]))), expected);
        }
    }

    #[test]
    fn parallel_references_share_blocks_and_only_cross_rounds() {
        let source = ag_out("src", verdict());
        let read = ag_in("read", "src", "verdict");
        let until = test_eq("src", "verdict", json!("pass"));
        for p in
            [parallel("p", vec![json!([source]), json!([read])]), parallel("p", vec![json!([read]), json!([source])])]
        {
            assert_eq!(errs(&jf(json!([p]))), [iss(Some("read"), FlowIssueCode::Ref, "inputs[0].ref")]);
            // 分支不增加一层，until 和上一轮 inputs 都能读到。
            assert!(errs(&jf(json!([lp("l", 2, vec![until.clone()], json!([p]))]))).is_empty());
            let map = with(mp("m", "items", "items", 2, json!([p])), "parallel", json!(2));
            assert_eq!(
                errs(&jf(json!([ag_out("items", list_out(2)), map]))),
                [iss(Some("read"), FlowIssueCode::Ref, "inputs[0].ref")]
            );
        }
        let p = parallel("p", vec![json!([source]), json!([ag("other")])]);
        assert!(errs(&jf(json!([p, read]))).is_empty());
        let judge_read = with(judge("j", 0), "inputs", json!([{"ref":{"step":"src","field":"verdict"}}]));
        let p = parallel("p", vec![json!([source]), json!([judge_read])]);
        assert_eq!(errs(&jf(json!([p]))), [iss(Some("j"), FlowIssueCode::Ref, "inputs[0].ref")]);
        assert!(errs(&jf(json!([lp("l", 2, vec![until], json!([p]))]))).is_empty());
        // 并行 map 的体仍然是独立的块，外面不能读取体内。
        let map = with(mp("m", "items", "items", 2, json!([source])), "parallel", json!(2));
        assert_eq!(
            errs(&jf(json!([ag_out("items", list_out(2)), map, read]))),
            [iss(Some("read"), FlowIssueCode::Ref, "inputs[0].ref")]
        );
    }

    #[test]
    fn parallel_depth_and_node_limits() {
        let nest = |n| {
            (0..n).fold(ag("a"), |body, i| {
                parallel(&format!("p{i}"), vec![json!([body]), json!([judge(&format!("j{i}"), 0)])])
            })
        };
        // 每层构件算一层，分支自身不额外增加层数。
        assert_eq!(errs(&jf(json!([nest(4)]))), Vec::<FlowIssue>::new());
        assert_eq!(errs(&jf(json!([nest(5)]))), [iss(Some("p0"), FlowIssueCode::Size, "branches")]);
        assert_eq!(errs(&jf(json!([nest(17)]))), [iss(None, FlowIssueCode::Size, "body")]);
        let empty =
            (0..16).fold(parallel("empty", vec![]), |body, i| parallel(&format!("outer{i}"), vec![json!([body])]));
        assert_eq!(errs(&jf(json!([empty]))), [iss(None, FlowIssueCode::Size, "body")]);
        for count in [62, 63] {
            let steps: Vec<_> = (0..count).map(|i| ag(&format!("s{i}"))).collect();
            let p = parallel("p", vec![json!(steps), json!([judge("j", 0)])]);
            assert_eq!(stats(&jf(json!([p])).body).nodes, count + 2);
            assert_eq!(errs(&jf(json!([p]))).is_empty(), count == 62);
        }
    }

    #[test]
    fn parallel_worst_bounds_include_resolve_and_nested_lanes() {
        let inner = with(
            parallel("inner", vec![json!([with(ag("a"), "retries", json!(2)), judge("j", 3)]), json!([judge("k", 1)])]),
            "resolve",
            json!({"role":"a","retries":2}),
        );
        let map = with(
            with(mp("m", "items", "items", 5, json!([inner])), "parallel", json!(2)),
            "resolve",
            json!({"role":"a","retries":1}),
        );
        let p = with(parallel("p", vec![json!([map]), json!([judge("z", 2)])]), "resolve", json!({"role":"a"}));
        let f = jf(json!([ag_out("items", list_out(5)), p]));
        assert_eq!(check(&f).bounds, Some(FlowBounds { max_dispatches: 58, max_judge_calls: 33, max_parallel: 9 }));
        let loop_node = lp(
            "l",
            2,
            vec![test_eq("a", "verdict", json!("pass"))],
            json!([parallel("p", vec![json!([ag_out("a", verdict())]), json!([judge("j", 0)])])]),
        );
        assert_eq!(
            check(&jf(json!([loop_node]))).bounds,
            Some(FlowBounds { max_dispatches: 2, max_judge_calls: 2, max_parallel: 2 })
        );
        // choice、串行 map 和顺序块取最大值；check 占名额、judge 单独不占。
        let check_node = json!({"kind":"check","id":"check","name":"test"});
        let route =
            choice("c", json!([parallel("p", vec![json!([judge("j", 0)]), json!([check_node])])]), json!([ag("a")]));
        let map = mp("m", "items", "items", 2, json!([route]));
        assert_eq!(check(&jf(json!([question(), ag_out("items", list_out(2)), map]))).bounds.unwrap().max_parallel, 2);
        assert_eq!(check(&jf(json!([judge("j", 0)]))).bounds.unwrap().max_parallel, 1);
        let empty_work = with(mp("m", "items", "items", 1, json!([judge("j", 0)])), "parallel", json!(8));
        assert_eq!(check(&jf(json!([ag_out("items", list_out(1)), empty_work]))).bounds.unwrap().max_parallel, 8);
    }

    #[test]
    fn too_parallel_is_last_and_bounds_are_absent() {
        let inner = with(mp("m", "items", "items", 1, json!([ag("a")])), "parallel", json!(8));
        let p = parallel("p", vec![json!([inner]), json!([judge("j", 0)])]);
        let f = jf(json!([ag_out("items", list_out(1)), p]));
        assert_eq!(check(&f).bounds.unwrap().max_parallel, 9);
        let p = with(
            parallel(
                "p",
                vec![
                    json!([with(
                        mp("m", "items", "items", 50, json!([with(ag("a"), "retries", json!(3))])),
                        "parallel",
                        json!(8)
                    )]),
                    json!([judge("j", 0)]),
                ],
            ),
            "resolve",
            json!({"role":"a"}),
        );
        let f = jf(json!([
            ag_out("items", list_out(1)),
            with(mp("outer", "items", "items", 50, json!([p])), "parallel", json!(2))
        ]));
        assert_eq!(
            errs(&f),
            [iss(None, FlowIssueCode::TooManyDispatches, "body"), iss(None, FlowIssueCode::TooParallel, "body")]
        );
        assert!(check(&f).bounds.is_none());
        // 16 允许，写 resolve 后变成 17，单独报 too_parallel。
        let pair = parallel("pair", vec![json!([ag("a")]), json!([judge("j", 0)])]);
        let map = with(mp("m", "items", "items", 1, json!([pair])), "parallel", json!(8));
        assert_eq!(check(&jf(json!([ag_out("items", list_out(1)), map]))).bounds.unwrap().max_parallel, 16);
        let map = with(map, "resolve", json!({"role":"a"}));
        assert_eq!(
            errs(&jf(json!([ag_out("items", list_out(1)), map]))),
            [iss(None, FlowIssueCode::TooParallel, "body")]
        );
        let mut invalid = f;
        invalid.body.push(serde_json::from_value(with(ag("bad"), "title", json!(""))).unwrap());
        assert!(!errs(&invalid)
            .iter()
            .any(|e| matches!(e.code, FlowIssueCode::TooParallel | FlowIssueCode::TooManyDispatches)));
    }

    #[test]
    fn minimal_flow_is_valid() {
        let c = check(&jf(json!([ag("a")])));
        assert_eq!(
            c,
            Validation {
                errors: vec![],
                warnings: vec![],
                bounds: Some(FlowBounds { max_dispatches: 1, max_parallel: 1, max_judge_calls: 0 })
            }
        );
        // 只有 confirm gate：派发 0 次
        let c = check(&jf(json!([gate_confirm("g")])));
        assert_eq!(c.bounds, Some(FlowBounds { max_dispatches: 0, max_parallel: 1, max_judge_calls: 0 }));
    }

    #[test]
    fn ignores_daemon_computed_fields() {
        let mut f = jf(json!([ag("a")]));
        f.id = "whatever".into();
        f.builtin = true;
        f.bounds = FlowBounds { max_dispatches: 999, max_parallel: 9, max_judge_calls: 0 };
        f.warnings = vec![iss(None, FlowIssueCode::Empty, "body"); 5000];
        f.id = "i".repeat(200 * 1024);
        f.created_ms = 7;
        f.updated_ms = 9;
        let c = check(&f);
        assert!(c.errors.is_empty());
        assert_eq!(c.bounds, Some(FlowBounds { max_dispatches: 1, max_parallel: 1, max_judge_calls: 0 }));
    }

    #[test]
    fn flow_level_issues() {
        let long_name = "x".repeat(81);
        let cases: Vec<(Flow, FlowIssue)> = vec![
            (
                {
                    let mut f = jf(json!([ag("a")]));
                    f.format = 2;
                    f
                },
                iss(None, FlowIssueCode::Format, "format"),
            ),
            (
                {
                    let mut f = jf(json!([ag("a")]));
                    f.name = "  ".into();
                    f
                },
                iss(None, FlowIssueCode::Field, "name"),
            ),
            (
                {
                    let mut f = jf(json!([ag("a")]));
                    f.name = long_name;
                    f
                },
                iss(None, FlowIssueCode::Field, "name"),
            ),
            (
                {
                    let mut f = jf(json!([ag("a")]));
                    f.name = "a\nb".into();
                    f
                },
                iss(None, FlowIssueCode::Field, "name"),
            ),
            (flow_json(json!({}), json!([gate_confirm("g")])), iss(None, FlowIssueCode::Size, "roles")),
            (
                flow_json(
                    json!({"a":{},"b":{},"c":{},"d":{},"e":{},"f":{},"g":{},"h":{},"i":{}}),
                    json!([gate_confirm("g")]),
                ),
                iss(None, FlowIssueCode::Size, "roles"),
            ),
            (flow_json(json!({"Bad": {}}), json!([gate_confirm("g")])), iss(None, FlowIssueCode::Role, "roles.?")),
            (
                flow_json(json!({"a": {"label": ""}}), json!([gate_confirm("g")])),
                iss(None, FlowIssueCode::Field, "roles.a.label"),
            ),
            (
                flow_json(json!({"a": {"agent": " "}}), json!([gate_confirm("g")])),
                iss(None, FlowIssueCode::Field, "roles.a.agent"),
            ),
            (
                flow_json(json!({"a": {"model": "m".repeat(201)}}), json!([gate_confirm("g")])),
                iss(None, FlowIssueCode::Field, "roles.a.model"),
            ),
            (
                flow_json(json!({"a": {"thinking": "x\ny"}}), json!([gate_confirm("g")])),
                iss(None, FlowIssueCode::Field, "roles.a.thinking"),
            ),
            (
                flow_json(json!({"a": {"mode": "\u{7}"}}), json!([gate_confirm("g")])),
                iss(None, FlowIssueCode::Field, "roles.a.mode"),
            ),
            (
                flow_json(json!({"a": {"differ_from": "zzz"}}), json!([gate_confirm("g")])),
                iss(None, FlowIssueCode::Role, "roles.a.differ_from"),
            ),
            (
                flow_json(json!({"a": {"differ_from": "a"}}), json!([gate_confirm("g")])),
                iss(None, FlowIssueCode::Role, "roles.a.differ_from"),
            ),
            (jf(json!([])), iss(None, FlowIssueCode::Empty, "body")),
        ];
        for (f, want) in cases {
            let got = errs(&f);
            assert!(got.contains(&want), "want {want:?} in {got:?}");
            assert!(check(&f).bounds.is_none());
        }
    }

    #[test]
    fn role_cycle_is_reported_on_each_member_only() {
        let f = flow_json(
            json!({"a": {"differ_from": "b"}, "b": {"differ_from": "c"}, "c": {"differ_from": "a"}, "d": {"differ_from": "a"}}),
            json!([gate_confirm("g")]),
        );
        assert_eq!(
            errs(&f),
            vec![
                iss(None, FlowIssueCode::Role, "roles.a.differ_from"),
                iss(None, FlowIssueCode::Role, "roles.b.differ_from"),
                iss(None, FlowIssueCode::Role, "roles.c.differ_from"),
            ]
        );
        // 一条不成环的链是合法的
        let ok = flow_json(json!({"a": {"differ_from": "b"}, "b": {}}), json!([gate_confirm("g")]));
        assert!(errs(&ok).is_empty());
    }

    #[test]
    fn too_many_nodes_and_too_large_flow() {
        let nodes: Vec<Value> = (0..65).map(|i| gate_confirm(&format!("g{i}"))).collect();
        assert_eq!(errs(&jf(Value::Array(nodes))), vec![iss(None, FlowIssueCode::Size, "body")]);
        let nodes: Vec<Value> = (0..64).map(|i| gate_confirm(&format!("g{i}"))).collect();
        assert!(errs(&jf(Value::Array(nodes))).is_empty());
        // 嵌套的节点也算
        let mut nodes: Vec<Value> = (0..62).map(|i| gate_confirm(&format!("g{i}"))).collect();
        nodes.push(lp(
            "l",
            1,
            vec![test_eq("x", "verdict", json!("pass"))],
            json!([with(ag("x"), "outputs", verdict()), gate_confirm("y")]),
        ));
        let got = errs(&jf(Value::Array(nodes)));
        assert_eq!(got, vec![iss(None, FlowIssueCode::Size, "body")]);

        let big = "p".repeat(8000);
        let nodes: Vec<Value> = (0..17).map(|i| with(ag(&format!("a{i}")), "prompt", json!(big))).collect();
        let got = errs(&jf(Value::Array(nodes)));
        assert_eq!(got, vec![iss(None, FlowIssueCode::Size, "flow")]);
    }

    #[test]
    fn node_level_issues() {
        let long_note = "n".repeat(1025);
        let cases: Vec<(Value, FlowIssue)> = vec![
            (
                json!([with(ag("BAD"), "id", json!("BAD"))]),
                FlowIssue { node: None, code: FlowIssueCode::Id, field: Some("id".into()) },
            ),
            (
                json!([with(ag(""), "id", json!(""))]),
                FlowIssue { node: None, code: FlowIssueCode::Id, field: Some("id".into()) },
            ),
            (json!([ag("a"), ag("a")]), iss(Some("a"), FlowIssueCode::Id, "id")),
            (json!([with(ag("a"), "title", json!(""))]), iss(Some("a"), FlowIssueCode::Field, "title")),
            (json!([with(ag("a"), "role", json!("zz"))]), iss(Some("a"), FlowIssueCode::Role, "role")),
            (json!([with(ag("a"), "prompt", json!("  "))]), iss(Some("a"), FlowIssueCode::Field, "prompt")),
            (json!([with(ag("a"), "prompt", json!("p".repeat(8193)))]), iss(Some("a"), FlowIssueCode::Field, "prompt")),
            (json!([with(ag("a"), "retries", json!(4))]), iss(Some("a"), FlowIssueCode::Field, "retries")),
            (json!([with(ag("a"), "changes", json!("stash"))]), iss(Some("a"), FlowIssueCode::Unsupported, "changes")),
            (
                json!([with(
                    ag("a"),
                    "inputs",
                    Value::Array((0..9).map(|_| json!({"ref": {"step": "a", "field": "x"}})).collect())
                )]),
                iss(Some("a"), FlowIssueCode::Size, "inputs"),
            ),
            (
                json!([
                    ag_out("p", verdict()),
                    with(ag("a"), "inputs", json!([{"ref": {"step": "p", "field": "verdict"}, "label": ""}]))
                ]),
                iss(Some("a"), FlowIssueCode::Field, "inputs[0].label"),
            ),
            (json!([ag_in("a", "nope", "x")]), iss(Some("a"), FlowIssueCode::Ref, "inputs[0].ref")),
            (
                json!([ag_out(
                    "a",
                    json!({"a":{"type":"number"},"b":{"type":"number"},"c":{"type":"number"},"d":{"type":"number"},"e":{"type":"number"},
                           "f":{"type":"number"},"g":{"type":"number"},"h":{"type":"number"},"i":{"type":"number"}})
                )]),
                iss(Some("a"), FlowIssueCode::Size, "outputs"),
            ),
            (
                json!([ag_out("a", json!({"Bad": {"type": "number"}}))]),
                iss(Some("a"), FlowIssueCode::Field, "outputs.?"),
            ),
            (
                json!([ag_out("a", json!({"v": {"type": "enum", "values": ["x"]}}))]),
                iss(Some("a"), FlowIssueCode::Field, "outputs.v.values"),
            ),
            (
                json!([ag_out("a", json!({"v": {"type": "enum", "values": ["x", "x"]}}))]),
                iss(Some("a"), FlowIssueCode::Field, "outputs.v.values"),
            ),
            (
                json!([ag_out("a", json!({"v": {"type": "enum", "values": ["x", "Y"]}}))]),
                iss(Some("a"), FlowIssueCode::Field, "outputs.v.values"),
            ),
            (
                json!([ag_out("a", json!({"t": {"type": "text", "max_bytes": 0}}))]),
                iss(Some("a"), FlowIssueCode::Field, "outputs.t.max_bytes"),
            ),
            (
                json!([ag_out("a", json!({"t": {"type": "text", "max_bytes": 16385}}))]),
                iss(Some("a"), FlowIssueCode::Field, "outputs.t.max_bytes"),
            ),
            (
                json!([ag_out("a", json!({"l": {"type": "list", "max_items": 51, "fields": ["x"]}}))]),
                iss(Some("a"), FlowIssueCode::Field, "outputs.l.max_items"),
            ),
            (
                json!([ag_out("a", json!({"l": {"type": "list", "max_items": 1, "fields": []}}))]),
                iss(Some("a"), FlowIssueCode::Field, "outputs.l.fields"),
            ),
            (
                json!([ag_out("a", json!({"l": {"type": "list", "max_items": 1, "fields": ["x", "x"]}}))]),
                iss(Some("a"), FlowIssueCode::Field, "outputs.l.fields"),
            ),
            (
                json!([ag_out("a", json!({"l": {"type": "blob"}}))]),
                iss(Some("a"), FlowIssueCode::Unsupported, "outputs.l"),
            ),
            (
                json!([json!({"kind": "gate", "id": "g", "form": "vote"})]),
                iss(Some("g"), FlowIssueCode::Unsupported, "form"),
            ),
            (
                json!([json!({"kind": "gate", "id": "g", "form": "review"})]),
                iss(Some("g"), FlowIssueCode::GateOf, "of"),
            ),
            (json!([gate_review("g", "nope", "x")]), iss(Some("g"), FlowIssueCode::Ref, "of")),
            (
                json!([ag_out("a", verdict()), gate_review("g", "a", "verdict")]),
                iss(Some("g"), FlowIssueCode::GateOf, "of"),
            ),
            (
                json!([
                    ag_out("a", list_out(2)),
                    with(gate_confirm("g"), "of", json!({"step": "a", "field": "items"}))
                ]),
                iss(Some("g"), FlowIssueCode::GateOf, "of"),
            ),
            (json!([with(gate_confirm("g"), "note", json!(long_note))]), iss(Some("g"), FlowIssueCode::Field, "note")),
            (
                json!([lp("l", 0, vec![test_eq("x", "verdict", json!("pass"))], json!([ag_out("x", verdict())]))]),
                iss(Some("l"), FlowIssueCode::Field, "max"),
            ),
            (
                json!([lp("l", 21, vec![test_eq("x", "verdict", json!("pass"))], json!([ag_out("x", verdict())]))]),
                iss(Some("l"), FlowIssueCode::Field, "max"),
            ),
            (json!([lp("l", 1, vec![], json!([ag("x")]))]), iss(Some("l"), FlowIssueCode::Field, "until")),
            (
                json!([lp("l", 1, vec![test_eq("g", "approved", json!("x"))], json!([gate_confirm("g")]))]),
                iss(Some("l"), FlowIssueCode::Empty, "body"),
            ),
            (json!([lp("l", 1, vec![], json!([]))]), iss(Some("l"), FlowIssueCode::Empty, "body")),
            (
                json!([lp("l", 1, vec![test_eq("x", "nope", json!("pass"))], json!([ag_out("x", verdict())]))]),
                iss(Some("l"), FlowIssueCode::Ref, "until[0].ref"),
            ),
            (
                json!([ag_out("p", list_out(2)), mp("m", "p", "items", 0, json!([ag("x")]))]),
                iss(Some("m"), FlowIssueCode::Field, "max"),
            ),
            (
                json!([ag_out("p", list_out(2)), mp("m", "p", "items", 51, json!([ag("x")]))]),
                iss(Some("m"), FlowIssueCode::Field, "max"),
            ),
            (
                json!([ag_out("p", list_out(2)), mp("m", "p", "items", 2, json!([]))]),
                iss(Some("m"), FlowIssueCode::Empty, "body"),
            ),
            (json!([mp("m", "nope", "items", 2, json!([ag("x")]))]), iss(Some("m"), FlowIssueCode::Ref, "over")),
            (
                json!([ag_out("p", verdict()), mp("m", "p", "verdict", 2, json!([ag("x")]))]),
                iss(Some("m"), FlowIssueCode::MapOver, "over"),
            ),
            (
                json!([ag_out("p", list_out(5)), mp("m", "p", "items", 4, json!([ag("x")]))]),
                iss(Some("m"), FlowIssueCode::MapOver, "max"),
            ),
        ];
        for (body, want) in cases {
            let f = jf(body.clone());
            let got = errs(&f);
            assert!(got.contains(&want), "want {want:?} in {got:?} for {body}");
            assert!(check(&f).bounds.is_none());
        }
    }

    #[test]
    fn outputs_over_size_cap() {
        // 一个步骤声明的输出合计超过 128 KiB 要报 `size`；list 按 max_items × 字段数 × 2 KiB 计，数字按 64 字节计。
        let f = jf(json!([ag_out(
            "a",
            json!({
                "x": {"type": "list", "max_items": 50, "fields": ["a", "b"]},
                "y": {"type": "list", "max_items": 20, "fields": ["a"]}
            })
        )]));
        // x 一项就是 50 × 2 × 2 KiB = 200 KiB，超了
        assert!(errs(&f).contains(&iss(Some("a"), FlowIssueCode::Size, "outputs")));
        // 32 × 2 × 2 KiB 恰好 128 KiB，不超；再加一个数字（64 字节）就超了
        let f = jf(json!([ag_out("a", json!({"x": {"type": "list", "max_items": 32, "fields": ["a", "b"]}}))]));
        assert!(errs(&f).is_empty());
        let f = jf(json!([ag_out(
            "a",
            json!({"x": {"type": "list", "max_items": 32, "fields": ["a", "b"]}, "n": {"type": "number"}})
        )]));
        assert!(errs(&f).contains(&iss(Some("a"), FlowIssueCode::Size, "outputs")));
    }

    #[test]
    fn unknown_values_via_json_are_unsupported() {
        let f = jf(json!([{"kind": "teleport", "id": "t"}]));
        assert_eq!(
            errs(&f),
            vec![FlowIssue { node: None, code: FlowIssueCode::Unsupported, field: Some("kind".into()) }]
        );
        let f = jf(json!([ag_out("a", json!({"x": {"type": "blob"}}))]));
        assert_eq!(errs(&f), vec![iss(Some("a"), FlowIssueCode::Unsupported, "outputs.x")]);
        let f = jf(json!([{"kind": "gate", "id": "g", "form": "vote"}]));
        assert_eq!(errs(&f), vec![iss(Some("g"), FlowIssueCode::Unsupported, "form")]);
        let f = jf(json!([
            ag_out("a", verdict()),
            lp(
                "l",
                1,
                vec![json!({"ref": {"step": "x", "field": "verdict"}, "op": "like", "value": "pass"})],
                json!([ag_out("x", verdict())])
            )
        ]));
        assert_eq!(errs(&f), vec![iss(Some("l"), FlowIssueCode::Unsupported, "until[0].op")]);
        let f = jf(json!([with(ag("a"), "changes", json!("stash"))]));
        assert_eq!(errs(&f), vec![iss(Some("a"), FlowIssueCode::Unsupported, "changes")]);
    }

    #[test]
    fn nesting_depth() {
        fn nested(level: usize, max_level: usize) -> Value {
            let id = format!("l{level}");
            let a = format!("a{level}");
            let mut body = vec![ag_out(&a, verdict())];
            if level < max_level {
                body.push(nested(level + 1, max_level));
            }
            lp(&id, 1, vec![test_eq(&a, "verdict", json!("pass"))], Value::Array(body))
        }
        assert!(errs(&jf(json!([nested(1, 4)]))).is_empty());
        assert_eq!(errs(&jf(json!([nested(1, 5)]))), vec![iss(Some("l5"), FlowIssueCode::Size, "body")]);
        // map 也算一层
        let deep = json!([ag_out("p", list_out(1)), nested(1, 3)]);
        let mut f = jf(deep);
        f.body.push(serde_json::from_value(mp("m", "p", "items", 1, json!([nested(10, 13)]))).unwrap());
        assert_eq!(errs(&f), vec![iss(Some("l13"), FlowIssueCode::Size, "body")]);
    }

    #[test]
    fn reference_visibility() {
        // inputs 可以引用同一个 loop 体里排在后面的步骤（上一轮）
        let ok = jf(json!([lp(
            "l",
            2,
            vec![test_eq("b", "verdict", json!("pass"))],
            json!([ag_in("a", "b", "verdict"), ag_out("b", verdict())])
        )]));
        assert_eq!(errs(&ok), vec![]);
        // until 只能指向直接位于这个 loop 体里的步骤
        let nested = jf(json!([lp(
            "l",
            2,
            vec![test_eq("b", "verdict", json!("pass"))],
            json!([
                ag("a"),
                lp("inner", 2, vec![test_eq("b", "verdict", json!("pass"))], json!([ag_out("b", verdict())]))
            ])
        )]));
        assert!(errs(&nested).contains(&iss(Some("l"), FlowIssueCode::Ref, "until[0].ref")));
        // map.over 不能往后引用，即使在同一个 loop 里
        let f = jf(json!([lp(
            "l",
            2,
            vec![test_eq("x", "verdict", json!("pass"))],
            json!([mp("m", "p", "items", 2, json!([ag("w")])), ag_out("p", list_out(2)), ag_out("x", verdict())])
        )]));
        assert_eq!(errs(&f), vec![iss(Some("m"), FlowIssueCode::Ref, "over")]);
        // gate.of 不能往后引用
        let f = jf(json!([gate_review("g", "p", "items"), ag_out("p", list_out(2))]));
        assert_eq!(errs(&f), vec![iss(Some("g"), FlowIssueCode::Ref, "of")]);
        // 外面不能引用 loop 体内的步骤
        let f = jf(json!([
            lp("l", 1, vec![test_eq("x", "verdict", json!("pass"))], json!([ag_out("x", verdict())])),
            ag_in("a", "x", "verdict")
        ]));
        assert_eq!(errs(&f), vec![iss(Some("a"), FlowIssueCode::Ref, "inputs[0].ref")]);
        // map 体内的步骤同理；map 体内可以引用外面更早的步骤
        let f = jf(json!([
            ag_out("p", list_out(2)),
            gate_review("g", "p", "items"),
            mp("m", "g", "approved", 2, json!([ag_out("x", verdict()), ag_in("y", "p", "items")])),
            ag_in("z", "x", "verdict")
        ]));
        assert_eq!(errs(&f), vec![iss(Some("z"), FlowIssueCode::Ref, "inputs[0].ref")]);
        // 往后引用只在同一个 loop 的直接子步骤之间成立
        let f = jf(json!([ag_in("a", "b", "x"), ag_out("b", json!({"x": {"type": "number"}}))]));
        assert_eq!(errs(&f), vec![iss(Some("a"), FlowIssueCode::Ref, "inputs[0].ref")]);
        let f = jf(json!([
            lp(
                "l",
                1,
                vec![test_eq("c", "verdict", json!("pass"))],
                json!([ag_in("a", "b", "x"), ag_out("c", verdict())])
            ),
            ag_out("b", json!({"x": {"type": "number"}}))
        ]));
        assert_eq!(errs(&f), vec![iss(Some("a"), FlowIssueCode::Ref, "inputs[0].ref")]);
        // 不能引用自己
        let f = jf(json!([ag_in("a", "a", "x")]));
        assert_eq!(errs(&f), vec![iss(Some("a"), FlowIssueCode::Ref, "inputs[0].ref")]);
        let f = jf(json!([lp(
            "l",
            1,
            vec![test_eq("c", "verdict", json!("pass"))],
            json!([with(ag_in("a", "a", "x"), "outputs", json!({"x": {"type": "number"}})), ag_out("c", verdict())])
        )]));
        assert_eq!(errs(&f), vec![iss(Some("a"), FlowIssueCode::Ref, "inputs[0].ref")]);
        // 步骤存在但没有这个字段
        let f = jf(json!([ag_out("p", verdict()), ag_in("a", "p", "nope")]));
        assert_eq!(errs(&f), vec![iss(Some("a"), FlowIssueCode::Ref, "inputs[0].ref")]);
        // 只有 review 形式的 gate 有 approved；它自己的 of 无效时引用它也是 ref 错误
        let f = jf(json!([gate_confirm("g"), ag_in("a", "g", "approved")]));
        assert_eq!(errs(&f), vec![iss(Some("a"), FlowIssueCode::Ref, "inputs[0].ref")]);
        let f = jf(json!([gate_review("g", "nope", "x"), ag_in("a", "g", "approved")]));
        assert_eq!(
            errs(&f),
            vec![iss(Some("g"), FlowIssueCode::Ref, "of"), iss(Some("a"), FlowIssueCode::Ref, "inputs[0].ref")]
        );
    }

    #[test]
    fn ungated_map_is_a_warning() {
        let f = jf(json!([ag_out("p", list_out(3)), mp("m", "p", "items", 3, json!([ag("w")]))]));
        let c = check(&f);
        assert_eq!(c.errors, vec![]);
        assert_eq!(c.warnings, vec![iss(Some("m"), FlowIssueCode::UngatedMap, "over")]);
        assert_eq!(c.bounds, Some(FlowBounds { max_dispatches: 4, max_parallel: 1, max_judge_calls: 0 }));
        // 中间有 review gate 就没有警告
        let f = jf(json!([
            ag_out("p", list_out(3)),
            gate_review("g", "p", "items"),
            mp("m", "g", "approved", 3, json!([ag("w")]))
        ]));
        assert_eq!(check(&f).warnings, vec![]);
    }

    #[test]
    fn until_type_checks() {
        let body = |out: Value, test: Value| jf(json!([lp("l", 2, vec![test], json!([ag_out("x", out)]))]));
        let num = json!({"n": {"type": "number"}});
        let cases: Vec<(Flow, Option<FlowIssueCode>)> = vec![
            (body(verdict(), test_eq("x", "verdict", json!("pass"))), None),
            (body(verdict(), json!({"ref": {"step": "x", "field": "verdict"}, "op": "ne", "value": "pass"})), None),
            (body(verdict(), test_eq("x", "verdict", json!("other"))), Some(FlowIssueCode::Cond)),
            (body(verdict(), test_eq("x", "verdict", json!(1))), Some(FlowIssueCode::Cond)),
            (
                body(verdict(), json!({"ref": {"step": "x", "field": "verdict"}, "op": "lt", "value": "pass"})),
                Some(FlowIssueCode::Cond),
            ),
            (body(num.clone(), json!({"ref": {"step": "x", "field": "n"}, "op": "ge", "value": 2})), None),
            (body(num.clone(), test_eq("x", "n", json!(0))), None),
            (body(num, test_eq("x", "n", json!("2"))), Some(FlowIssueCode::Cond)),
            (body(json!({"t": {"type": "text"}}), test_eq("x", "t", json!("a"))), Some(FlowIssueCode::Cond)),
            (body(list_out(2), test_eq("x", "items", json!("a"))), Some(FlowIssueCode::Cond)),
        ];
        for (f, want) in cases {
            match want {
                None => assert_eq!(errs(&f), vec![], "{f:?}"),
                Some(code) => assert_eq!(errs(&f), vec![iss(Some("l"), code, "until[0]")], "{f:?}"),
            }
        }
        // review gate 的 approved 是列表，不能比较
        let f = jf(json!([
            ag_out("p", list_out(2)),
            lp("l", 2, vec![test_eq("g", "approved", json!("a"))], json!([gate_review("g", "p", "items"), ag("w")]))
        ]));
        assert_eq!(errs(&f), vec![iss(Some("l"), FlowIssueCode::Cond, "until[0]")]);
        // 非有限数
        let mut f = jf(json!([lp(
            "l",
            2,
            vec![test_eq("x", "n", json!(0))],
            json!([ag_out("x", json!({"n": {"type": "number"}}))])
        )]));
        if let FlowNode::Loop { until, .. } = &mut f.body[0] {
            until.all[0].value = FlowValue::Number(f64::NAN);
        }
        assert_eq!(errs(&f), vec![iss(Some("l"), FlowIssueCode::Cond, "until[0]")]);
    }

    #[test]
    fn dispatch_bound_edges() {
        // plan 1 + map 49 × loop 20 × agent 1 = 981，再加 loop 19 × agent 1 = 1000
        let build = |extra: Value| {
            let mut body = vec![
                ag_out("p", list_out(49)),
                gate_review("g", "p", "items"),
                mp(
                    "m",
                    "g",
                    "approved",
                    49,
                    json!([lp("w", 20, vec![test_eq("r", "verdict", json!("pass"))], json!([ag_out("r", verdict())]))]),
                ),
                lp("t", 19, vec![test_eq("r2", "verdict", json!("pass"))], json!([ag_out("r2", verdict())])),
            ];
            body.push(extra);
            jf(Value::Array(body))
        };
        let c = check(&build(gate_confirm("end")));
        assert_eq!(c.errors, vec![]);
        assert_eq!(c.bounds, Some(FlowBounds { max_dispatches: 1000, max_parallel: 1, max_judge_calls: 0 }));
        let c = check(&build(ag("end")));
        assert_eq!(c.errors, vec![iss(None, FlowIssueCode::TooManyDispatches, "body")]);
        assert_eq!(c.bounds, None);
        // retries 计入
        let c = check(&build(with(ag("end"), "retries", json!(3))));
        assert_eq!(c.errors, vec![iss(None, FlowIssueCode::TooManyDispatches, "body")]);
    }

    #[test]
    fn issues_come_in_documented_order() {
        let mut f = flow_json(
            json!({"Bad": {}}),
            json!([
                with(ag("a"), "role", json!("nope")),
                {"kind": "teleport"},
                with(ag("a"), "prompt", json!("")),
                gate_review("g", "zz", "x"),
            ]),
        );
        f.format = 9;
        f.name = String::new();
        let got = errs(&f);
        assert_eq!(
            got,
            vec![
                iss(None, FlowIssueCode::Format, "format"),
                iss(None, FlowIssueCode::Field, "name"),
                iss(None, FlowIssueCode::Role, "roles.?"),
                iss(Some("a"), FlowIssueCode::Role, "role"),
                FlowIssue { node: None, code: FlowIssueCode::Unsupported, field: Some("kind".into()) },
                iss(Some("a"), FlowIssueCode::Id, "id"),
                iss(Some("a"), FlowIssueCode::Role, "role"),
                iss(Some("a"), FlowIssueCode::Field, "prompt"),
                iss(Some("g"), FlowIssueCode::Ref, "of"),
            ]
        );
        // 同一个节点内部：id、title、种类相关的检查按文档顺序
        let f = jf(json!([with(with(with(ag("a"), "title", json!("")), "prompt", json!("")), "retries", json!(9))]));
        assert_eq!(
            errs(&f),
            vec![
                iss(Some("a"), FlowIssueCode::Field, "title"),
                iss(Some("a"), FlowIssueCode::Field, "prompt"),
                iss(Some("a"), FlowIssueCode::Field, "retries"),
            ]
        );
    }

    #[test]
    fn check_is_deterministic_and_total() {
        let f = jf(json!([{"kind": "loop", "id": "l", "max": u32::MAX, "until": {"all": []}, "body": []}]));
        assert_eq!(check(&f), check(&f));
        let f = jf(json!([ag_out("p", list_out(2)), mp("m", "p", "items", u32::MAX, json!([ag("w")]))]));
        assert!(check(&f).bounds.is_none());
    }

    #[test]
    fn oversized_input_is_cut_off_early() {
        // 200 个串起来的 review gate：只报 size，不逐个检查
        let mut body = vec![ag_out("p", list_out(2))];
        let mut prev = ("p".to_string(), "items".to_string());
        for i in 0..200 {
            let id = format!("g{i}");
            body.push(gate_review(&id, &prev.0, &prev.1));
            prev = (id, "approved".into());
        }
        let c = check(&jf(Value::Array(body)));
        assert_eq!(c.errors, vec![iss(None, FlowIssueCode::Size, "body")]);
        assert_eq!(c.bounds, None);

        // 50 个角色串起来：只报 size "roles"，不逐个检查
        let mut roles = serde_json::Map::new();
        for i in 0..50 {
            roles.insert(format!("r{i:02}"), json!({"differ_from": format!("r{:02}", (i + 1) % 50), "label": ""}));
        }
        let c = check(&flow_json(Value::Object(roles), json!([gate_confirm("g")])));
        assert_eq!(c.errors, vec![iss(None, FlowIssueCode::Size, "roles")]);

        // 40 层 loop：不会爬栈，只报 size "body"
        let mut inner = FlowNode::Agent {
            id: "a".into(),
            title: None,
            role: "a".into(),
            prompt: "p".into(),
            inputs: vec![],
            outputs: BTreeMap::new(),
            changes: FlowChanges::Keep,
            retries: 0,
        };
        for i in 0..40 {
            inner = FlowNode::Loop {
                id: format!("l{i}"),
                title: None,
                max: 1,
                until: FlowCond { all: vec![] },
                body: vec![inner],
            };
        }
        let mut f = jf(json!([gate_confirm("g")]));
        f.body = vec![inner];
        let c = check(&f);
        assert_eq!(c.errors, vec![iss(None, FlowIssueCode::Size, "body")]);
        // 先拆掉再释放，避免测试自己的 drop 递归过深
        fn unwind(mut n: FlowNode) {
            while let FlowNode::Loop { body, .. } = &mut n {
                match body.pop() {
                    Some(next) => n = next,
                    None => break,
                }
            }
        }
        unwind(std::mem::replace(&mut f.body[0], FlowNode::Unknown));
    }

    #[test]
    fn malformed_names_are_not_echoed() {
        let long = "Bad Name ".repeat(150);
        assert!(long.len() > 1000);
        // 步骤 id
        let f = jf(json!([with(ag("a"), "id", json!(long))]));
        assert_eq!(errs(&f), vec![FlowIssue { node: None, code: FlowIssueCode::Id, field: Some("id".into()) }]);
        // 角色名
        let f = flow_json(json!({ long.clone(): {"label": ""} }), json!([gate_confirm("g")]));
        assert_eq!(
            errs(&f),
            vec![iss(None, FlowIssueCode::Role, "roles.?"), iss(None, FlowIssueCode::Field, "roles.?.label")]
        );
        // 输出字段名
        let f = jf(json!([ag_out("a", json!({ long.clone(): {"type": "enum", "values": ["x"]} }))]));
        assert_eq!(
            errs(&f),
            vec![
                iss(Some("a"), FlowIssueCode::Field, "outputs.?"),
                iss(Some("a"), FlowIssueCode::Field, "outputs.?.values")
            ]
        );
        // 用了非法 id 的节点上的其他问题也不带名字
        let f = jf(json!([with(with(ag("a"), "id", json!(long)), "retries", json!(9))]));
        assert!(errs(&f).iter().all(|i| i.node.is_none()));
    }

    #[test]
    fn more_reference_rules() {
        let v = |tests: Vec<Value>, body: Value| lp("lo", 2, tests, body);
        let pass = |s: &str| test_eq(s, "verdict", json!("pass"));
        let ref_err = |node: &str, field: &str| vec![iss(Some(node), FlowIssueCode::Ref, field)];
        let num = || json!({"x": {"type": "number"}});

        // loop L { map M { a (inputs b.x) }, b }：嵌套块里往后引用外层 loop 的后面的步骤
        let f = jf(json!([
            ag_out("p", list_out(2)),
            gate_review("g", "p", "items"),
            v(
                vec![pass("c")],
                json!([
                    mp("ma", "g", "approved", 2, json!([ag_in("a", "b", "x")])),
                    ag_out("b", num()),
                    ag_out("c", verdict())
                ])
            ),
        ]));
        // M 在 loop 里引用 loop 外的 g 是可见的；错误只有 a 的输入
        assert_eq!(errs(&f), ref_err("a", "inputs[0].ref"));

        // map 体里的「上一轮」引用：父级不是 loop
        let f = jf(json!([
            ag_out("p", list_out(2)),
            gate_review("g", "p", "items"),
            mp("ma", "g", "approved", 2, json!([ag_in("a", "b", "x"), ag_out("b", num())])),
        ]));
        assert_eq!(errs(&f), ref_err("a", "inputs[0].ref"));

        // 引用兄弟 loop / 兄弟 map 里的步骤
        let f = jf(json!([lp("l1", 1, vec![pass("x")], json!([ag_out("x", verdict())])), ag_in("a", "x", "verdict"),]));
        assert_eq!(errs(&f), ref_err("a", "inputs[0].ref"));
        let f = jf(json!([
            ag_out("p", list_out(2)),
            gate_review("g", "p", "items"),
            mp("m1", "g", "approved", 2, json!([ag_out("x", verdict())])),
            mp("m2", "g", "approved", 2, json!([ag_in("a", "x", "verdict")])),
        ]));
        assert_eq!(errs(&f), ref_err("a", "inputs[0].ref"));

        // loop 里的 map 体里引用这个 loop 里更早的步骤：可以
        let f = jf(json!([
            ag_out("p", list_out(2)),
            gate_review("g", "p", "items"),
            v(
                vec![pass("c")],
                json!([
                    ag_out("e", num()),
                    mp("ma", "g", "approved", 2, json!([ag_in("a", "e", "x")])),
                    ag_out("c", verdict())
                ])
            ),
        ]));
        assert_eq!(errs(&f), vec![]);

        // until 指向 loop 外更早的步骤
        let f = jf(json!([ag_out("o", verdict()), v(vec![pass("o")], json!([ag("a")]))]));
        assert_eq!(errs(&f), ref_err("lo", "until[0].ref"));

        // gate 链：g2 of g1.approved，map over g2.approved，没有 ungated_map 警告
        let f = jf(json!([
            ag_out("p", list_out(2)),
            gate_review("g1", "p", "items"),
            gate_review("g2", "g1", "approved"),
            mp("ma", "g2", "approved", 2, json!([ag("w")])),
        ]));
        let c = check(&f);
        assert_eq!((c.errors, c.warnings), (vec![], vec![]));

        // gate of 指向枚举输出：GateOf；map over 这个 gate 的 approved：MapOver
        let f = jf(json!([
            ag_out("p", verdict()),
            gate_review("g", "p", "verdict"),
            mp("ma", "g", "approved", 2, json!([ag("w")])),
        ]));
        assert_eq!(
            errs(&f),
            vec![iss(Some("g"), FlowIssueCode::GateOf, "of"), iss(Some("ma"), FlowIssueCode::MapOver, "over")]
        );

        // 重复的 id：引用解析到第一个，它不可见时是 ref，同时重复的那个报 id
        let f = jf(json!([
            lp("l1", 1, vec![pass("x")], json!([ag_out("x", verdict())])),
            ag_out("x", verdict()),
            ag_in("a", "x", "verdict"),
        ]));
        assert_eq!(
            errs(&f),
            vec![iss(Some("x"), FlowIssueCode::Id, "id"), iss(Some("a"), FlowIssueCode::Ref, "inputs[0].ref")]
        );

        // differ_from 两个角色互指
        let f = flow_json(json!({"a": {"differ_from": "b"}, "b": {"differ_from": "a"}}), json!([gate_confirm("g")]));
        assert_eq!(
            errs(&f),
            vec![
                iss(None, FlowIssueCode::Role, "roles.a.differ_from"),
                iss(None, FlowIssueCode::Role, "roles.b.differ_from")
            ]
        );
    }

    fn question() -> Value {
        json!({"kind":"gate","form":"question","id":"q","note":"Which?","options":[{"value":"y"},{"value":"n"}]})
    }

    fn branch(body: Value) -> Value {
        json!({"when":{"all":[test_eq("q","choice",json!("y"))]},"body":body})
    }

    fn choice(id: &str, body: Value, otherwise: Value) -> Value {
        json!({"kind":"choice","id":id,"branches":[branch(body)],"otherwise":otherwise})
    }

    #[test]
    fn routing_fields_and_issue_order() {
        use FlowIssueCode::*;
        let judge = json!({"kind":"judge","id":"j","question":"ok?","values":["a","b"]});
        let route = choice("b", json!([ag("s")]), json!([]));
        let bad = |test: Value| with(route.clone(), "branches", json!([{"when":{"all":[test]},"body":[ag("s")]}]));
        let cmp = test_eq("q", "choice", json!("y"));
        let cases = [
            (json!({"kind":"check","id":"c","name":"A"}), Field, "name"),
            (with(judge.clone(), "question", json!(" ")), Field, "question"),
            (with(judge.clone(), "question", json!("é".repeat(1025))), Field, "question"),
            (with(judge.clone(), "values", json!(["a"])), Field, "values"),
            (with(judge.clone(), "values", json!(["a", "a"])), Field, "values"),
            (with(judge.clone(), "values", json!(["a", "a-b"])), Field, "values"),
            (with(judge.clone(), "retries", json!(4)), Field, "retries"),
            (
                with(judge.clone(), "inputs", json!(vec![json!({"ref":{"step":"q","field":"choice"}}); 9])),
                Size,
                "inputs",
            ),
            (with(judge.clone(), "inputs", json!([{"ref":{"step":"j","field":"value"}}])), Ref, "inputs[0].ref"),
            (
                with(judge, "inputs", json!([{"ref":{"step":"q","field":"choice"},"label":""}])),
                Field,
                "inputs[0].label",
            ),
            (with(question(), "of", json!({"step":"s","field":"x"})), GateOf, "of"),
            (with(question(), "note", Value::Null), Field, "note"),
            (with(question(), "note", json!(" ")), Field, "note"),
            (with(question(), "note", json!("x".repeat(1025))), Field, "note"),
            (with(question(), "options", json!([{"value":"a"}])), Field, "options"),
            (with(question(), "options", json!([{"value":"a"},{"value":"a"}])), Field, "options[1].value"),
            (with(question(), "options", json!([{"value":"-"},{"value":"b"}])), Field, "options[0].value"),
            (
                with(question(), "options", json!([{"value":"a","label":"a\nb"},{"value":"b"}])),
                Field,
                "options[0].label",
            ),
            (with(gate_confirm("g"), "options", question()["options"].clone()), Field, "options"),
            (with(route.clone(), "branches", json!([])), Field, "branches"),
            (with(route.clone(), "branches", json!(vec![branch(json!([])); 9])), Field, "branches"),
            (choice("b", json!([]), json!([])), Empty, "branches"),
            (
                with(
                    route.clone(),
                    "branches",
                    json!([with(branch(json!([ag("s")])), "title", json!("x".repeat(81)))]),
                ),
                Field,
                "branches[0].title",
            ),
            (with(route.clone(), "branches", json!([{"when":{"all":[]},"body":[ag("s")]}])), Field, "branches[0].when"),
            (
                with(route.clone(), "branches", json!([{"when":{"all":vec![cmp.clone();5]},"body":[ag("s")]}])),
                Field,
                "branches[0].when",
            ),
            (bad(test_eq("q", "answer", json!("y"))), Cond, "branches[0].when[0]"),
            (bad(test_eq("q", "choice", json!("z"))), Cond, "branches[0].when[0]"),
            (bad(test_eq("s", "x", json!("y"))), Ref, "branches[0].when[0].ref"),
            (bad(with(cmp, "op", json!("future"))), Unsupported, "branches[0].when[0].op"),
        ];
        for (node, code, path) in cases {
            let id = node["id"].as_str().unwrap();
            let f = if id == "q" { jf(json!([node])) } else { jf(json!([question(), node])) };
            assert_eq!(errs(&f).first(), Some(&iss(Some(id), code, path)), "{node}");
        }
        let invalid = |id| json!({"kind":"check","id":id,"name":"?"});
        let f = jf(
            json!([question(),{"kind":"choice","id":"b","title":"","branches":[branch(json!([invalid("x")])),branch(json!([invalid("y")]))],"otherwise":[invalid("z")]}]),
        );
        assert_eq!(errs(&f).iter().filter_map(|e| e.node.as_deref()).collect::<Vec<_>>(), ["b", "x", "y", "z"]);
    }

    #[test]
    fn branch_scope_and_independent_worst_cases() {
        let test = json!({"kind":"check","id":"c","name":"run-test"});
        let judge = json!({"kind":"judge","id":"j","question":"ok?","values":["yes","no"],"retries":3,
            "inputs":[{"ref":{"step":"c","field":"output"}},{"ref":{"step":"q","field":"answer"}}]});
        let work = with(ag_in("a", "j", "reason"), "retries", json!(2));
        let cond = vec![test_eq("c", "result", json!("pass")), test_eq("j", "value", json!("yes"))];
        let route = choice("b", json!([work]), json!([test, judge]));
        let f = jf(json!([question(), lp("l", 5, cond.clone(), json!([route]))]));
        assert_eq!(check(&f).bounds, Some(FlowBounds { max_dispatches: 15, max_parallel: 1, max_judge_calls: 20 }));
        let source = ag_out("src", list_out(2));
        let route = choice("b", json!([source]), json!([ag_in("y", "src", "items")]));
        let f = jf(json!([
            question(),
            route,
            gate_review("g", "src", "items"),
            mp("m", "g", "approved", 2, json!([ag_in("z", "src", "items")]))
        ]));
        assert_eq!(errs(&f), [iss(Some("y"), FlowIssueCode::Ref, "inputs[0].ref")]);
        let no_options = with(question(), "options", json!([]));
        assert_eq!(
            errs(&jf(json!([no_options, ag_in("a", "q", "choice")]))),
            [iss(Some("a"), FlowIssueCode::Ref, "inputs[0].ref")]
        );
        let f = jf(json!([question(), lp("l", 2, cond, json!([choice("b", json!([test]), json!([judge]))]))]));
        assert_eq!(errs(&f).first(), Some(&iss(Some("l"), FlowIssueCode::Empty, "body")));
        for (step, field, value) in
            [("c", "result", "unknown"), ("c", "output", "pass"), ("j", "value", "pass"), ("j", "reason", "yes")]
        {
            let f = jf(json!([
                question(),
                lp("l", 2, vec![test_eq(step, field, json!(value))], json!([test, judge, ag("a")]))
            ]));
            assert_eq!(errs(&f), [iss(Some("l"), FlowIssueCode::Cond, "until[0]")]);
        }
    }

    #[test]
    fn choice_counts_for_depth_and_size_but_branches_do_not() {
        let nested = |n| (0..n).fold(ag("a"), |body, i| choice(&format!("b{i}"), json!([body]), json!([])));
        assert!(errs(&jf(json!([question(), nested(4)]))).is_empty());
        assert_eq!(errs(&jf(json!([question(), nested(5)]))), [iss(Some("b0"), FlowIssueCode::Size, "branches")]);
        assert_eq!(errs(&jf(json!([question(), nested(17)]))), [iss(None, FlowIssueCode::Size, "body")]);
        for count in [62, 63] {
            let steps: Vec<_> = (0..count).map(|i| gate_confirm(&format!("s{i}"))).collect();
            let f = jf(json!([question(), choice("b", json!([]), json!(steps))]));
            assert_eq!(stats(&f.body).nodes, count + 2);
            assert_eq!(errs(&f).is_empty(), count == 62);
        }
        for (name, ok) in [("a-_1", true), ("", false), ("A", false), ("abc.", false), (&"a".repeat(33), false)] {
            assert_eq!(check_name(name), ok);
        }
    }

    #[test]
    fn sibling_inputs_only_cross_rounds_in_the_same_loop() {
        let source = ag_out("src", verdict());
        let readers = json!([
            ag_in("use_it","src","verdict"),
            {"kind":"judge","id":"j","question":"why?","values":["a","b"],
             "inputs":[{"ref":{"step":"src","field":"verdict"}}]}
        ]);
        for route in [choice("b", json!([source]), readers.clone()), choice("b", readers, json!([source]))] {
            let until = test_eq("src", "verdict", json!("pass"));
            assert!(errs(&jf(json!([question(), lp("l", 2, vec![until], json!([route]))]))).is_empty());
            let expected = [
                iss(Some("use_it"), FlowIssueCode::Ref, "inputs[0].ref"),
                iss(Some("j"), FlowIssueCode::Ref, "inputs[0].ref"),
            ];
            assert_eq!(errs(&jf(json!([question(), route]))), expected);
            let map = mp("m", "items", "items", 2, json!([route]));
            assert_eq!(errs(&jf(json!([question(), ag_out("items", list_out(2)), map]))), expected);
        }
    }

    #[test]
    fn until_can_read_a_branch_but_when_over_and_of_cannot_read_its_sibling() {
        let src = ag_out("src", with(list_out(1), "verdict", verdict()["verdict"].clone()));
        let when = test_eq("src", "verdict", json!("pass"));
        let users = json!([
            {"kind":"choice","id":"inner","branches":[{"when":{"all":[when]},"body":[gate_confirm("g")]}]},
            mp("m","src","items",1,json!([ag("work")])),
            gate_review("review","src","items")
        ]);
        for route in [choice("b", json!([src]), users.clone()), choice("b", users, json!([src]))] {
            let loop_node = lp("l", 2, vec![when.clone()], json!([route]));
            assert_eq!(
                errs(&jf(json!([question(), loop_node]))),
                [
                    iss(Some("inner"), FlowIssueCode::Ref, "branches[0].when[0].ref"),
                    iss(Some("m"), FlowIssueCode::Ref, "over"),
                    iss(Some("review"), FlowIssueCode::Ref, "of"),
                ]
            );
        }
    }

    #[test]
    fn excess_nesting_points_to_the_constructs_own_body_or_branches() {
        for (node, field) in [
            (lp("deep", 1, vec![test_eq("a", "verdict", json!("pass"))], json!([ag_out("a", verdict())])), "body"),
            (mp("deep", "items", "items", 1, json!([ag("a")])), "body"),
            (choice("deep", json!([ag("a")]), json!([])), "branches"),
        ] {
            let tree = (0..4).fold(node, |inner, i| choice(&format!("b{i}"), json!([inner]), json!([])));
            let flow = jf(json!([question(), ag_out("items", list_out(1)), tree]));
            assert_eq!(errs(&flow), [iss(Some("deep"), FlowIssueCode::Size, field)]);
        }
    }
}
