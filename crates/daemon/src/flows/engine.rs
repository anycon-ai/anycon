//! 流程运行的调度核心（docs/spec/daemon.md § 30.3「运行时取到哪一次」、§ 30.7、§ 30.8「失败和重来」、§ 30.10）：
//! 给定一份校验过的定义、这次运行已有的执行记录和人在恢复时给的东西，算出下一步做什么。纯函数，不读库、不碰会话和 git。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::run_store::LaneRow;
use anycon_protocol::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 嵌套深度的硬上限。校验过的定义最多 4 层（§ 30.2），校验本身对 16 层以上的定义只报 `size`；
/// 这里再留一倍余量，保证没校验过的输入也不会让递归失控。
const MAX_NEST: usize = 32;
/// 定义里的 `max` 实际最多算到多少轮。校验保证 `max` ≤ 20，这个上限只是防止没校验过的输入给出一个巨大的 `max`。
/// 人在恢复时再给的轮次不受它限制：那些轮次受运行的派发上限约束。
pub(crate) const MAX_ROUNDS: u32 = 1000;
/// 限额恢复时间超过这么远就不自动恢复（24 小时）。
const LIMIT_HORIZON_MS: u64 = 24 * 3600 * 1000;

// ---- 人在恢复时给的东西 ----

/// 人在恢复时给的东西（§ 30.10「人在恢复时给的东西都落库」）。daemon 内部以 JSON 存库，不在线路上；
/// 每个字段都有缺省，所以旧版本存的 JSON 也能读。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredOverrides")]
pub struct Overrides {
    /// key：步骤位置的 [`pos_key`] 或合并的 [`merge_key`]；值：恢复时再给的次数（§ 30.10 `error` / `bad_output`）。
    #[serde(default)]
    pub extra_attempts: BTreeMap<String, u32>,
    /// key：`loop` 位置的 [`pos_key`]。
    #[serde(default)]
    pub loops: BTreeMap<String, LoopOverride>,
    /// 恢复后的收尾只针对当时的执行和轮次（§ 30.8、§ 30.10）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub closeouts: BTreeMap<u64, ResumeCloseout>,
    /// 合并位置上人指定的角色和动作，只对这个位置生效。
    #[serde(default)]
    pub merges: BTreeMap<String, MergeOverride>,
    /// 合并开始尝试开会话前计一次派发；建会话失败或 daemon 重启也不重复计数。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub merge_dispatches: BTreeSet<u64>,
    /// 取消后的合并恢复已经完成或已安全放弃，不再触碰该位置的工作区。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub cancel_handled: BTreeSet<u64>,
    /// 取消维护已逐项处理完；终态被再次唤醒时不用重新捕获工作区。
    #[serde(default)]
    pub cancel_complete: bool,
    /// 已确认运行保存的引用全部删除（或本来就没有），不再启动 git 查询。
    #[serde(default)]
    pub refs_cleaned: bool,
}

/// 兼容旧的单执行收尾记录；再次写库时只写按 seq 分组的表。
#[derive(Default, Deserialize)]
#[serde(default)]
struct StoredOverrides {
    extra_attempts: BTreeMap<String, u32>,
    loops: BTreeMap<String, LoopOverride>,
    closeouts: BTreeMap<u64, ResumeCloseout>,
    closeout: Option<ResumeCloseout>,
    merges: BTreeMap<String, MergeOverride>,
    merge_dispatches: BTreeSet<u64>,
    cancel_handled: BTreeSet<u64>,
    cancel_complete: bool,
    refs_cleaned: bool,
}

impl From<StoredOverrides> for Overrides {
    fn from(mut stored: StoredOverrides) -> Self {
        if let Some(old) = stored.closeout {
            stored.closeouts.entry(old.seq).or_insert(old);
        }
        Self {
            extra_attempts: stored.extra_attempts,
            loops: stored.loops,
            closeouts: stored.closeouts,
            merges: stored.merges,
            merge_dispatches: stored.merge_dispatches,
            cancel_handled: stored.cancel_handled,
            cancel_complete: stored.cancel_complete,
            refs_cleaned: stored.refs_cleaned,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeOverride {
    pub role: Option<String>,
    pub action: Option<FlowMergeAction>,
}

pub(super) fn resolver(node: &FlowNode) -> Option<&FlowResolve> {
    match node {
        FlowNode::Parallel { resolve, .. } | FlowNode::Map { resolve, .. } => resolve.as_ref(),
        _ => None,
    }
}

/// 没开过会话的合并被打断才是 git 合并本身中断；会话中断仍是冲突处理失败。
pub(super) fn git_merge_interrupted(exec: &FlowExec) -> bool {
    exec.merge.is_some() && exec.session_id.is_none() && exec.error.as_ref().is_some_and(|e| e.code == "interrupted")
}

impl Overrides {
    pub fn closeout_mut(&mut self, seq: u64) -> &mut ResumeCloseout {
        self.closeouts.entry(seq).or_insert_with(|| ResumeCloseout { seq, ..Default::default() })
    }
}

/// 当前执行恢复时要重做的收尾。轮次 0 表示还没有结束过一轮。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeCloseout {
    pub seq: u64,
    pub cancelled_at: Option<u64>,
    pub skip_background_at: Option<u64>,
    pub continue_at: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recheck_worktree: bool,
    /// 补要输出的消息的第几代（§ 30.16）：agent 不可用之后恢复清掉「已经补要过」时加一，让这次补要用新的 `message_id`
    /// （[`reask_message_id_gen`]）；沿用旧的话会话把它当重复消息，什么都不发。限额的暂停不动它。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reask_gen: u32,
    /// 远程检查的 `check_id` 第几代（§ 30.22）：C 把一次已经接受的检查记成 `cancelled` 之后，同一个 `check_id` 重发只会拿回那条
    /// 记录、不会再跑，所以加一换一个 id。还没被接受就被拒绝的、断线的都不动它。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub check_gen: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// 人对一个 `loop`（按它的位置）给的东西。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopOverride {
    /// `loop_max` 上选 `again`：再给几轮。
    #[serde(default)]
    pub extra_rounds: u32,
    /// `proceed`：第 r 轮结束、条件不成立时也离开这个 `loop`。存的是轮次而不是布尔：
    /// 调度每次都从第 1 轮重新走一遍，布尔会让第 1 轮就离开。
    #[serde(default)]
    pub proceed_at_round: Option<u32>,
    /// 任何一次 `again`（不论是在 `loop_max` 还是在 `no_progress` 上选的）：给它那一轮记在这里，
    /// 这个轮次以内（含）不再查有没有进展。
    #[serde(default)]
    pub progress_ok_through_round: u32,
}

/// 一个位置的键：外面每一层写成 `<节点>#<序号>/`，再接节点自己的 id，如 `each#2/work#1/build`。
/// `loop` 自己的键用它自己的 id 和它自己的 `at`（不含它自己的轮次）。
pub fn pos_key(node: &str, at: &[FlowAt]) -> String {
    let mut s = String::new();
    for a in at {
        s.push_str(&a.node);
        s.push('#');
        s.push_str(&a.index.to_string());
        s.push('/');
    }
    s.push_str(node);
    s
}

/// 合并位置的恢复键；parallel 的不同分支共享 at，所以还必须带序号。
pub(super) fn merge_key(node: &str, at: &[FlowAt], index: u32) -> String {
    format!("merge:{}#{index}", pos_key(node, at))
}

// ---- 定义的索引 ----

#[derive(Clone)]
struct Info<'a> {
    /// 先序编号：定义里从上到下的顺序。
    pre: usize,
    /// 直接外层的 `loop` / `map`。
    parent: Option<&'a str>,
    /// 外面所有 `loop` / `map` 的 id，从外到内。
    chain: Vec<&'a str>,
    /// 分支路径只用于判断跨分支引用，不计入执行位置。
    choices: Vec<(usize, usize)>,
    node: &'a FlowNode,
}

#[derive(Clone)]
struct Index<'a> {
    nodes: HashMap<&'a str, Info<'a>>,
}

impl<'a> Index<'a> {
    /// 用显式的栈走一遍定义，不递归。重复的 id 以先出现的为准。
    fn new(body: &'a [FlowNode]) -> Self {
        let mut nodes = HashMap::new();
        let mut counter = 0usize;
        let mut stack: Vec<_> = body.iter().rev().map(|n| (n, Vec::new(), Vec::new())).collect();
        while let Some((node, chain, choices)) = stack.pop() {
            let Some(id) = node.id() else { continue };
            let pre = counter;
            counter += 1;
            match node {
                FlowNode::Choice { branches, otherwise, .. } => {
                    // 栈逆序压入，分支与构件共享位置，otherwise 按最后一个分支处理。
                    let bodies = branches.iter().enumerate().rev().map(|(i, b)| (i, &b.body));
                    for (i, body) in std::iter::once((branches.len(), otherwise)).chain(bodies) {
                        let mut path = choices.clone();
                        path.push((pre, i));
                        stack.extend(body.iter().rev().map(|n| (n, chain.clone(), path.clone())));
                    }
                }
                FlowNode::Parallel { branches, .. } => {
                    // 和 choice 一样保留分支路径，分支不增加执行位置。
                    for (i, branch) in branches.iter().enumerate().rev() {
                        let mut path = choices.clone();
                        path.push((pre, i));
                        stack.extend(branch.body.iter().rev().map(|n| (n, chain.clone(), path.clone())));
                    }
                }
                FlowNode::Loop { body, .. } | FlowNode::Map { body, .. } => {
                    let mut inner = chain.clone();
                    inner.push(id);
                    stack.extend(body.iter().rev().map(|n| (n, inner.clone(), choices.clone())));
                }
                _ => {}
            }
            nodes.entry(id).or_insert(Info { pre, parent: chain.last().copied(), chain, choices, node });
        }
        Index { nodes }
    }
}

/// 开始运行时查整份定义，包括没有选中的分支：每个 `check` 步骤的 id 和它的检查名。
pub(super) fn check_steps(body: &[FlowNode]) -> std::collections::BTreeMap<&str, &str> {
    Index::new(body)
        .nodes
        .into_iter()
        .filter_map(|(id, entry)| match entry.node {
            FlowNode::Check { name, .. } => Some((id, name.as_str())),
            _ => None,
        })
        .collect()
}

/// 快照中按标识符查找步骤，包含所有分支。
pub(super) fn find_node<'a>(body: &'a [FlowNode], id: &str) -> Option<&'a FlowNode> {
    Some(Index::new(body).nodes.get(id)?.node)
}

// ---- 引用的解析（§ 30.3「运行时取到哪一次」） ----

fn ok_output<'a>(execs: &'a [FlowExec], node: &str, at: &[FlowAt], field: &str) -> Option<&'a Value> {
    execs
        .iter()
        .filter(|e| e.status == FlowExecStatus::Ok && e.node == node && e.at == at)
        .max_by_key(|e| e.seq)
        .and_then(|e| e.outputs.get(field))
}

fn resolve_in<'a>(
    idx: &Index<'_>,
    execs: &'a [FlowExec],
    r: &FlowRef,
    from_node: &str,
    from_at: &[FlowAt],
) -> Option<&'a Value> {
    let target = idx.nodes.get(r.step.as_str())?;
    let from = idx.nodes.get(from_node)?;
    if target.pre < from.pre && !super::validate::different_branches(&target.choices, &from.choices) {
        // 往前引用：外面各层上位置相同。
        let k = target.chain.len();
        let prefix = from_at.get(..k)?;
        if prefix.iter().zip(&target.chain).any(|(a, c)| a.node != *c) {
            return None;
        }
        return ok_output(execs, &r.step, prefix, &r.field);
    }
    if target.pre == from.pre || !matches!(from.node, FlowNode::Agent { .. } | FlowNode::Judge { .. }) {
        return None;
    }
    // 引用上一轮：两者属于同一个 loop 的体，可以在不同分支。
    let parent = target.parent?;
    if from.parent != Some(parent) || !matches!(idx.nodes.get(parent)?.node, FlowNode::Loop { .. }) {
        return None;
    }
    let k = target.chain.len();
    let prefix = from_at.get(..k)?;
    let last = prefix.last()?;
    if last.node != parent || last.index < 2 || prefix.iter().zip(&target.chain).any(|(a, c)| a.node != *c) {
        return None;
    }
    let mut pos = prefix.to_vec();
    pos.last_mut()?.index -= 1;
    ok_output(execs, &r.step, &pos, &r.field)
}

/// 一个引用在运行时取到的值（§ 30.3「运行时取到哪一次」）：被引用步骤在确定位置上成功的那次执行的 `outputs[field]`。
/// 往前引用取和 `from_at` 在共有各层上相同的位置；引用上一轮取所在 `loop` 的上一轮，第 1 轮取不到。
/// `map.over` 和 `gate.of` 用 `from_node` = 那个构件 / 步骤自己、`from_at` = 它自己的位置。取不到返回 `None`。
pub fn resolve<'a>(
    flow: &Flow,
    execs: &'a [FlowExec],
    r: &FlowRef,
    from_node: &str,
    from_at: &[FlowAt],
) -> Option<&'a Value> {
    resolve_in(&Index::new(&flow.body), execs, r, from_node, from_at)
}

/// 一个引用背后声明的类型：`agent` 的输出；`review` 形式 `gate` 的 `approved` 是它的 `of` 指向的类型（迭代地顺着 `gate` 链找）。
pub fn output_type<'a>(flow: &'a Flow, r: &FlowRef) -> Option<&'a FlowOutput> {
    declared_output(&Index::new(&flow.body), r)
}

fn declared_output<'a>(idx: &Index<'a>, r: &FlowRef) -> Option<&'a FlowOutput> {
    let mut cur = r;
    for _ in 0..=idx.nodes.len() {
        match idx.nodes.get(cur.step.as_str())?.node {
            FlowNode::Agent { outputs, .. } => return outputs.get(&cur.field),
            FlowNode::Gate { form: FlowGateForm::Review, of: Some(of), .. } if cur.field == "approved" => cur = of,
            _ => return None,
        }
    }
    None
}

/// 一个能取到值的 `agent` 或 `judge` 输入。
pub struct ResolvedInput<'a> {
    /// 消息里这一段的标题：输入的 `label`，再是被引用步骤的 `title`，再是它的 id。
    pub label: String,
    pub output: FlowOutput,
    pub answer: bool,
    pub value: &'a Value,
}

/// 一个 `agent` 或 `judge` 步骤在某个位置上能取到值的输入，按声明的顺序。取不到的不出现（§ 30.3）。
pub fn inputs_for<'a>(flow: &'a Flow, execs: &'a [FlowExec], node: &str, at: &[FlowAt]) -> Vec<ResolvedInput<'a>> {
    let idx = Index::new(&flow.body);
    let Some(Info { node: FlowNode::Agent { inputs, .. } | FlowNode::Judge { inputs, .. }, .. }) = idx.nodes.get(node)
    else {
        return vec![];
    };
    let mut out = Vec::new();
    for input in inputs {
        let r = &input.reference;
        let Some(value) = resolve_in(&idx, execs, r, node, at) else { continue };
        let Some(source) = idx.nodes.get(r.step.as_str()).map(|i| i.node) else { continue };
        let (title, output, answer) = match source {
            FlowNode::Gate { form: FlowGateForm::Question, title, options, .. } => {
                let output = match r.field.as_str() {
                    "answer" => FlowOutput::Text { max_bytes: Some(4096) },
                    "choice" if !options.is_empty() => {
                        FlowOutput::Enum { values: options.iter().map(|o| o.value.clone()).collect() }
                    }
                    _ => continue,
                };
                (title, output, true)
            }
            FlowNode::Check { title, .. } => {
                let output = match r.field.as_str() {
                    "result" => FlowOutput::Enum { values: vec!["pass".into(), "fail".into()] },
                    "output" => FlowOutput::Text { max_bytes: None },
                    _ => continue,
                };
                (title, output, false)
            }
            FlowNode::Judge { title, values, .. } => {
                let output = match r.field.as_str() {
                    "value" => FlowOutput::Enum { values: values.clone() },
                    "reason" => FlowOutput::Text { max_bytes: Some(1024) },
                    _ => continue,
                };
                (title, output, false)
            }
            FlowNode::Agent { title, .. } | FlowNode::Gate { title, .. } => {
                let Some(output) = declared_output(&idx, r) else { continue };
                (title, output.clone(), false)
            }
            _ => continue,
        };
        let label = input.label.as_ref().or(title.as_ref()).unwrap_or(&r.step).clone();
        out.push(ResolvedInput { label, output, value, answer });
    }
    out
}

/// `map` 当前的条目。
pub struct CurrentItem<'a> {
    pub index: u32,
    /// `min(列表长度, map.max)`。
    pub count: u32,
    /// 列表声明的字段名。
    pub fields: &'a [String],
    pub value: &'a Value,
}

/// `at` 里最内层的 `map` 在 `at` 中的下标。
fn innermost_map(idx: &Index<'_>, at: &[FlowAt]) -> Option<usize> {
    at.iter().rposition(|a| matches!(idx.nodes.get(a.node.as_str()).map(|i| i.node), Some(FlowNode::Map { .. })))
}

fn map_items<'a>(idx: &Index<'_>, execs: &'a [FlowExec], map: &str, at: &[FlowAt]) -> (&'a [Value], u32) {
    let Some(FlowNode::Map { over, max, .. }) = idx.nodes.get(map).map(|i| i.node) else { return (&[], 0) };
    let items: &[Value] = resolve_in(idx, execs, over, map, at).and_then(Value::as_array).map_or(&[], |v| v.as_slice());
    let count = u32::try_from(items.len()).unwrap_or(u32::MAX).min(*max);
    (items, count)
}

/// `at` 里最内层 `map` 的当前条目：序号、总数、列表声明的字段和条目对象。没有 `map` 或条目取不到时 `None`。
pub fn current_item<'a>(flow: &'a Flow, execs: &'a [FlowExec], at: &[FlowAt]) -> Option<CurrentItem<'a>> {
    let idx = Index::new(&flow.body);
    let j = innermost_map(&idx, at)?;
    let elem = &at[j];
    let (items, count) = map_items(&idx, execs, &elem.node, &at[..j]);
    let value = items.get(usize::try_from(elem.index.checked_sub(1)?).ok()?)?;
    let FlowNode::Map { over, .. } = idx.nodes.get(elem.node.as_str())?.node else { return None };
    let fields: &'a [String] = match output_type(flow, over) {
        Some(FlowOutput::List { fields, .. }) => fields,
        _ => &[],
    };
    Some(CurrentItem { index: elem.index, count, fields, value })
}

/// 当前条目开始时运行分支上的提交：`at` 里到最内层 `map`（含它的条目序号）为止的前缀下、`seq` 最小且带 `input_sha` 的执行的 `input_sha`。
/// `at` 里没有 `map`、或者这个条目还没有执行过，返回 `None`。
pub fn item_start_sha(flow: &Flow, execs: &[FlowExec], at: &[FlowAt]) -> Option<String> {
    let idx = Index::new(&flow.body);
    let j = innermost_map(&idx, at)?;
    let prefix = &at[..=j];
    execs
        .iter()
        .filter(|e| e.at.starts_with(prefix) && e.input_sha.is_some())
        .min_by_key(|e| e.seq)
        .and_then(|e| e.input_sha.clone())
}

// ---- 调度 ----

/// 下一步做什么。
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// 同一层分叉动作必须先一起落库，parallel 的各分支才共享分叉点。
    Fork {
        node: String,
        at: Vec<FlowAt>,
        indices: Vec<u32>,
        map: bool,
    },
    LaneDone {
        no: u32,
    },
    Merge {
        no: u32,
    },
    Resolve {
        seq: u64,
    },
    /// 遍历器内部保留分支的书写顺序；对外由 plan 展平。
    Actions(Vec<Action>),
    /// 有 `running`、`waiting` 或 `unknown` 的执行：调用方先把它处理完。
    Busy,
    /// 启动一次 `agent` 步骤的执行。`retry_of` 是被重来的那条失败执行的 `seq`。
    Start {
        node: String,
        at: Vec<FlowAt>,
        attempt: u32,
        retry_of: Option<u64>,
    },
    Check {
        node: String,
        at: Vec<FlowAt>,
        attempt: u32,
        retry_of: Option<u64>,
    },
    Judge {
        node: String,
        at: Vec<FlowAt>,
        attempt: u32,
        retry_of: Option<u64>,
    },
    /// 先持久化选择，下一次规划只读记录。
    Choice {
        node: String,
        at: Vec<FlowAt>,
        branch: u32,
    },
    /// 建一条 `waiting` 的 `gate` 执行；`draft` 是 `review` 形式要人审的列表。
    Gate {
        node: String,
        at: Vec<FlowAt>,
        form: FlowGateForm,
        draft: Option<Vec<Value>>,
    },
    /// 暂停；`node` / `at` 是出问题的步骤或 `loop` 的位置，`node` 为 `None` 表示不是哪个具体步骤的问题（不认识的步骤、嵌套过深）。
    Pause {
        reason: FlowPauseReason,
        node: Option<String>,
        at: Vec<FlowAt>,
        detail: Option<String>,
    },
    /// 一个 `gate` 被答复了 `stop`（它的执行是 `failed`）：取消运行。
    Cancel,
    /// 定义走完了。
    Done,
}

/// 每条顺序车道此刻能做的动作，根车道的 lane 为空。
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub lane: Option<u32>,
    pub plan: Plan,
}

struct Walker<'a> {
    lanes: &'a [LaneRow],
    lane: Option<u32>,
    execs: &'a [FlowExec],
    ov: &'a Overrides,
    idx: Index<'a>,
}

fn at_plus(at: &[FlowAt], node: &str, index: u32) -> Vec<FlowAt> {
    let mut v = at.to_vec();
    v.push(FlowAt { node: node.to_string(), index });
    v
}

fn test_holds(t: &FlowTest, v: Option<&Value>) -> bool {
    let Some(v) = v else { return false };
    match (&t.value, v) {
        (FlowValue::Text(want), Value::String(got)) => match t.op {
            FlowOp::Eq => want == got,
            FlowOp::Ne => want != got,
            _ => false,
        },
        (FlowValue::Number(want), Value::Number(got)) => {
            let Some(got) = got.as_f64() else { return false };
            match t.op {
                FlowOp::Eq => got == *want,
                FlowOp::Ne => got != *want,
                FlowOp::Lt => got < *want,
                FlowOp::Le => got <= *want,
                FlowOp::Gt => got > *want,
                FlowOp::Ge => got >= *want,
                FlowOp::Unknown => false,
            }
        }
        _ => false,
    }
}

impl<'a> Walker<'a> {
    fn at_pos(&self, node: &str, at: &[FlowAt]) -> Vec<&'a FlowExec> {
        self.execs.iter().filter(|e| e.node == node && e.at == at && e.merge.is_none()).collect()
    }

    fn pause(reason: FlowPauseReason, node: Option<&str>, at: &[FlowAt], detail: Option<&str>) -> Plan {
        Plan::Pause { reason, node: node.map(str::to_string), at: at.to_vec(), detail: detail.map(str::to_string) }
    }

    /// 顺序地走一个块。第一个还没做完的步骤给出动作；整块都做完了返回 `None`。
    fn walk(&self, body: &'a [FlowNode], at: &[FlowAt], depth: usize) -> Option<Plan> {
        if self.execs.iter().any(|e| {
            e.lane == self.lane
                && e.merge.is_none()
                && matches!(e.status, FlowExecStatus::Running | FlowExecStatus::Waiting | FlowExecStatus::Unknown)
        }) {
            return Some(Plan::Busy);
        }
        if depth > MAX_NEST {
            return Some(Self::pause(FlowPauseReason::Error, None, at, Some("nesting")));
        }
        body.iter().find_map(|node| self.step(node, at, depth))
    }

    fn step(&self, node: &'a FlowNode, at: &[FlowAt], depth: usize) -> Option<Plan> {
        match node {
            FlowNode::Agent { id, retries, .. } | FlowNode::Judge { id, retries, .. } => {
                self.attempt(node, id, *retries, at)
            }
            FlowNode::Check { id, .. } => self.attempt(node, id, 0, at),
            FlowNode::Choice { id, branches, otherwise, .. } => {
                let Some(record) = self.at_pos(id, at).into_iter().max_by_key(|e| e.seq) else {
                    let branch = branches
                        .iter()
                        .position(|b| {
                            b.when
                                .all
                                .iter()
                                .all(|t| test_holds(t, resolve_in(&self.idx, self.execs, &t.reference, id, at)))
                        })
                        .map_or(0, |i| i as u32 + 1);
                    return Some(Plan::Choice { node: id.clone(), at: at.to_vec(), branch });
                };
                let body = match record.branch {
                    Some(0) => Some(otherwise),
                    Some(i) => branches.get((i - 1) as usize).map(|b| &b.body),
                    None => None,
                };
                match body {
                    Some(body) => self.walk(body, at, depth + 1),
                    None => Some(Self::pause(FlowPauseReason::Error, Some(id), at, Some("unsupported"))),
                }
            }
            FlowNode::Gate { id, form, of, .. } => self.gate(id, *form, of.as_ref(), at),
            FlowNode::Map { id, body, parallel, .. } if *parallel > 1 => {
                let (_, count) = map_items(&self.idx, self.execs, id, at);
                self.parallel(id, at, count, *parallel, Some(body), depth)
            }
            FlowNode::Map { id, body, .. } => {
                let (_, count) = map_items(&self.idx, self.execs, id, at);
                (1..=count).find_map(|i| self.walk(body, &at_plus(at, id, i), depth + 1))
            }
            FlowNode::Loop { id, max, until, body, .. } => self.loop_(id, *max, until, body, at, depth),
            FlowNode::Parallel { id, branches, .. } if !(2..=8).contains(&branches.len()) => {
                Some(Self::pause(FlowPauseReason::Error, Some(id), at, Some("unsupported")))
            }
            FlowNode::Parallel { id, branches, .. } => {
                self.parallel(id, at, branches.len() as u32, branches.len() as u32, None, depth)
            }
            FlowNode::Unknown => Some(Self::pause(FlowPauseReason::Error, None, at, Some("unsupported"))),
        }
    }

    fn parallel(
        &self,
        id: &str,
        at: &[FlowAt],
        count: u32,
        width: u32,
        map_body: Option<&'a Vec<FlowNode>>,
        depth: usize,
    ) -> Option<Plan> {
        let position = |i| if map_body.is_some() { at_plus(at, id, i) } else { at.to_vec() };
        let mut here: Vec<_> = self
            .lanes
            .iter()
            .filter(|l| {
                l.lane.node == id
                    && l.lane.parent == self.lane
                    && (1..=count).any(|i| l.lane.index == i && l.lane.at == position(i))
            })
            .collect();
        here.sort_by_key(|l| l.lane.index);
        if here.len() == count as usize && here.iter().all(|l| l.finished) {
            return None;
        }
        let active = here.iter().filter(|l| !l.finished).count() as u32;
        let indices: Vec<_> = (1..=count)
            .filter(|i| !here.iter().any(|l| l.lane.index == *i))
            .take(width.saturating_sub(active) as usize)
            .collect();
        let mut actions = Vec::new();
        // 先从已完成的前一条合并，再让 map 的下一条从新提交分叉。
        let first = here.iter().filter(|l| !l.finished).min_by_key(|l| l.lane.index).map(|l| l.lane.no);
        for l in here.iter().filter(|l| !l.finished) {
            let lane = &l.lane;
            let latest_merge = self.execs.iter().rev().find(|e| e.merge.as_ref().is_some_and(|m| m.lane == lane.no));
            let plan = match lane.status {
                FlowLaneStatus::Conflict | FlowLaneStatus::Merging
                    if latest_merge.is_some_and(|e| e.status == FlowExecStatus::Failed) =>
                {
                    let latest = latest_merge;
                    let key = merge_key(id, &lane.at, lane.index);
                    let resolve = self.idx.nodes.get(id).and_then(|i| resolver(i.node));
                    let retries = resolve.map_or(0, |r| r.retries);
                    let extra = self.ov.extra_attempts.get(&key).copied().unwrap_or(0);
                    let history: Vec<_> = self
                        .execs
                        .iter()
                        .filter(|e| {
                            e.merge.as_ref().is_some_and(|m| m.lane == lane.no) && e.status == FlowExecStatus::Failed
                        })
                        .collect();
                    let exempt = history
                        .iter()
                        .filter(|e| {
                            e.error.as_ref().is_some_and(|e| {
                                matches!(e.code.as_str(), "taken_over" | "worktree_missing" | "worktree_failed")
                            })
                        })
                        .count();
                    let interrupted =
                        usize::from(history.iter().any(|e| e.error.as_ref().is_some_and(|e| e.code == "interrupted")));
                    let used = (history.len() - exempt - interrupted) as u32;
                    if latest.is_some() && first == Some(lane.no) && used < 1 + retries + extra {
                        Some(Plan::Merge { no: lane.no })
                    } else {
                        Some(Self::pause(
                            if latest.is_some_and(git_merge_interrupted) {
                                FlowPauseReason::Error
                            } else {
                                FlowPauseReason::MergeConflict
                            },
                            Some(id),
                            &lane.at,
                            Some(latest.and_then(|e| e.error.as_ref()).map_or("conflict", |e| e.code.as_str())),
                        ))
                    }
                }
                FlowLaneStatus::Done if first == Some(lane.no) => {
                    let failures = self
                        .execs
                        .iter()
                        .filter(|e| {
                            e.merge.as_ref().is_some_and(|m| m.lane == lane.no)
                                && e.error.as_ref().is_some_and(|e| e.code == "git_state")
                        })
                        .count() as u32;
                    let resumed =
                        self.ov.extra_attempts.get(&merge_key(id, &lane.at, lane.index)).copied().unwrap_or(0);
                    if failures > resumed {
                        Some(Self::pause(FlowPauseReason::GitState, Some(id), &lane.at, Some("git_state")))
                    } else {
                        Some(Plan::Merge { no: lane.no })
                    }
                }
                FlowLaneStatus::Merging => self
                    .execs
                    .iter()
                    .rev()
                    .find(|e| {
                        e.merge.as_ref().is_some_and(|m| m.lane == lane.no)
                            && e.status == FlowExecStatus::Running
                            && e.session_id.is_none()
                            && e.merge.as_ref().is_some_and(|m| !m.conflicts.is_empty())
                    })
                    .map(|e| Plan::Resolve { seq: e.seq }),
                FlowLaneStatus::Conflict => {
                    Some(Self::pause(FlowPauseReason::MergeConflict, Some(id), &lane.at, Some("conflict")))
                }
                FlowLaneStatus::Done => None,
                _ => {
                    let body = match map_body {
                        Some(body) => body.as_slice(),
                        None => match self.idx.nodes.get(id).map(|i| i.node) {
                            Some(FlowNode::Parallel { branches, .. }) => {
                                branches[(lane.index - 1) as usize].body.as_slice()
                            }
                            _ => return Some(Self::pause(FlowPauseReason::Error, Some(id), at, Some("unsupported"))),
                        },
                    };
                    let child = Walker {
                        execs: self.execs,
                        ov: self.ov,
                        lanes: self.lanes,
                        lane: Some(lane.no),
                        idx: self.idx.clone(),
                    };
                    child.walk(body, &lane.at, depth + 1).or(Some(Plan::LaneDone { no: lane.no }))
                }
            };
            match plan {
                Some(Plan::Actions(inner)) => actions.extend(inner),
                Some(Plan::Busy) | None => {}
                Some(plan) => actions.push(Action { lane: Some(lane.no), plan }),
            }
        }
        if !indices.is_empty() {
            actions.push(Action {
                lane: self.lane,
                plan: Plan::Fork { node: id.to_string(), at: at.to_vec(), indices, map: map_body.is_some() },
            });
        }
        Some(Plan::Actions(actions))
    }

    fn attempt(&self, step: &FlowNode, id: &str, retries: u32, at: &[FlowAt]) -> Option<Plan> {
        let start = |attempt, retry_of| {
            let node = id.to_string();
            let at = at.to_vec();
            match step {
                FlowNode::Check { .. } => Plan::Check { node, at, attempt, retry_of },
                FlowNode::Judge { .. } => Plan::Judge { node, at, attempt, retry_of },
                _ => Plan::Start { node, at, attempt, retry_of },
            }
        };
        let here = self.at_pos(id, at);
        if here.iter().any(|e| e.status == FlowExecStatus::Ok) {
            return None;
        }
        let Some(latest) = here.iter().max_by_key(|e| e.seq) else {
            return Some(start(1, None));
        };
        fn code_of(e: &FlowExec) -> Option<&str> {
            e.error.as_ref().map(|x| x.code.as_str())
        }
        // 人接手、daemon 重启打断、运行 worktree 不可用（不是这一步自己的错）的执行不占重试次数。
        let taken_over = here.iter().filter(|e| code_of(e) == Some("taken_over")).count();
        let interrupted = here.iter().any(|e| code_of(e) == Some("interrupted"));
        let no_worktree =
            here.iter().filter(|e| matches!(code_of(e), Some("worktree_missing" | "worktree_failed"))).count();
        let used = here.len() - taken_over - usize::from(interrupted) - no_worktree;
        let extra = self.ov.extra_attempts.get(&pos_key(id, at)).copied().unwrap_or(0);
        let allowed = 1usize.saturating_add(retries as usize).saturating_add(extra as usize);
        if used < allowed {
            let attempt = u32::try_from(here.len() + 1).unwrap_or(u32::MAX);
            return Some(start(attempt, Some(latest.seq)));
        }
        let code = code_of(latest);
        let reason = if matches!(step, FlowNode::Check { .. }) {
            FlowPauseReason::Check
        } else if code == Some("bad_output") {
            FlowPauseReason::BadOutput
        } else {
            FlowPauseReason::Error
        };
        Some(Self::pause(reason, Some(id), at, Some(code.unwrap_or("unknown"))))
    }

    fn gate(&self, id: &'a str, form: FlowGateForm, of: Option<&FlowRef>, at: &[FlowAt]) -> Option<Plan> {
        match self.at_pos(id, at).into_iter().max_by_key(|e| e.seq).map(|e| e.status) {
            Some(FlowExecStatus::Ok) => return None,
            Some(FlowExecStatus::Failed) => return Some(Plan::Cancel),
            _ => {}
        }
        let draft = match form {
            FlowGateForm::Review => Some(
                of.and_then(|r| resolve_in(&self.idx, self.execs, r, id, at))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
            ),
            FlowGateForm::Confirm | FlowGateForm::Question => None,
            FlowGateForm::Unknown => {
                return Some(Self::pause(FlowPauseReason::Error, Some(id), at, Some("unsupported")))
            }
        };
        Some(Plan::Gate { node: id.to_string(), at: at.to_vec(), form, draft })
    }

    /// `until` 在第 `r` 轮是否成立：每个比较取被引用步骤在这一轮的输出。
    fn until_holds(&self, until: &FlowCond, round_at: &[FlowAt]) -> bool {
        until.all.iter().all(|t| test_holds(t, ok_output(self.execs, &t.reference.step, round_at, &t.reference.field)))
    }

    /// 本轮成功的执行中最后一个带提交的，没有时由调用方沿用上一轮的提交。
    fn end_commit(&self, round_at: &[FlowAt]) -> Option<&'a str> {
        self.execs
            .iter()
            .filter(|e| {
                e.status == FlowExecStatus::Ok
                    && e.lane == self.lane
                    && e.at.starts_with(round_at)
                    && e.output_sha.is_some()
            })
            .max_by_key(|e| e.seq)
            .and_then(|e| e.output_sha.as_deref())
    }

    fn same_outputs(&self, until: &FlowCond, prev: &[FlowAt], cur: &[FlowAt]) -> bool {
        until.all.iter().all(|t| {
            let f = |at: &[FlowAt]| ok_output(self.execs, &t.reference.step, at, &t.reference.field);
            f(prev) == f(cur)
        })
    }

    fn loop_(
        &self,
        id: &'a str,
        max: u32,
        until: &FlowCond,
        body: &'a [FlowNode],
        at: &[FlowAt],
        depth: usize,
    ) -> Option<Plan> {
        let ov = self.ov.loops.get(&pos_key(id, at)).cloned().unwrap_or_default();
        // 人给的轮次加在封顶之后：它们受派发上限约束；遍历在第一个没做完的轮次停下，所以循环次数仍有界。
        let allowed = max.min(MAX_ROUNDS).saturating_add(ov.extra_rounds);
        let mut prev_commit = None;
        let mut r = 1u32;
        loop {
            let round_at = at_plus(at, id, r);
            if let Some(plan) = self.walk(body, &round_at, depth + 1) {
                return Some(plan);
            }
            if self.until_holds(until, &round_at) || ov.proceed_at_round == Some(r) {
                return None;
            }
            if r >= allowed {
                return Some(Self::pause(FlowPauseReason::LoopMax, Some(id), at, None));
            }
            let commit = self.end_commit(&round_at).or(prev_commit);
            if r >= 2
                && r > ov.progress_ok_through_round
                && commit == prev_commit
                && self.same_outputs(until, &at_plus(at, id, r - 1), &round_at)
            {
                return Some(Self::pause(FlowPauseReason::NoProgress, Some(id), at, None));
            }
            prev_commit = commit;
            r += 1;
        }
    }
}

/// 按定义、已有的执行记录和人给的东西算出下一步（§ 30.7「往下走」）。
///
/// 纯函数：不读库、不取时间、不碰会话和 git；同样的输入总是同样的结果。
/// 假定 `flow` 通过了 [`super::validate::check`]（没有错误）；没通过的输入不会 panic，
/// 遇到不认识的步骤、过深的嵌套时给出 `Pause { reason: Error }`，`loop` 的轮数有硬上限。
/// 每次调用都从头走一遍定义，所以结果只取决于库里的东西，daemon 重启之后接着算得到一样的结果。
pub fn plan(flow: &Flow, execs: &[FlowExec], ov: &Overrides, lanes: &[LaneRow]) -> Vec<Action> {
    let w = Walker { execs, ov, lanes, lane: None, idx: Index::new(&flow.body) };
    let p = w.walk(&flow.body, &[], 0).unwrap_or(Plan::Done);
    match p {
        Plan::Actions(actions) => actions,
        Plan::Busy => vec![],
        plan => vec![Action { lane: None, plan }],
    }
}

/// 找到使调度暂停的循环位置和轮次（§ 30.10）。循环体含有 agent 步骤，所以结束的轮次在执行记录中有对应位置。
pub fn paused_loop(flow: &Flow, execs: &[FlowExec], ov: &Overrides, reason: FlowPauseReason) -> Option<(String, u32)> {
    let node = plan(flow, execs, ov, &[]).into_iter().find_map(|a| match a.plan {
        Plan::Pause { reason: found, node, .. } if found == reason => node,
        _ => None,
    })?;
    paused_loop_in_lanes(
        flow,
        execs,
        ov,
        &FlowPause { reason, node: Some(node), seq: None, resume_at_ms: None, detail: None },
        &[],
    )
}

/// 恢复必须针对实际写下的暂停；别的车道在暂停期间也可能失败。
pub fn paused_loop_in_lanes(
    flow: &Flow,
    execs: &[FlowExec],
    ov: &Overrides,
    pause: &FlowPause,
    lanes: &[LaneRow],
) -> Option<(String, u32)> {
    if !matches!(pause.reason, FlowPauseReason::LoopMax | FlowPauseReason::NoProgress) {
        return None;
    }
    let expected_at = pause.seq.and_then(|seq| execs.iter().find(|e| e.seq == seq)).and_then(|e| {
        let i = e.at.iter().position(|a| Some(a.node.as_str()) == pause.node.as_deref())?;
        Some(e.at[..i].to_vec())
    });
    let (node, at) = plan(flow, execs, ov, lanes).into_iter().find_map(|a| match a.plan {
        Plan::Pause { reason, node: Some(node), at, .. }
            if reason == pause.reason
                && Some(&node) == pause.node.as_ref()
                && expected_at.as_ref().is_none_or(|expected| *expected == at) =>
        {
            Some((node, at))
        }
        _ => None,
    })?;
    let round = execs
        .iter()
        .filter(|e| e.at.starts_with(&at))
        .filter_map(|e| e.at.get(at.len()).filter(|a| a.node == node).map(|a| a.index))
        .max()?;
    Some((pos_key(&node, &at), round))
}

/// 快照里 review gate 引用的列表声明（§ 30.9）。
pub fn gate_output_type<'a>(body: &'a [FlowNode], node: &str) -> Option<&'a FlowOutput> {
    let index = Index::new(body);
    let FlowNode::Gate { of: Some(of), .. } = index.nodes.get(node)?.node else { return None };
    declared_output(&index, of)
}

// ---- 两个小工具 ----

/// § 30.8「限额」：什么时候自动恢复，`None` 表示要人处理。`hits` 是同一次执行里这是第几次遇到（从 1 起，0 按 1 算）。
///
/// - `usage_limit` 带重置时间：不超过 24 小时就在那之后一分钟恢复，更远的不自动恢复。
/// - `rate_limited`、`overloaded`、不带时间的 `usage_limit`：第 1、2、3 次分别等 5、15、60 分钟，第 4 次起不自动恢复。
pub fn limit_resume_at(code: &str, resets_at_ms: Option<u64>, now_ms: u64, hits: u32) -> Option<u64> {
    match (code, resets_at_ms) {
        ("usage_limit", Some(t)) => {
            (t <= now_ms.saturating_add(LIMIT_HORIZON_MS)).then(|| t.max(now_ms).saturating_add(60_000))
        }
        ("usage_limit" | "rate_limited" | "overloaded", _) => {
            let minutes = match hits {
                0 | 1 => 5,
                2 => 15,
                3 => 60,
                _ => return None,
            };
            Some(now_ms.saturating_add(minutes * 60_000))
        }
        _ => None,
    }
}

/// § 30.8 启动第 3 步：一条执行的第一条消息的 `message_id`，由运行 id 和执行的 `seq` 定出来：
/// 重启后重发同一条消息得到同一个 id，会话那边按它去重。SHA-256 的前 16 字节按 UUID 写法（同 `twin_link` 的 `remote_id`）。
pub fn exec_message_id(run_id: &str, seq: u64) -> String {
    derived_message_id(&format!("anycon-flow-exec:{run_id}:{seq}"))
}

/// 摘要前缀不同的几种消息 id 共用的做法：SHA-256 的前 16 字节按 UUID 写法。
fn derived_message_id(seed: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(seed);
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_random_bytes(bytes).into_uuid().hyphenated().to_string()
}

/// § 30.8「取输出」：补要输出那条消息的 `message_id`，同 [`exec_message_id`] 的做法，只是摘要的前缀不同
/// （`anycon-flow-reask:<运行 id>:<seq>`），和第一条消息、续做的消息永远不会撞上。每条执行只补要一次，所以不带次数。
/// 重新发出（daemon 重启、补要的标记写了而消息没送出去）得到同一个 id，会话那边按它去重。
pub fn reask_message_id(run_id: &str, seq: u64) -> String {
    derived_message_id(&format!("anycon-flow-reask:{run_id}:{seq}"))
}

/// [`reask_message_id`] 的第 `generation` 代：agent 不可用之后恢复会清掉「已经补要过」，输出再不合格时要再补要一次，
/// 这一次的消息 id 不能和之前的相同（会话按 id 去重）。第 0 代就是 [`reask_message_id`]；之后的摘要前缀是
/// `anycon-flow-reask-gen:<运行 id>:<seq>:<代>`，和别的几类 id 都不会撞上。
pub fn reask_message_id_gen(run_id: &str, seq: u64, generation: u32) -> String {
    if generation == 0 {
        return reask_message_id(run_id, seq);
    }
    derived_message_id(&format!("anycon-flow-reask-gen:{run_id}:{seq}:{generation}"))
}

/// § 30.8「限额」：同一条执行第 `hit` 次（从 1 起，和 `flow_execs.limit_hits` 写进库之后的值相同）遇到限额、恢复时
/// 发的续做消息的 `message_id`（`anycon-flow-continue:<运行 id>:<seq>:<hit>`）。每次恢复各是一条新消息，所以带次数；
/// 同一次恢复重新发出得到同一个 id。
pub fn continue_message_id(run_id: &str, seq: u64, hit: u32) -> String {
    derived_message_id(&format!("anycon-flow-continue:{run_id}:{seq}:{hit}"))
}

/// § 30.22：放到别的节点上的一次检查的 `check_id`（`anycon-flow-check:<运行 id>:<seq>:<attempt>`）。
/// 同一条执行的重发得到同一个 id，C 按它去重。
pub fn check_id(run_id: &str, seq: u64, attempt: u32) -> String {
    derived_message_id(&format!("anycon-flow-check:{run_id}:{seq}:{attempt}"))
}

/// [`check_id`] 的第 `generation` 代（[`ResumeCloseout::check_gen`]）。第 0 代就是 [`check_id`]；之后的摘要前缀是
/// `anycon-flow-check-gen:<运行 id>:<seq>:<attempt>:<代>`。
pub fn check_id_gen(run_id: &str, seq: u64, attempt: u32, generation: u32) -> String {
    if generation == 0 {
        return check_id(run_id, seq, attempt);
    }
    derived_message_id(&format!("anycon-flow-check-gen:{run_id}:{seq}:{attempt}:{generation}"))
}

/// § 30.16「恢复时发什么」：agent 不可用之后恢复时，往同一个会话里发「任务再发一遍」那条消息的 `message_id`
/// （`anycon-flow-resume:<运行 id>:<seq>:<hit>`）。`hit` 是同一条执行第几次因为 agent 不可用而恢复（和 `flow_execs.limit_hits`
/// 写进库之后的值相同）。摘要前缀和第一条消息、补要、续做的都不同，四类 id 不会撞上；同一次恢复重新发出得到同一个 id，
/// 会话那边按它去重。
pub fn resume_message_id(run_id: &str, seq: u64, hit: u32) -> String {
    derived_message_id(&format!("anycon-flow-resume:{run_id}:{seq}:{hit}"))
}

/// 同一条执行因为 agent 不可用（和限额共用 `limit_hits`）自己恢复的次数上限：到了之后定时和 agent 状态的变化都不再自动恢复，
/// 等人（§ 30.16）。
pub const AUTO_RESUME_MAX_HITS: u32 = 10;

/// § 30.16「自己恢复」：A 拒绝了这一步（`refused`）之后什么时候再试：同一条执行第 1、2、3 次是 5、15、60 分钟之后，
/// 第 4 次起不自动恢复（和限额里 `rate_limited` 的间隔一样）。`hits` 是这次拒绝算进去之后的次数。
pub fn refused_resume_at(now_ms: u64, hits: u32) -> Option<u64> {
    limit_resume_at("rate_limited", None, now_ms, hits)
}

#[cfg(test)]
mod tests {
    use super::super::builtin;
    use super::*;
    use serde_json::json;

    fn plan(flow: &Flow, execs: &[FlowExec], ov: &Overrides) -> Plan {
        super::plan(flow, execs, ov, &[]).into_iter().next().map(|a| a.plan).unwrap_or(Plan::Busy)
    }

    fn at(p: &[(&str, u32)]) -> Vec<FlowAt> {
        p.iter().map(|(n, i)| FlowAt { node: n.to_string(), index: *i }).collect()
    }

    fn exec(seq: u64, node: &str, p: &[(&str, u32)], status: FlowExecStatus) -> FlowExec {
        FlowExec {
            lane: None,
            merge: None,
            remote_node: None,
            branch: None,
            seq,
            node: node.into(),
            at: at(p),
            attempt: 1,
            status,
            session_id: None,
            input_sha: None,
            output_sha: None,
            outputs: BTreeMap::new(),
            draft: None,
            report: None,
            error: None,
            decided_by: None,
            started_ms: 0,
            finished_ms: None,
        }
    }

    fn ok(seq: u64, node: &str, p: &[(&str, u32)], outputs: &[(&str, Value)]) -> FlowExec {
        let mut e = exec(seq, node, p, FlowExecStatus::Ok);
        e.outputs = outputs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        e
    }

    fn failed(seq: u64, node: &str, p: &[(&str, u32)], code: &str) -> FlowExec {
        let mut e = exec(seq, node, p, FlowExecStatus::Failed);
        e.error = Some(FlowExecError { code: code.into() });
        e
    }

    fn shas(mut e: FlowExec, input: &str, output: &str) -> FlowExec {
        e.input_sha = Some(input.into());
        e.output_sha = Some(output.into());
        e
    }

    fn start(node: &str, p: &[(&str, u32)]) -> Plan {
        Plan::Start { node: node.into(), at: at(p), attempt: 1, retry_of: None }
    }

    fn pause(reason: FlowPauseReason, node: &str, p: &[(&str, u32)], detail: Option<&str>) -> Plan {
        Plan::Pause { reason, node: Some(node.into()), at: at(p), detail: detail.map(str::to_string) }
    }

    fn steps() -> Value {
        json!([
            {"title": "one", "what": "do one", "done_when": "1"},
            {"title": "two", "what": "do two", "done_when": "2"},
        ])
    }

    fn verdict(v: &str) -> [(&'static str, Value); 2] {
        [("verdict", json!(v)), ("notes", json!(format!("notes {v}")))]
    }

    /// 计划做完并放行了两项之后的历史（seq 1、2）。
    fn approved() -> Vec<FlowExec> {
        vec![ok(1, "plan", &[], &[("steps", steps())]), ok(2, "approve", &[], &[("approved", steps())])]
    }

    /// 在 item 条目的第 round 轮追加 build 和 review。
    fn round(h: &mut Vec<FlowExec>, item: u32, round: u32, verdict_v: &str, sha: &str) {
        let p = [("each", item), ("work", round)];
        let seq = h.len() as u64 + 1;
        h.push(shas(ok(seq, "build", &p, &[]), "in", sha));
        h.push(shas(ok(seq + 1, "review", &p, &verdict(verdict_v)), sha, sha));
    }

    fn run(h: &[FlowExec]) -> Plan {
        plan(&builtin::plan_build_review(), h, &Overrides::default())
    }

    #[test]
    fn template_end_to_end() {
        let flow = builtin::plan_build_review();
        assert_eq!(run(&[]), start("plan", &[]));
        let mut h = vec![ok(1, "plan", &[], &[("steps", steps())])];
        assert_eq!(
            run(&h),
            Plan::Gate {
                node: "approve".into(),
                at: vec![],
                form: FlowGateForm::Review,
                draft: Some(steps().as_array().unwrap().clone())
            }
        );
        h.push(ok(2, "approve", &[], &[("approved", steps())]));
        assert_eq!(run(&h), start("build", &[("each", 1), ("work", 1)]));
        let p1 = [("each", 1), ("work", 1)];
        h.push(ok(3, "build", &p1, &[]));
        assert_eq!(run(&h), start("review", &p1));
        h.push(ok(4, "review", &p1, &verdict("changes")));
        let p2 = [("each", 1), ("work", 2)];
        assert_eq!(run(&h), start("build", &p2));
        // 第 2 轮的 build 取得到第 1 轮 review 的 notes，第 1 轮取不到。
        let got = inputs_for(&flow, &h, "build", &at(&p2));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].label, "Review notes from the previous round");
        assert_eq!(got[0].value, &json!("notes changes"));
        assert!(matches!(got[0].output, FlowOutput::Text { .. }));
        assert!(inputs_for(&flow, &h, "build", &at(&p1)).is_empty());
        h.push(ok(5, "build", &p2, &[]));
        h.push(ok(6, "review", &p2, &verdict("pass")));
        assert_eq!(run(&h), start("build", &[("each", 2), ("work", 1)]));
        h.push(ok(7, "build", &[("each", 2), ("work", 1)], &[]));
        h.push(ok(8, "review", &[("each", 2), ("work", 1)], &verdict("pass")));
        assert_eq!(run(&h), start("wrap", &[]));
        h.push(ok(9, "wrap", &[], &verdict("achieved")));
        assert_eq!(run(&h), Plan::Done);
    }

    #[test]
    fn empty_approved_skips_map() {
        let h = vec![ok(1, "plan", &[], &[("steps", steps())]), ok(2, "approve", &[], &[("approved", json!([]))])];
        assert_eq!(run(&h), start("wrap", &[]));
        // approved 不是数组或取不到：同样当作空。
        let h = vec![ok(1, "plan", &[], &[("steps", steps())]), ok(2, "approve", &[], &[("approved", json!("x"))])];
        assert_eq!(run(&h), start("wrap", &[]));
        let h = vec![ok(1, "plan", &[], &[]), ok(2, "approve", &[], &[])];
        assert_eq!(run(&h), start("wrap", &[]));
    }

    #[test]
    fn map_is_capped_by_max() {
        let many: Vec<Value> = (0..20).map(|i| json!({"title": i})).collect();
        let mut h = vec![ok(1, "plan", &[], &[]), ok(2, "approve", &[], &[("approved", Value::Array(many))])];
        for item in 1..=12u32 {
            let p = [("each", item), ("work", 1)];
            assert_eq!(run(&h), start("build", &p));
            let n = h.len() as u64;
            h.push(ok(n + 1, "build", &p, &[]));
            h.push(ok(n + 2, "review", &p, &verdict("pass")));
        }
        assert_eq!(run(&h), start("wrap", &[]));
    }

    fn three_rounds() -> Vec<FlowExec> {
        let mut h = approved();
        for r in 1..=3 {
            round(&mut h, 1, r, "changes", &format!("c{r}"));
        }
        h
    }

    #[test]
    fn loop_max_and_overrides() {
        let flow = builtin::plan_build_review();
        let h = three_rounds();
        assert_eq!(run(&h), pause(FlowPauseReason::LoopMax, "work", &[("each", 1)], None));
        let key = pos_key("work", &at(&[("each", 1)]));
        assert_eq!(key, "each#1/work");

        let mut ov = Overrides::default();
        ov.loops.insert(key.clone(), LoopOverride { extra_rounds: 1, ..Default::default() });
        assert_eq!(plan(&flow, &h, &ov), start("build", &[("each", 1), ("work", 4)]));

        let mut ov = Overrides::default();
        ov.loops.insert(key.clone(), LoopOverride { proceed_at_round: Some(3), ..Default::default() });
        assert_eq!(plan(&flow, &h, &ov), start("build", &[("each", 2), ("work", 1)]));

        // proceed 只对第 3 轮生效：停在第 2 轮时第 1、2 轮不会因它离开。
        let mut h2 = approved();
        for r in 1..=2 {
            round(&mut h2, 1, r, "changes", &format!("c{r}"));
        }
        assert_eq!(plan(&flow, &h2, &ov), start("build", &[("each", 1), ("work", 3)]));
        // 另一条的 loop 不受影响。
        let mut other = Overrides::default();
        other
            .loops
            .insert(pos_key("work", &at(&[("each", 2)])), LoopOverride { extra_rounds: 5, ..Default::default() });
        assert_eq!(plan(&flow, &h, &other), pause(FlowPauseReason::LoopMax, "work", &[("each", 1)], None));
    }

    #[test]
    fn no_progress_detection() {
        let flow = builtin::plan_build_review();
        // 两轮同一个提交、同样的 verdict。
        let mut h = approved();
        round(&mut h, 1, 1, "changes", "same");
        round(&mut h, 1, 2, "changes", "same");
        assert_eq!(run(&h), pause(FlowPauseReason::NoProgress, "work", &[("each", 1)], None));
        // 人选了 again：到第 2 轮不再查。
        let mut ov = Overrides::default();
        ov.loops.insert("each#1/work".into(), LoopOverride { progress_ok_through_round: 2, ..Default::default() });
        assert_eq!(plan(&flow, &h, &ov), start("build", &[("each", 1), ("work", 3)]));
        // 提交不同。
        let mut h = approved();
        round(&mut h, 1, 1, "changes", "a");
        round(&mut h, 1, 2, "changes", "b");
        assert_eq!(run(&h), start("build", &[("each", 1), ("work", 3)]));
        // 提交相同但 verdict 的值不同（第 1 轮没有取到）。
        let mut h = approved();
        round(&mut h, 1, 1, "changes", "same");
        h[3].outputs.remove("verdict");
        round(&mut h, 1, 2, "changes", "same");
        assert_eq!(run(&h), start("build", &[("each", 1), ("work", 3)]));
        // 第二轮没有结束提交，沿用第一轮的。
        let mut h = approved();
        round(&mut h, 1, 1, "changes", "same");
        round(&mut h, 1, 2, "changes", "same");
        h[4].output_sha = None;
        h[5].output_sha = None;
        assert_eq!(run(&h), pause(FlowPauseReason::NoProgress, "work", &[("each", 1)], None));
    }

    #[test]
    fn failures_and_retries() {
        let flow = builtin::plan_build_review();
        let plan_fail = |h: &[FlowExec], ov: &Overrides| plan(&flow, h, ov);
        let none = Overrides::default();
        assert_eq!(
            plan_fail(&[failed(1, "plan", &[], "boom")], &none),
            pause(FlowPauseReason::Error, "plan", &[], Some("boom"))
        );
        assert_eq!(
            plan_fail(&[failed(1, "plan", &[], "bad_output")], &none),
            pause(FlowPauseReason::BadOutput, "plan", &[], Some("bad_output"))
        );
        let mut f = failed(1, "plan", &[], "x");
        f.error = None;
        assert_eq!(plan_fail(&[f], &none), pause(FlowPauseReason::Error, "plan", &[], Some("unknown")));

        let mut ov = Overrides::default();
        ov.extra_attempts.insert("plan".into(), 1);
        assert_eq!(
            plan_fail(&[failed(1, "plan", &[], "boom")], &ov),
            Plan::Start { node: "plan".into(), at: vec![], attempt: 2, retry_of: Some(1) }
        );
        // 再失败一次：次数又用完。
        assert_eq!(
            plan_fail(&[failed(1, "plan", &[], "boom"), failed(2, "plan", &[], "boom")], &ov),
            pause(FlowPauseReason::Error, "plan", &[], Some("boom"))
        );
        // 接手的不算。
        assert_eq!(
            plan_fail(&[failed(1, "plan", &[], "taken_over")], &none),
            Plan::Start { node: "plan".into(), at: vec![], attempt: 2, retry_of: Some(1) }
        );
        // 第一次 interrupted 不算，第二次算。
        assert_eq!(
            plan_fail(&[failed(1, "plan", &[], "interrupted")], &none),
            Plan::Start { node: "plan".into(), at: vec![], attempt: 2, retry_of: Some(1) }
        );
        assert_eq!(
            plan_fail(&[failed(1, "plan", &[], "interrupted"), failed(2, "plan", &[], "interrupted")], &none),
            pause(FlowPauseReason::Error, "plan", &[], Some("interrupted"))
        );
        // 失败之后成功了：往下走。
        assert_eq!(
            plan_fail(&[failed(1, "plan", &[], "boom"), ok(2, "plan", &[], &[("steps", steps())])], &none),
            Plan::Gate {
                node: "approve".into(),
                at: vec![],
                form: FlowGateForm::Review,
                draft: Some(steps().as_array().unwrap().clone())
            }
        );
    }

    #[test]
    fn retries_in_definition_count() {
        let mut flow = builtin::plan_build_review();
        if let FlowNode::Agent { retries, .. } = &mut flow.body[0] {
            *retries = 2;
        }
        let none = Overrides::default();
        let h = vec![failed(1, "plan", &[], "e"), failed(2, "plan", &[], "e")];
        assert_eq!(
            plan(&flow, &h, &none),
            Plan::Start { node: "plan".into(), at: vec![], attempt: 3, retry_of: Some(2) }
        );
        let mut h = h;
        h.push(failed(3, "plan", &[], "e"));
        assert_eq!(plan(&flow, &h, &none), pause(FlowPauseReason::Error, "plan", &[], Some("e")));
    }

    #[test]
    fn missing_worktree_failures_do_not_use_attempts() {
        let mut flow = builtin::plan_build_review();
        if let FlowNode::Agent { retries, .. } = &mut flow.body[0] {
            *retries = 1;
        }
        let none = Overrides::default();
        for code in ["worktree_missing", "worktree_failed"] {
            let h = vec![failed(1, "plan", &[], code), failed(2, "plan", &[], code), failed(3, "plan", &[], "boom")];
            assert_eq!(
                plan(&flow, &h, &none),
                Plan::Start { node: "plan".into(), at: vec![], attempt: 4, retry_of: Some(3) },
                "{code}"
            );
            let mut h = h;
            h.push(failed(4, "plan", &[], "boom"));
            assert_eq!(plan(&flow, &h, &none), pause(FlowPauseReason::Error, "plan", &[], Some("boom")), "{code}");
        }
    }

    /// 这些 id 写进库、按它去重：算法变了，已有的运行重启后就对不上自己的消息。
    #[test]
    fn message_ids_are_pinned() {
        assert_eq!(exec_message_id("run-1", 3), "8d3ec595-4475-4d31-9a7e-f6e54509b539");
        assert_eq!(reask_message_id("run-1", 3), "48c393e3-4f51-462d-a7b0-95a1e0c0d54c");
        assert_eq!(continue_message_id("run-1", 3, 2), "d71792b6-a184-4714-b889-9f6a50abfe00");
        assert_eq!(resume_message_id("run-1", 3, 2), "f78d6cc3-5eda-44b2-a9aa-fd1ce5c9f14e");
        assert_eq!(reask_message_id_gen("run-1", 3, 0), reask_message_id("run-1", 3), "generation 0 keeps the old id");
        assert_eq!(check_id("run-1", 3, 2), "308767ac-d36c-4b00-af37-b9c8c585d923");
        assert_eq!(check_id_gen("run-1", 3, 2, 0), check_id("run-1", 3, 2), "generation 0 keeps the spec's id");
        assert_eq!(check_id_gen("run-1", 3, 2, 1), "5be6b795-98b2-4e93-b13e-4644a08bb4f1");
    }

    #[test]
    fn the_message_id_families_never_collide() {
        let mut ids = Vec::new();
        for run in ["run-1", "run-2"] {
            for seq in 1..=4u64 {
                ids.push(exec_message_id(run, seq));
                ids.push(reask_message_id(run, seq));
                for generation in 0..=4u32 {
                    // 第 0 代就是 `reask_message_id` 自己，不重复收
                    if generation > 0 {
                        ids.push(reask_message_id_gen(run, seq, generation));
                    }
                }
                for hit in 0..=4u32 {
                    ids.push(continue_message_id(run, seq, hit));
                    ids.push(resume_message_id(run, seq, hit));
                }
                for attempt in 1..=3u32 {
                    ids.push(check_id(run, seq, attempt));
                    for generation in 1..=3u32 {
                        ids.push(check_id_gen(run, seq, attempt, generation));
                    }
                }
            }
        }
        let total = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), total, "every family, run, seq and hit gets its own id");
    }

    #[test]
    fn a_refused_step_is_retried_on_the_limit_ladder() {
        let now = 1_000_000;
        let min = 60_000;
        for (hits, want) in [(0, Some(5)), (1, Some(5)), (2, Some(15)), (3, Some(60)), (4, None), (10, None)] {
            assert_eq!(refused_resume_at(now, hits), want.map(|m| now + m * min), "hit {hits}");
        }
        assert_eq!(AUTO_RESUME_MAX_HITS, 10);
    }

    #[test]
    fn derived_message_ids_are_distinct_uuids() {
        let ids = [
            exec_message_id("run-1", 3),
            reask_message_id("run-1", 3),
            continue_message_id("run-1", 3, 1),
            continue_message_id("run-1", 3, 2),
            reask_message_id("run-1", 4),
            continue_message_id("run-1", 4, 1),
            continue_message_id("run-2", 3, 1),
        ];
        for (i, a) in ids.iter().enumerate() {
            assert!(uuid::Uuid::parse_str(a).is_ok(), "{a}");
            assert_eq!(a.len(), 36);
            for b in &ids[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_eq!(reask_message_id("run-1", 3), ids[1]);
        assert_eq!(continue_message_id("run-1", 3, 2), ids[3]);
    }

    #[test]
    fn gate_stop_and_busy() {
        let mut h = vec![ok(1, "plan", &[], &[("steps", steps())]), failed(2, "approve", &[], "stopped")];
        assert_eq!(run(&h), Plan::Cancel);
        for status in [FlowExecStatus::Running, FlowExecStatus::Waiting, FlowExecStatus::Unknown] {
            let hh = vec![exec(1, "plan", &[], status)];
            assert_eq!(run(&hh), Plan::Busy);
        }
        h[1] = exec(2, "approve", &[], FlowExecStatus::Waiting);
        assert_eq!(run(&h), Plan::Busy);
    }

    #[test]
    fn confirm_gate_has_no_draft() {
        let mut flow = builtin::plan_build_review();
        flow.body[1] = FlowNode::Gate {
            id: "approve".into(),
            title: None,
            form: FlowGateForm::Confirm,
            of: None,
            options: vec![],
            note: None,
        };
        let h = vec![ok(1, "plan", &[], &[])];
        assert_eq!(
            plan(&flow, &h, &Overrides::default()),
            Plan::Gate { node: "approve".into(), at: vec![], form: FlowGateForm::Confirm, draft: None }
        );
    }

    fn with_body(body: Vec<FlowNode>) -> Flow {
        Flow { body, ..builtin::plan_build_review() }
    }

    fn never() -> FlowCond {
        FlowCond {
            all: vec![FlowTest { reference: r("a", "v"), op: FlowOp::Eq, value: FlowValue::Text("never".into()) }],
        }
    }

    fn lp(id: &str, max: u32, body: Vec<FlowNode>) -> FlowNode {
        FlowNode::Loop { id: id.into(), title: None, max, until: never(), body }
    }

    fn mp(id: &str, over: FlowRef, body: Vec<FlowNode>) -> FlowNode {
        FlowNode::Map { parallel: 1, resolve: None, id: id.into(), title: None, over, max: 5, body }
    }

    fn list_out(fields: &[&str]) -> FlowOutput {
        FlowOutput::List { max_items: 5, fields: fields.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn invalid_input_does_not_panic() {
        let none = Overrides::default();
        let flow = with_body(vec![FlowNode::Unknown]);
        assert_eq!(
            plan(&flow, &[], &none),
            Plan::Pause { reason: FlowPauseReason::Error, node: None, at: vec![], detail: Some("unsupported".into()) }
        );
        let flow = with_body(vec![FlowNode::Parallel {
            id: "p".into(),
            title: None,
            branches: vec![FlowLaneBody { title: None, body: vec![agent_node("a", vec![])] }],
            resolve: None,
        }]);
        assert_eq!(
            plan(&flow, &[], &none),
            Plan::Pause {
                reason: FlowPauseReason::Error,
                node: Some("p".into()),
                at: vec![],
                detail: Some("unsupported".into())
            }
        );
        let flow = with_body(vec![]);
        assert_eq!(plan(&flow, &[], &none), Plan::Done);
    }

    #[test]
    fn parallel_index_preserves_branch_order_and_shared_positions() {
        let flow = with_body(
            serde_json::from_value(json!([
                {"kind":"parallel","id":"p","branches":[
                    {"body":[{"kind":"agent","id":"left","title":"Left","role":"r","prompt":"go",
                        "outputs":{"value":{"type":"text"}}}]},
                    {"body":[{"kind":"agent","id":"right","role":"r","prompt":"go",
                        "inputs":[{"ref":{"step":"left","field":"value"}}]}]}
                ]},
                {"kind":"agent","id":"after","role":"r","prompt":"go",
                    "inputs":[{"ref":{"step":"left","field":"value"}}]}
            ]))
            .unwrap(),
        );
        let mut record = ok(1, "left", &[], &[("value", json!("branch output"))]);
        record.lane = Some(1);
        let history = [record];
        assert_eq!(find_node(&flow.body, "left").unwrap().id(), Some("left"));
        assert_eq!(resolve(&flow, &history, &r("left", "value"), "after", &[]), Some(&json!("branch output")));
        let inputs = inputs_for(&flow, &history, "after", &[]);
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].label, "Left");
        assert_eq!(inputs[0].value, "branch output");
        // 同一轮跨分支仍然不可见，到了同一个 loop 的下一轮才可以。
        assert!(resolve(&flow, &history, &r("left", "value"), "right", &[]).is_none());
        let flow = with_body(vec![lp("l", 2, flow.body)]);
        let history = [ok(1, "left", &[("l", 1)], &[("value", json!("previous"))])];
        assert!(inputs_for(&flow, &history, "right", &at(&[("l", 1)])).is_empty());
        let inputs = inputs_for(&flow, &history, "right", &at(&[("l", 2)]));
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].value, "previous");
        let inputs = inputs_for(&flow, &history, "after", &at(&[("l", 1)]));
        assert_eq!(inputs[0].value, "previous");
    }

    #[test]
    fn parallel_index_collects_checks_in_nested_branches() {
        let nodes: Vec<FlowNode> = serde_json::from_value(json!([
            {"kind":"parallel","id":"p","branches":[
                {"body":[{"kind":"check","id":"a","name":"alpha"}]},
                {"body":[{"kind":"choice","id":"c","branches":[{"when":{"all":[]},"body":[
                    {"kind":"map","id":"m","max":1,"parallel":2,"over":{"step":"x","field":"items"},
                     "body":[{"kind":"check","id":"z","name":"zed"}]}
                ]}]}]}
            ]}
        ]))
        .unwrap();
        assert_eq!(check_steps(&nodes), [("a", "alpha"), ("z", "zed")].into());
        assert_eq!(find_node(&nodes, "z").unwrap().id(), Some("z"));
    }

    #[test]
    fn serial_map_keeps_serial_execution() {
        let flow = with_body(
            serde_json::from_value(json!([
                {"kind":"agent","id":"items","role":"r","prompt":"plan"},
                {"kind":"map","id":"m","max":2,"parallel":1,"over":{"step":"items","field":"items"},
                 "body":[{"kind":"agent","id":"work","role":"r","prompt":"go"}]}
            ]))
            .unwrap(),
        );
        let mut history = vec![ok(1, "items", &[], &[("items", json!([{"name":"one"},{"name":"two"}]))])];
        let overrides = Overrides::default();
        assert_eq!(plan(&flow, &history, &overrides), start("work", &[("m", 1)]));
        history.push(exec(2, "work", &[("m", 1)], FlowExecStatus::Running));
        assert_eq!(plan(&flow, &history, &overrides), Plan::Busy);
        history[1].status = FlowExecStatus::Ok;
        assert_eq!(plan(&flow, &history, &overrides), start("work", &[("m", 2)]));
        history.push(ok(3, "work", &[("m", 2)], &[]));
        assert_eq!(plan(&flow, &history, &overrides), Plan::Done);
    }

    fn parallel_flow(body: Value) -> Flow {
        with_body(serde_json::from_value(body).unwrap())
    }

    fn lane(no: u32, node: &str, index: u32, pos: &[(&str, u32)], parent: Option<u32>) -> LaneRow {
        LaneRow {
            finished: false,
            worktree_id: None,
            lane: FlowLane {
                no,
                node: node.into(),
                index,
                at: at(pos),
                parent,
                status: FlowLaneStatus::Running,
                fork_sha: "fork".into(),
                worktree: None,
                hold: None,
            },
        }
    }

    fn in_lane(mut e: FlowExec, no: u32) -> FlowExec {
        e.lane = Some(no);
        e
    }

    fn two_branches() -> Flow {
        parallel_flow(json!([
            {"kind":"parallel","id":"p","branches":[
                {"body":[{"kind":"agent","id":"a","role":"r","prompt":"a"}]},
                {"body":[{"kind":"agent","id":"b","role":"r","prompt":"b"}]}
            ]},
            {"kind":"agent","id":"after","role":"r","prompt":"after"}
        ]))
    }

    #[test]
    fn parallel_branches_run_independently_and_merge_in_order() {
        let flow = two_branches();
        let ov = Overrides::default();
        assert!(matches!(&super::plan(&flow, &[], &ov, &[])[0].plan, Plan::Fork {indices, ..} if indices == &[1,2]));
        let mut lanes = vec![lane(1, "p", 1, &[], None), lane(2, "p", 2, &[], None)];
        let planned = super::plan(&flow, &[], &ov, &lanes);
        assert_eq!(
            planned,
            vec![Action { lane: Some(1), plan: start("a", &[]) }, Action { lane: Some(2), plan: start("b", &[]) }]
        );
        let running = in_lane(exec(1, "a", &[], FlowExecStatus::Running), 1);
        assert_eq!(super::plan(&flow, std::slice::from_ref(&running), &ov, &lanes), vec![planned[1].clone()]);
        lanes[1].lane.status = FlowLaneStatus::Done;
        assert!(super::plan(&flow, &[running], &ov, &lanes).is_empty(), "later branch waits for first");
        lanes[0].lane.status = FlowLaneStatus::Done;
        assert_eq!(super::plan(&flow, &[], &ov, &lanes), vec![Action { lane: Some(1), plan: Plan::Merge { no: 1 } }]);
        lanes[0].finished = true;
        assert_eq!(super::plan(&flow, &[], &ov, &lanes), vec![Action { lane: Some(2), plan: Plan::Merge { no: 2 } }]);
        lanes[1].finished = true;
        assert_eq!(super::plan(&flow, &[], &ov, &lanes), vec![Action { lane: None, plan: start("after", &[]) }]);
        let history = [in_lane(ok(1, "a", &[], &[("value", json!("branch"))]), 1)];
        assert_eq!(
            resolve(&flow, &history, &FlowRef { step: "a".into(), field: "value".into() }, "after", &[]),
            Some(&json!("branch"))
        );
    }

    #[test]
    fn merge_failure_seen_after_another_pause_is_reported_before_retrying() {
        let flow = two_branches();
        let mut lanes = vec![lane(1, "p", 1, &[], None), lane(2, "p", 2, &[], None)];
        lanes[0].finished = true;
        lanes[1].lane.status = FlowLaneStatus::Conflict;
        assert!(matches!(
            &super::plan(&flow, &[], &Overrides::default(), &lanes)[0].plan,
            Plan::Pause { reason: FlowPauseReason::MergeConflict, .. }
        ));
        lanes[1].lane.status = FlowLaneStatus::Done;
        let mut e = failed(4, "p", &[], "git_state");
        e.merge = Some(FlowMerge { index: 2, lane: 2, conflicts: vec![], how: None });
        let mut ov = Overrides::default();
        assert!(matches!(
            &super::plan(&flow, std::slice::from_ref(&e), &ov, &lanes)[0].plan,
            Plan::Pause { reason: FlowPauseReason::GitState, .. }
        ));
        ov.extra_attempts.insert(merge_key("p", &[], 2), 1);
        assert!(matches!(&super::plan(&flow, &[e], &ov, &lanes)[0].plan, Plan::Merge { no: 2 }));
        lanes.reverse();
        assert!(matches!(&super::plan(&flow, &[], &ov, &lanes)[0].plan, Plan::Merge { no: 2 }));
    }

    #[test]
    fn interrupted_merges_retry_as_merging_and_exhaustion_requires_an_error_resume() {
        let flow = two_branches();
        let mut lanes = vec![lane(1, "p", 1, &[], None), lane(2, "p", 2, &[], None)];
        lanes[0].finished = true;
        lanes[1].lane.status = FlowLaneStatus::Merging;
        let mut first = failed(3, "p", &[], "interrupted");
        first.merge = Some(FlowMerge { index: 2, lane: 2, conflicts: vec![], how: None });
        let mut ov = Overrides::default();
        assert_eq!(
            super::plan(&flow, std::slice::from_ref(&first), &ov, &lanes),
            vec![Action { lane: Some(2), plan: Plan::Merge { no: 2 } }]
        );
        let mut second = first.clone();
        second.seq = 4;
        let history = vec![first, second];
        assert!(
            matches!(&super::plan(&flow,&history,&ov,&lanes)[0].plan,Plan::Pause{reason:FlowPauseReason::Error,detail:Some(code),..} if code=="interrupted")
        );
        ov.extra_attempts.insert(merge_key("p", &[], 2), 1);
        assert!(matches!(&super::plan(&flow, &history, &ov, &lanes)[0].plan, Plan::Merge { no: 2 }));
        let mut sessions = history.clone();
        for e in &mut sessions {
            e.session_id = Some(format!("resolve-{}", e.seq));
        }
        assert!(matches!(
            &super::plan(&flow, &sessions, &Overrides::default(), &lanes)[0].plan,
            Plan::Pause { reason: FlowPauseReason::MergeConflict, .. }
        ));
        for code in ["agent_error", "turn_limit", "agent_unavailable", "conflict", "unresolved"] {
            let mut failed = history[1].clone();
            failed.error.as_mut().unwrap().code = code.into();
            let reason = FlowPauseReason::MergeConflict;
            assert!(
                matches!(&super::plan(&flow,&[failed],&Overrides::default(),&lanes)[0].plan,Plan::Pause{reason:got,..} if *got==reason)
            );
        }
    }

    #[test]
    fn parallel_map_limits_unmerged_items_and_starts_next_after_merge() {
        let flow = parallel_flow(json!([
            {"kind":"agent","id":"items","role":"r","prompt":"items"},
            {"kind":"map","id":"m","max":3,"parallel":2,"over":{"step":"items","field":"items"},"body":[{"kind":"agent","id":"work","role":"r","prompt":"work"}]}
        ]));
        let history = vec![ok(1, "items", &[], &[("items", json!([{}, {}, {}]))])];
        let ov = Overrides::default();
        assert!(matches!(&super::plan(&flow,&history,&ov,&[])[0].plan,Plan::Fork {indices,..} if indices == &[1,2]));
        let mut lanes = vec![lane(1, "m", 1, &[("m", 1)], None), lane(2, "m", 2, &[("m", 2)], None)];
        lanes[0].lane.status = FlowLaneStatus::Done;
        let plans = super::plan(&flow, &history, &ov, &lanes);
        assert_eq!(plans.len(), 2);
        assert!(plans.iter().all(|a| !matches!(a.plan, Plan::Fork { .. })));
        lanes[0].finished = true;
        assert!(matches!(&super::plan(&flow,&history,&ov,&lanes)[1].plan,Plan::Fork {indices,..} if indices == &[3]));
    }

    #[test]
    fn nested_parallel_uses_parent_lane_and_keeps_siblings_running() {
        let flow = parallel_flow(json!([{"kind":"parallel","id":"p","branches":[
            {"body":[{"kind":"parallel","id":"q","branches":[
                {"body":[{"kind":"agent","id":"a","role":"r","prompt":"a"}]},
                {"body":[{"kind":"agent","id":"b","role":"r","prompt":"b"}]}
            ]}]},
            {"body":[{"kind":"agent","id":"c","role":"r","prompt":"c"}]}
        ]}]));
        let lanes = vec![
            lane(1, "p", 1, &[], None),
            lane(2, "p", 2, &[], None),
            lane(3, "q", 1, &[], Some(1)),
            lane(4, "q", 2, &[], Some(1)),
        ];
        let actions = super::plan(&flow, &[], &Overrides::default(), &lanes);
        assert_eq!(actions.iter().map(|a| a.lane).collect::<Vec<_>>(), vec![Some(3), Some(4), Some(2)]);
        assert_eq!(
            actions.iter().map(|a| &a.plan).collect::<Vec<_>>(),
            vec![&start("a", &[]), &start("b", &[]), &start("c", &[])]
        );
    }

    #[test]
    fn lane_loop_retries_and_progress_only_use_its_own_commits() {
        let flow = parallel_flow(json!([{"kind":"parallel","id":"p","branches":[
            {"body":[{"kind":"loop","id":"l","max":4,"until":{"all":[{"ref":{"step":"a","field":"value"},"op":"eq","value":"stop"}]},"body":[{"kind":"agent","id":"a","role":"r","prompt":"a","retries":1}]}]},
            {"body":[{"kind":"agent","id":"b","role":"r","prompt":"b"}]}
        ]}]));
        let lanes = vec![lane(1, "p", 1, &[], None), lane(2, "p", 2, &[], None)];
        let ov = Overrides::default();
        let mut history = vec![in_lane(failed(1, "a", &[("l", 1)], "error"), 1)];
        assert!(matches!(
            &super::plan(&flow, &history, &ov, &lanes)[0].plan,
            Plan::Start { attempt: 2, retry_of: Some(1), .. }
        ));
        history.push(in_lane(shas(ok(2, "a", &[("l", 1)], &[("value", json!("again"))]), "same", "same"), 1));
        history.push(in_lane(shas(ok(3, "a", &[("l", 2)], &[("value", json!("again"))]), "same", "same"), 1));
        history.push(in_lane(shas(ok(4, "b", &[], &[]), "other", "changed"), 2));
        assert!(matches!(
            &super::plan(&flow, &history, &ov, &lanes)[0].plan,
            Plan::Pause { reason: FlowPauseReason::NoProgress, .. }
        ));
    }

    #[test]
    fn loop_with_parallel_counts_parent_merge_commit_for_progress() {
        let mut flow = two_branches();
        let parallel = flow.body.remove(0);
        flow.body = vec![lp("l", 4, vec![parallel])];
        let mut lanes = Vec::new();
        let mut history = Vec::new();
        for round in 1..=2 {
            for index in 1..=2 {
                let mut l = lane((round - 1) * 2 + index, "p", index, &[("l", round)], None);
                l.finished = true;
                lanes.push(l);
            }
            let mut e = shas(ok(round as u64, "p", &[("l", round)], &[]), "same", "same");
            e.merge = Some(FlowMerge { index: 2, lane: round * 2, conflicts: vec![], how: Some(FlowMergeHow::Clean) });
            history.push(e);
        }
        assert!(matches!(
            &super::plan(&flow, &history, &Overrides::default(), &lanes)[0].plan,
            Plan::Pause { reason: FlowPauseReason::NoProgress, .. }
        ));
        history[1].output_sha = Some("changed".into());
        assert!(matches!(&super::plan(&flow, &history, &Overrides::default(), &lanes)[0].plan, Plan::Fork { .. }));
    }

    #[test]
    fn paused_loop_selects_the_recorded_node_even_after_another_lane_fails() {
        let flow = parallel_flow(json!([{"kind":"parallel","id":"p","branches":[
            {"body":[{"kind":"agent","id":"a","role":"r","prompt":"a"}]},
            {"body":[{"kind":"loop","id":"lb","max":4,"until":{"all":[{"ref":{"step":"b","field":"value"},"op":"eq","value":"stop"}]},"body":[{"kind":"agent","id":"b","role":"r","prompt":"b"}]}]}
        ]}]));
        let lanes = vec![lane(1, "p", 1, &[], None), lane(2, "p", 2, &[], None)];
        let history = vec![
            in_lane(failed(3, "a", &[], "error"), 1),
            in_lane(ok(1, "b", &[("lb", 1)], &[]), 2),
            in_lane(ok(2, "b", &[("lb", 2)], &[]), 2),
        ];
        let pause = FlowPause {
            reason: FlowPauseReason::NoProgress,
            node: Some("lb".into()),
            seq: Some(2),
            detail: None,
            resume_at_ms: None,
        };
        assert_eq!(
            paused_loop_in_lanes(&flow, &history, &Overrides::default(), &pause, &lanes),
            Some(("lb".into(), 2))
        );
    }

    #[test]
    fn two_loop_max_pauses_resume_only_the_loop_shown_to_the_user() {
        let flow = with_body(vec![FlowNode::Parallel {
            id: "p".into(),
            title: None,
            resolve: None,
            branches: vec![
                FlowLaneBody { title: None, body: vec![lp("la", 1, vec![agent_node("a", vec![])])] },
                FlowLaneBody { title: None, body: vec![lp("lb", 1, vec![agent_node("b", vec![])])] },
            ],
        }]);
        let history = vec![in_lane(ok(1, "a", &[("la", 1)], &[]), 1), in_lane(ok(2, "b", &[("lb", 1)], &[]), 2)];
        let lanes = vec![lane(1, "p", 1, &[], None), lane(2, "p", 2, &[], None)];
        let pause = FlowPause {
            reason: FlowPauseReason::LoopMax,
            node: Some("lb".into()),
            seq: Some(2),
            detail: None,
            resume_at_ms: None,
        };
        assert_eq!(
            paused_loop_in_lanes(&flow, &history, &Overrides::default(), &pause, &lanes),
            Some(("lb".into(), 1))
        );
    }

    #[test]
    fn a_running_merge_does_not_block_unfinished_sibling_lanes() {
        let flow = two_branches();
        let mut lanes = vec![lane(1, "p", 1, &[], None), lane(2, "p", 2, &[], None)];
        lanes[0].lane.status = FlowLaneStatus::Merging;
        let mut merge = exec(2, "p", &[], FlowExecStatus::Running);
        merge.merge = Some(FlowMerge { index: 1, lane: 1, conflicts: vec!["file".into()], how: None });
        merge.session_id = Some("resolve".into());
        assert_eq!(
            super::plan(&flow, &[merge], &Overrides::default(), &lanes),
            vec![Action { lane: Some(2), plan: start("b", &[]) }]
        );
    }

    #[test]
    fn old_closeout_json_migrates_into_the_execution_table() {
        let old = json!({"closeout":{"seq":7,"skip_background_at":2,"reask_gen":3}});
        let decoded: Overrides = serde_json::from_value(old).unwrap();
        assert_eq!(decoded.closeouts[&7].skip_background_at, Some(2));
        assert_eq!(decoded.closeouts[&7].reask_gen, 3);
        let encoded = serde_json::to_value(&decoded).unwrap();
        assert!(encoded.get("closeout").is_none());
        assert_eq!(serde_json::from_value::<Overrides>(encoded).unwrap(), decoded);
    }

    #[test]
    fn nesting_guard() {
        // 40 层 loop，每层的体是下一层，最里层是一个 agent 步骤；until 都不成立。
        let mut node = agent_node("a", vec![]);
        for i in (0..40).rev() {
            node = lp(&format!("l{i}"), 2, vec![node]);
        }
        let flow = with_body(vec![node]);
        let got = plan(&flow, &[], &Overrides::default());
        let l: Vec<(String, u32)> = (0..=32).map(|i| (format!("l{i}"), 1)).collect();
        let want_at: Vec<FlowAt> = l.iter().map(|(n, i)| FlowAt { node: n.clone(), index: *i }).collect();
        assert_eq!(
            got,
            Plan::Pause { reason: FlowPauseReason::Error, node: None, at: want_at, detail: Some("nesting".into()) }
        );
    }

    #[test]
    fn round_cap_bounds_definition_max_but_not_human_rounds() {
        let flow = with_body(vec![lp("l", u32::MAX, vec![agent_node("a", vec![])])]);
        let cap = MAX_ROUNDS;
        let execs: Vec<FlowExec> = (1..=cap)
            .map(|k| shas(ok(u64::from(k), "a", &[("l", k)], &[]), &format!("i{k}"), &format!("o{k}")))
            .collect();
        let none = Overrides::default();
        assert_eq!(
            plan(&flow, &execs, &none),
            Plan::Pause { reason: FlowPauseReason::LoopMax, node: Some("l".into()), at: vec![], detail: None }
        );
        // 人给的轮次不受封顶限制。
        let mut ov = Overrides::default();
        ov.loops.insert("l".into(), LoopOverride { extra_rounds: 1, ..Default::default() });
        assert_eq!(plan(&flow, &execs, &ov), start("a", &[("l", cap + 1)]));
    }

    #[test]
    fn again_after_loop_max_also_skips_progress_check() {
        let flow = builtin::plan_build_review();
        // 第 1、2 轮结束在同一个提交上：第 2 轮没有进展。
        let mut h2 = approved();
        round(&mut h2, 1, 1, "changes", "c1");
        round(&mut h2, 1, 2, "changes", "c1");
        assert_eq!(
            plan(&flow, &h2, &Overrides::default()),
            pause(FlowPauseReason::NoProgress, "work", &[("each", 1)], None)
        );
        let mut ov = Overrides::default();
        let key = "each#1/work".to_string();
        ov.loops.insert(key.clone(), LoopOverride { progress_ok_through_round: 2, ..Default::default() });
        assert_eq!(plan(&flow, &h2, &ov), start("build", &[("each", 1), ("work", 3)]));
        // 第 3 轮同样没有进展，但这时 r = max：先是 loop_max。
        let mut h3 = h2.clone();
        round(&mut h3, 1, 3, "changes", "c1");
        assert_eq!(plan(&flow, &h3, &ov), pause(FlowPauseReason::LoopMax, "work", &[("each", 1)], None));
        assert_eq!(paused_loop(&flow, &h3, &ov, FlowPauseReason::LoopMax), Some((key.clone(), 3)));
        assert_eq!(paused_loop(&flow, &h2, &Overrides::default(), FlowPauseReason::NoProgress), Some((key.clone(), 2)));
        assert_eq!(paused_loop(&flow, &h3, &ov, FlowPauseReason::NoProgress), None);
        // 只加轮次、不记下这一轮选过 again：第 3 轮没有进展，马上又停在 no_progress，第 4 轮开不起来。
        // 恢复的代码要两样都写，这一条把它钉住。
        let only_rounds = LoopOverride { extra_rounds: 1, progress_ok_through_round: 2, ..Default::default() };
        let mut ov_only = Overrides::default();
        ov_only.loops.insert(key.clone(), only_rounds);
        assert_eq!(plan(&flow, &h3, &ov_only), pause(FlowPauseReason::NoProgress, "work", &[("each", 1)], None));
        ov.loops.insert(key, LoopOverride { extra_rounds: 1, progress_ok_through_round: 3, ..Default::default() });
        assert_eq!(plan(&flow, &h3, &ov), start("build", &[("each", 1), ("work", 4)]));
    }

    #[test]
    fn gate_inside_loop_needs_one_exec_per_round() {
        let gate = FlowNode::Gate {
            id: "g".into(),
            title: None,
            form: FlowGateForm::Confirm,
            of: None,
            options: vec![],
            note: None,
        };
        let flow = with_body(vec![lp("l", 3, vec![gate])]);
        let none = Overrides::default();
        let want =
            |round| Plan::Gate { node: "g".into(), at: at(&[("l", round)]), form: FlowGateForm::Confirm, draft: None };
        assert_eq!(plan(&flow, &[], &none), want(1));
        let h = vec![ok(1, "g", &[("l", 1)], &[])];
        assert_eq!(plan(&flow, &h, &none), want(2));
        let h = vec![ok(1, "g", &[("l", 1)], &[]), failed(2, "g", &[("l", 2)], "stopped")];
        assert_eq!(plan(&flow, &h, &none), Plan::Cancel);
    }

    #[test]
    fn map_inside_loop_resolves_per_round() {
        let flow = with_body(vec![lp(
            "l",
            3,
            vec![
                agent_node("src", vec![("items", list_out(&["t"]))]),
                mp("m", r("src", "items"), vec![agent_node("w", vec![])]),
            ],
        )]);
        let none = Overrides::default();
        let mut h = vec![
            ok(1, "src", &[("l", 1)], &[("items", json!([{"t": "a"}]))]),
            ok(2, "w", &[("l", 1), ("m", 1)], &[]),
            ok(3, "src", &[("l", 2)], &[("items", json!([{"t": "a"}, {"t": "b"}]))]),
        ];
        assert_eq!(plan(&flow, &h, &none), start("w", &[("l", 2), ("m", 1)]));
        h.push(ok(4, "w", &[("l", 2), ("m", 1)], &[]));
        assert_eq!(plan(&flow, &h, &none), start("w", &[("l", 2), ("m", 2)]));
        h.push(shas(ok(5, "w", &[("l", 2), ("m", 2)], &[]), "before", "after"));
        assert_eq!(plan(&flow, &h, &none), start("src", &[("l", 3)]));
        let item = current_item(&flow, &h, &at(&[("l", 2), ("m", 2)])).unwrap();
        assert_eq!((item.index, item.count, item.value), (2, 2, &json!({"t": "b"})));
    }

    #[test]
    fn loop_inside_map_overrides_are_per_item() {
        let flow = with_body(vec![
            agent_node("lead", vec![("items", list_out(&["t"]))]),
            mp("m", r("lead", "items"), vec![lp("l", 2, vec![agent_node("a", vec![])])]),
        ]);
        let mut h = vec![ok(1, "lead", &[], &[("items", json!([{"t": 1}, {"t": 2}]))])];
        let mut seq = 1;
        for item in 1..=2 {
            for rnd in 1..=2 {
                seq += 1;
                h.push(shas(ok(seq, "a", &[("m", item), ("l", rnd)], &[]), "in", &format!("out{rnd}")));
            }
        }
        let maxed = |item| pause(FlowPauseReason::LoopMax, "l", &[("m", item)], None);
        assert_eq!(plan(&flow, &h[..3], &Overrides::default()), maxed(1));
        let mut ov = Overrides::default();
        ov.loops.insert("m#1/l".into(), LoopOverride { extra_rounds: 1, ..Default::default() });
        assert_eq!(plan(&flow, &h[..3], &ov), start("a", &[("m", 1), ("l", 3)]));
        // 条目 1 的额外轮次不带到条目 2。
        assert_eq!(plan(&flow, &h, &ov), start("a", &[("m", 1), ("l", 3)]));
        let mut h1 = h.clone();
        h1.insert(3, ok(9, "a", &[("m", 1), ("l", 3)], &[]));
        // 条目 1 用完了额外的一轮，仍是条目 1 停下；条目 2 的 loop 没有额外轮次。
        assert_eq!(plan(&flow, &h1, &ov), maxed(1));
        ov.loops
            .insert("m#1/l".into(), LoopOverride { extra_rounds: 1, proceed_at_round: Some(3), ..Default::default() });
        assert_eq!(plan(&flow, &h1, &ov), maxed(2));
        let mut ov = Overrides::default();
        ov.loops.insert("m#1/l".into(), LoopOverride { proceed_at_round: Some(2), ..Default::default() });
        assert_eq!(plan(&flow, &h, &ov), maxed(2));
        assert_eq!(plan(&flow, &h[..3], &ov), start("a", &[("m", 2), ("l", 1)]));
    }

    #[test]
    fn mixed_failures_at_one_position() {
        let none = Overrides::default();
        let flow = builtin::plan_build_review();
        let h = vec![
            failed(1, "plan", &[], "interrupted"),
            failed(2, "plan", &[], "taken_over"),
            failed(3, "plan", &[], "boom"),
        ];
        assert_eq!(plan(&flow, &h, &none), pause(FlowPauseReason::Error, "plan", &[], Some("boom")));
        assert_eq!(
            plan(&flow, &h[..2], &none),
            Plan::Start { node: "plan".into(), at: vec![], attempt: 3, retry_of: Some(2) }
        );
    }

    #[test]
    fn previous_round_reference_from_nested_block_is_none() {
        let flow = with_body(vec![
            agent_node("lead", vec![("items", list_out(&["t"]))]),
            lp(
                "l",
                3,
                vec![
                    mp("m", r("lead", "items"), vec![agent_node("c", vec![])]),
                    agent_node("a", vec![]),
                    agent_node("d", vec![("y", FlowOutput::Number)]),
                ],
            ),
        ]);
        let h = vec![ok(1, "d", &[("l", 1)], &[("y", json!(1))])];
        assert_eq!(resolve(&flow, &h, &r("d", "y"), "c", &at(&[("l", 2), ("m", 1)])), None);
        assert_eq!(resolve(&flow, &h, &r("d", "y"), "c", &at(&[("l", 2)])), None);
        assert_eq!(resolve(&flow, &h, &r("d", "y"), "c", &[]), None);
        // 同一个体里也只有 agent 和 judge 的输入可以引用上一轮，map.over 不可以。
        assert_eq!(resolve(&flow, &h, &r("d", "y"), "m", &at(&[("l", 2)])), None);
        assert_eq!(resolve(&flow, &h, &r("d", "y"), "a", &at(&[("l", 2)])), Some(&json!(1)));
    }

    #[test]
    fn nested_maps_innermost_wins() {
        let flow = with_body(vec![
            agent_node("lead", vec![("items", list_out(&["t"]))]),
            mp(
                "outer",
                r("lead", "items"),
                vec![
                    agent_node("mid", vec![("sub", list_out(&["u", "v"]))]),
                    mp("inner", r("mid", "sub"), vec![agent_node("w", vec![])]),
                ],
            ),
        ]);
        let with_input = |seq, node: &str, p: &[(&str, u32)], sha: &str| {
            let mut e = ok(seq, node, p, &[]);
            e.input_sha = Some(sha.into());
            e
        };
        let mut mid = with_input(4, "mid", &[("outer", 2)], "m");
        mid.outputs.insert("sub".into(), json!([{"u": "x"}, {"u": "y"}, {"u": "z"}]));
        let h = vec![
            ok(1, "lead", &[], &[("items", json!([{"t": 1}, {"t": 2}]))]),
            with_input(5, "w", &[("outer", 2), ("inner", 1)], "w1"),
            with_input(6, "w", &[("outer", 2), ("inner", 1)], "w1b"),
            with_input(7, "w", &[("outer", 2), ("inner", 2)], "w2"),
            mid,
        ];
        let a = at(&[("outer", 2), ("inner", 3)]);
        let item = current_item(&flow, &h, &a).unwrap();
        assert_eq!((item.index, item.count), (3, 3));
        assert_eq!(item.fields, ["u", "v"]);
        assert_eq!(item.value, &json!({"u": "z"}));
        let outer = current_item(&flow, &h, &at(&[("outer", 2)])).unwrap();
        assert_eq!((outer.index, outer.count, outer.fields), (2, 2, &["t".to_string()][..]));
        assert_eq!(item_start_sha(&flow, &h, &at(&[("outer", 2), ("inner", 1)])), Some("w1".into()));
        assert_eq!(item_start_sha(&flow, &h, &at(&[("outer", 2), ("inner", 2)])), Some("w2".into()));
        assert_eq!(item_start_sha(&flow, &h, &at(&[("outer", 2), ("inner", 3)])), None);
        assert_eq!(item_start_sha(&flow, &h, &at(&[("outer", 2)])), Some("m".into()));
    }

    fn agent_node(id: &str, outputs: Vec<(&str, FlowOutput)>) -> FlowNode {
        FlowNode::Agent {
            id: id.into(),
            title: None,
            role: "r".into(),
            prompt: "p".into(),
            inputs: vec![],
            outputs: outputs.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            changes: FlowChanges::Keep,
            retries: 0,
        }
    }

    fn r(step: &str, field: &str) -> FlowRef {
        FlowRef { step: step.into(), field: field.into() }
    }

    /// `lead` 后面是 `m { l { a, b } }`。
    fn nested() -> Flow {
        let mut flow = builtin::plan_build_review();
        flow.body = vec![
            agent_node("lead", vec![("n", FlowOutput::Number)]),
            FlowNode::Map {
                parallel: 1,
                resolve: None,
                id: "m".into(),
                title: None,
                over: r("lead", "items"),
                max: 3,
                body: vec![FlowNode::Loop {
                    id: "l".into(),
                    title: None,
                    max: 3,
                    until: FlowCond { all: vec![] },
                    body: vec![agent_node("a", vec![("x", FlowOutput::Number)]), agent_node("b", vec![])],
                }],
            },
        ];
        flow
    }

    #[test]
    fn resolve_backward_and_previous_round() {
        let flow = nested();
        let execs = vec![
            ok(1, "lead", &[], &[("n", json!(7))]),
            ok(2, "a", &[("m", 2), ("l", 3)], &[("x", json!(1))]),
            ok(3, "a", &[("m", 2), ("l", 3)], &[("x", json!(2))]),
            ok(4, "a", &[("m", 1), ("l", 3)], &[("x", json!(9))]),
            ok(5, "b", &[("m", 2), ("l", 2)], &[("y", json!("prev"))]),
        ];
        let from = at(&[("m", 2), ("l", 3)]);
        // 两层里往前引用：取最高 seq 的成功执行。
        assert_eq!(resolve(&flow, &execs, &r("a", "x"), "b", &from), Some(&json!(2)));
        // 外面的步骤：位置是空的。
        assert_eq!(resolve(&flow, &execs, &r("lead", "n"), "b", &from), Some(&json!(7)));
        // 条目序号对不上。
        let other = at(&[("m", 3), ("l", 3)]);
        assert_eq!(resolve(&flow, &execs, &r("a", "x"), "b", &other), None);
        // 节点 id 对不上。
        let wrong = at(&[("zz", 2), ("l", 3)]);
        assert_eq!(resolve(&flow, &execs, &r("a", "x"), "b", &wrong), None);
        // at 太短。
        assert_eq!(resolve(&flow, &execs, &r("a", "x"), "b", &at(&[("m", 2)])), None);
        // 上一轮：a 引用后面的 b，取 l-1。
        assert_eq!(resolve(&flow, &execs, &r("b", "y"), "a", &from), Some(&json!("prev")));
        // 第 1 轮取不到。
        assert_eq!(resolve(&flow, &execs, &r("b", "y"), "a", &at(&[("m", 2), ("l", 1)])), None);
        // 自己、不存在的步骤、不是同一个 loop 的体里。
        assert_eq!(resolve(&flow, &execs, &r("a", "x"), "a", &from), None);
        assert_eq!(resolve(&flow, &execs, &r("nope", "x"), "a", &from), None);
        assert_eq!(resolve(&flow, &execs, &r("a", "x"), "nope", &from), None);
        assert_eq!(resolve(&flow, &execs, &r("l", "x"), "lead", &[]), None);
        // 失败的执行不算。
        let execs = vec![failed(1, "lead", &[], "e")];
        assert_eq!(resolve(&flow, &execs, &r("lead", "n"), "m", &[]), None);
    }

    #[test]
    fn output_type_follows_gate_chain() {
        let mut flow = builtin::plan_build_review();
        flow.body = vec![
            agent_node("p", vec![("items", FlowOutput::List { max_items: 3, fields: vec!["t".into()] })]),
            FlowNode::Gate {
                id: "g1".into(),
                title: None,
                form: FlowGateForm::Review,
                of: Some(r("p", "items")),
                options: vec![],
                note: None,
            },
            FlowNode::Gate {
                id: "g2".into(),
                title: None,
                form: FlowGateForm::Review,
                of: Some(r("g1", "approved")),
                options: vec![],
                note: None,
            },
        ];
        let list = FlowOutput::List { max_items: 3, fields: vec!["t".into()] };
        assert_eq!(output_type(&flow, &r("g2", "approved")), Some(&list));
        assert_eq!(output_type(&flow, &r("g1", "approved")), Some(&list));
        assert_eq!(output_type(&flow, &r("p", "items")), Some(&list));
        assert_eq!(output_type(&flow, &r("g1", "other")), None);
        assert_eq!(output_type(&flow, &r("p", "nope")), None);
        // 成环的 gate 链不会死循环。
        flow.body[1] = FlowNode::Gate {
            id: "g1".into(),
            title: None,
            form: FlowGateForm::Review,
            of: Some(r("g2", "approved")),
            options: vec![],
            note: None,
        };
        assert_eq!(output_type(&flow, &r("g2", "approved")), None);
        let t = builtin::plan_build_review();
        assert!(matches!(output_type(&t, &r("review", "verdict")), Some(FlowOutput::Enum { .. })));
        assert!(matches!(output_type(&t, &r("approve", "approved")), Some(FlowOutput::List { max_items: 12, .. })));
    }

    #[test]
    fn current_item_and_start_sha_on_template() {
        let flow = builtin::plan_build_review();
        let mut h = approved();
        h.push(shas(ok(3, "build", &[("each", 1), ("work", 1)], &[]), "s0", "s1"));
        h.push(shas(ok(4, "review", &[("each", 1), ("work", 1)], &verdict("changes")), "s1", "s1"));
        h.push(shas(ok(5, "build", &[("each", 1), ("work", 2)], &[]), "s1", "s2"));
        let a = at(&[("each", 2), ("work", 1)]);
        let item = current_item(&flow, &h, &a).unwrap();
        assert_eq!((item.index, item.count), (2, 2));
        assert_eq!(item.fields, ["title", "what", "done_when"]);
        assert_eq!(item.value["title"], "two");
        assert!(current_item(&flow, &h, &at(&[("each", 3), ("work", 1)])).is_none());
        assert!(current_item(&flow, &h, &at(&[("each", 0), ("work", 1)])).is_none());
        assert!(current_item(&flow, &h, &[]).is_none());
        // 条目 1 从 s0 开始，哪一轮都一样。
        assert_eq!(item_start_sha(&flow, &h, &at(&[("each", 1), ("work", 2)])), Some("s0".into()));
        assert_eq!(item_start_sha(&flow, &h, &at(&[("each", 1), ("work", 1)])), Some("s0".into()));
        // 条目 2 还没有执行，没有 map 的位置也没有。
        assert_eq!(item_start_sha(&flow, &h, &a), None);
        assert_eq!(item_start_sha(&flow, &h, &[]), None);
        // count 被 map.max 截断。
        let many: Vec<Value> = (0..20).map(|i| json!({"title": i})).collect();
        let h = vec![ok(1, "approve", &[], &[("approved", Value::Array(many))])];
        assert_eq!(current_item(&flow, &h, &at(&[("each", 1)])).unwrap().count, 12);
    }

    #[test]
    fn until_comparisons() {
        let t = |op, value| FlowTest { reference: r("s", "f"), op, value };
        let text = |s: &str| FlowValue::Text(s.into());
        let cases: Vec<(FlowTest, Option<Value>, bool)> = vec![
            (t(FlowOp::Eq, text("pass")), Some(json!("pass")), true),
            (t(FlowOp::Eq, text("pass")), Some(json!("changes")), false),
            (t(FlowOp::Ne, text("pass")), Some(json!("changes")), true),
            (t(FlowOp::Ne, text("pass")), Some(json!("pass")), false),
            (t(FlowOp::Ne, text("pass")), None, false),
            (t(FlowOp::Eq, text("pass")), None, false),
            (t(FlowOp::Lt, text("pass")), Some(json!("a")), false),
            (t(FlowOp::Eq, text("1")), Some(json!(1)), false),
            (t(FlowOp::Eq, FlowValue::Number(1.0)), Some(json!("1")), false),
            (t(FlowOp::Eq, FlowValue::Number(1.0)), Some(json!(1)), true),
            (t(FlowOp::Ne, FlowValue::Number(1.0)), Some(json!(2)), true),
            (t(FlowOp::Lt, FlowValue::Number(3.0)), Some(json!(2.5)), true),
            (t(FlowOp::Le, FlowValue::Number(3.0)), Some(json!(3)), true),
            (t(FlowOp::Gt, FlowValue::Number(3.0)), Some(json!(3)), false),
            (t(FlowOp::Ge, FlowValue::Number(3.0)), Some(json!(3)), true),
            (t(FlowOp::Unknown, FlowValue::Number(3.0)), Some(json!(3)), false),
        ];
        for (test, v, want) in cases {
            assert_eq!(test_holds(&test, v.as_ref()), want, "{test:?} {v:?}");
        }
    }

    #[test]
    fn limit_resume_table() {
        let now = 1_000_000_000u64;
        let h24 = 24 * 3600 * 1000;
        let min = 60_000;
        let cases: Vec<(&str, Option<u64>, u32, Option<u64>)> = vec![
            ("usage_limit", Some(now + 10 * min), 1, Some(now + 11 * min)),
            ("usage_limit", Some(now + h24), 1, Some(now + h24 + min)),
            ("usage_limit", Some(now + h24 + 1), 1, None),
            ("usage_limit", Some(now - 5), 1, Some(now + min)),
            ("usage_limit", None, 1, Some(now + 5 * min)),
            ("usage_limit", None, 4, None),
            ("rate_limited", None, 1, Some(now + 5 * min)),
            ("rate_limited", Some(now + min), 2, Some(now + 15 * min)),
            ("overloaded", None, 3, Some(now + 60 * min)),
            ("overloaded", None, 4, None),
            ("overloaded", None, 100, None),
            ("other", None, 1, None),
            ("other", Some(now), 1, None),
        ];
        for (code, t, hits, want) in cases {
            assert_eq!(limit_resume_at(code, t, now, hits), want, "{code} {t:?} {hits}");
        }
        assert_eq!(limit_resume_at("usage_limit", Some(u64::MAX), u64::MAX, 1), Some(u64::MAX));
    }

    #[test]
    fn message_id_is_stable_uuid() {
        let a = exec_message_id("run-1", 3);
        assert_eq!(a, exec_message_id("run-1", 3));
        assert_ne!(a, exec_message_id("run-1", 4));
        assert_ne!(a, exec_message_id("run-2", 3));
        assert_eq!(a.len(), 36);
        assert!(uuid::Uuid::parse_str(&a).is_ok());
        assert_eq!(a, a.to_lowercase());
        assert_eq!(a.matches('-').count(), 4);
    }

    #[test]
    fn pos_key_examples() {
        assert_eq!(pos_key("plan", &[]), "plan");
        assert_eq!(pos_key("build", &at(&[("each", 2), ("work", 1)])), "each#2/work#1/build");
        assert_eq!(pos_key("work", &at(&[("each", 2)])), "each#2/work");
    }

    #[test]
    fn overrides_json() {
        let empty: Overrides = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, Overrides::default());
        let lo: LoopOverride = serde_json::from_str("{\"extra_rounds\": 2}").unwrap();
        assert_eq!(lo, LoopOverride { extra_rounds: 2, ..Default::default() });
        let mut ov = Overrides::default();
        ov.extra_attempts.insert("plan".into(), 1);
        ov.loops.insert(
            "each#1/work".into(),
            LoopOverride { extra_rounds: 1, proceed_at_round: Some(3), progress_ok_through_round: 2 },
        );
        let back: Overrides = serde_json::from_str(&serde_json::to_string(&ov).unwrap()).unwrap();
        assert_eq!(back, ov);
    }

    #[test]
    fn branch_per_round_and_previous_sibling_output() {
        let flow=with_body(serde_json::from_value(json!([{
            "kind":"loop","id":"l","max":4,"until":{"all":[{"ref":{"step":"work","field":"v"},"op":"eq","value":"done"}]},
            "body":[
                {"kind":"gate","id":"q","form":"question","note":"work?","options":[{"value":"yes"},{"value":"no"}]},
                {"kind":"choice","id":"b","branches":[{"when":{"all":[{"ref":{"step":"q","field":"choice"},"op":"eq","value":"yes"}]},
                    "body":[{"kind":"agent","id":"work","role":"r","prompt":"go","inputs":[{"ref":{"step":"j","field":"reason"}},{"ref":{"step":"q","field":"choice"}}],
                        "outputs":{"v":{"type":"enum","values":["done","again"]}}}]}],
                    "otherwise":[{"kind":"judge","id":"j","question":"why?","values":["ok","bad"]}]}
            ]
        }])).unwrap());
        let ov = Overrides::default();
        let first = &[("l", 1)];
        let second = &[("l", 2)];
        assert_eq!(
            plan(&flow, &[], &ov),
            Plan::Gate { node: "q".into(), at: at(first), form: FlowGateForm::Question, draft: None }
        );
        let mut h = vec![ok(1, "q", first, &[("choice", json!("no"))])];
        assert_eq!(plan(&flow, &h, &ov), Plan::Choice { node: "b".into(), at: at(first), branch: 0 });
        h.push(FlowExec { branch: Some(0), ..ok(2, "b", first, &[]) });
        h.push(ok(3, "j", first, &[("reason", json!("prev"))]));
        assert_eq!(
            plan(&flow, &h, &ov),
            Plan::Gate { node: "q".into(), at: at(second), form: FlowGateForm::Question, draft: None }
        );
        h.push(ok(4, "q", second, &[("choice", json!("yes"))]));
        assert_eq!(plan(&flow, &h, &ov), Plan::Choice { node: "b".into(), at: at(second), branch: 1 });
        h.push(FlowExec { branch: Some(1), ..ok(5, "b", second, &[]) });
        assert_eq!(plan(&flow, &h, &ov), start("work", second));
        let inputs = inputs_for(&flow, &h, "work", &at(second));
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0].value, "prev");
        assert!(!inputs[0].answer && inputs[1].answer);
        h.push(ok(6, "work", second, &[("v", json!("done"))]));
        assert_eq!(plan(&flow, &h, &ov), Plan::Done);
        h[4].branch = Some(42);
        assert_eq!(plan(&flow, &h, &ov), pause(FlowPauseReason::Error, "b", second, Some("unsupported")));
    }

    #[test]
    fn skipped_branch_has_no_input_list_or_comparison() {
        let flow=with_body(serde_json::from_value(json!([
            {"kind":"check","id":"c","name":"test"},
            {"kind":"choice","id":"b","branches":[{"when":{"all":[{"ref":{"step":"c","field":"result"},"op":"eq","value":"pass"}]},
                "body":[{"kind":"agent","id":"p","role":"r","prompt":"plan","outputs":{"items":{"type":"list","fields":["name"],"max_items":2}}}]}]},
            {"kind":"map","id":"m","over":{"step":"p","field":"items"},"max":2,"body":[{"kind":"check","id":"x","name":"test"}]},
            {"kind":"gate","id":"g","form":"review","of":{"step":"p","field":"items"}},
            {"kind":"judge","id":"j","question":"?","values":["a","b"],"inputs":[{"ref":{"step":"p","field":"items"}},{"ref":{"step":"c","field":"output"}}]}
        ])).unwrap());
        let h = [
            ok(1, "c", &[], &[("result", json!("pass")), ("output", json!("ok"))]),
            FlowExec { branch: Some(0), ..ok(2, "b", &[], &[]) },
        ];
        assert_eq!(
            plan(&flow, &h, &Overrides::default()),
            Plan::Gate { node: "g".into(), at: vec![], form: FlowGateForm::Review, draft: Some(vec![]) }
        );
        let inputs = inputs_for(&flow, &h, "j", &[]);
        assert_eq!(inputs.len(), 1);
        assert!(!inputs[0].answer);
        assert_eq!(inputs[0].value, "ok");
    }

    #[test]
    fn check_and_judge_attempts() {
        let none = Overrides::default();
        for (kind, code, reason) in [
            ("check", "spawn", FlowPauseReason::Check),
            ("judge", "bad_output", FlowPauseReason::BadOutput),
            ("judge", "timeout", FlowPauseReason::Error),
        ] {
            let node = if kind == "check" {
                json!({"kind":"check","id":"s","name":"test"})
            } else {
                json!({"kind":"judge","id":"s","question":"q","values":["a","b"],"retries":1})
            };
            let flow = with_body(vec![serde_json::from_value(node).unwrap()]);
            let want = |attempt, retry_of| {
                if kind == "check" {
                    Plan::Check { node: "s".into(), at: vec![], attempt, retry_of }
                } else {
                    Plan::Judge { node: "s".into(), at: vec![], attempt, retry_of }
                }
            };
            assert_eq!(plan(&flow, &[], &none), want(1, None));
            let mut h = vec![failed(1, "s", &[], "interrupted")];
            assert_eq!(plan(&flow, &h, &none), want(2, Some(1)));
            if kind == "judge" {
                h.push(failed(2, "s", &[], "interrupted"));
                assert_eq!(plan(&flow, &h, &none), want(3, Some(2)));
            }
            let seq = h.len() as u64 + 1;
            h.push(failed(seq, "s", &[], code));
            assert_eq!(plan(&flow, &h, &none), pause(reason, "s", &[], Some(code)));
            let mut ov = Overrides::default();
            ov.extra_attempts.insert("s".into(), 1);
            assert_eq!(plan(&flow, &h, &ov), want(seq as u32 + 1, Some(seq)));
        }
    }

    #[test]
    fn commits_ignore_executions_without_shas_and_include_checks() {
        let flow =
            with_body(vec![lp("l", 4, vec![FlowNode::Check { id: "c".into(), title: None, name: "check".into() }])]);
        let mut h = vec![ok(1, "c", &[("l", 1)], &[]), ok(2, "c", &[("l", 2)], &[])];
        let none = Overrides::default();
        let stopped = pause(FlowPauseReason::NoProgress, "l", &[], None);
        assert_eq!(plan(&flow, &h, &none), stopped);
        h[1].output_sha = Some("sha".into());
        assert!(matches!(plan(&flow, &h, &none), Plan::Check { .. }));
        h.push(ok(3, "c", &[("l", 3)], &[]));
        assert_eq!(plan(&flow, &h, &none), stopped);
        let flow = builtin::plan_build_review();
        let item = &[("each", 1)];
        let h = [
            ok(1, "approve", item, &[]),
            shas(ok(2, "check", item, &[]), "a", "a"),
            shas(ok(3, "build", item, &[]), "b", "c"),
        ];
        assert_eq!(item_start_sha(&flow, &h, &at(item)).as_deref(), Some("a"));
    }

    #[test]
    fn earlier_sibling_inputs_use_only_the_previous_round() {
        let nodes = json!([{
            "kind":"loop", "id":"l", "max":3,
            "until":{"all":[{"ref":{"step":"src","field":"v"},"op":"eq","value":"done"}]},
            "body":[
                {"kind":"gate","form":"question","id":"q","note":"go?","options":[{"value":"yes"},{"value":"no"}]},
                {"kind":"choice","id":"b","branches":[{
                    "when":{"all":[{"ref":{"step":"q","field":"choice"},"op":"eq","value":"yes"}]},
                    "body":[{"kind":"agent","id":"src","role":"r","prompt":"go","outputs":{"v":{"type":"enum","values":["done","again"]}}}]
                }],"otherwise":[
                    {"kind":"judge","id":"j","question":"why?","values":["ok","bad"],"inputs":[{"ref":{"step":"src","field":"v"}}]},
                    {"kind":"agent","id":"a","role":"r","prompt":"go","inputs":[{"ref":{"step":"src","field":"v"}}]}
                ]}
            ]
        }]);
        let flow = with_body(serde_json::from_value(nodes).unwrap());
        let first = &[("l", 1)];
        let second = &[("l", 2)];
        let h = [
            ok(1, "q", first, &[("choice", json!("yes"))]),
            FlowExec { branch: Some(1), ..ok(2, "b", first, &[]) },
            ok(3, "src", first, &[("v", json!("again"))]),
            ok(4, "q", second, &[("choice", json!("no"))]),
            FlowExec { branch: Some(0), ..ok(5, "b", second, &[]) },
            ok(6, "j", second, &[]),
            ok(7, "a", second, &[]),
        ];
        for reader in ["j", "a"] {
            assert!(inputs_for(&flow, &h, reader, &at(first)).is_empty());
            assert_eq!(inputs_for(&flow, &h, reader, &at(second))[0].value, "again");
            assert!(inputs_for(&flow, &h, reader, &at(&[("l", 3)])).is_empty());
        }
        // 本轮没走到 src，until 不借用上一轮的值。
        assert_eq!(
            plan(&flow, &h, &Overrides::default()),
            Plan::Gate { node: "q".into(), at: at(&[("l", 3)]), form: FlowGateForm::Question, draft: None }
        );
    }

    #[test]
    fn conditions_maps_and_reviews_never_read_a_later_step_in_the_previous_round() {
        let nodes = json!([{
            "kind":"loop","id":"l","max":2,
            "until":{"all":[{"ref":{"step":"src","field":"v"},"op":"eq","value":"done"}]},
            "body":[
                {"kind":"choice","id":"b","branches":[{"when":{"all":[{"ref":{"step":"src","field":"v"},"op":"eq","value":"again"}]}}]},
                {"kind":"map","id":"m","over":{"step":"src","field":"items"},"max":1,"body":[]},
                {"kind":"gate","form":"review","id":"g","of":{"step":"src","field":"items"}},
                {"kind":"agent","id":"src","role":"r","prompt":"go"}
            ]
        }]);
        let flow = with_body(serde_json::from_value(nodes).unwrap());
        let h = [ok(1, "src", &[("l", 1)], &[("v", json!("again")), ("items", json!([{}]))])];
        for (node, field) in [("b", "v"), ("m", "items"), ("g", "items")] {
            assert_eq!(resolve(&flow, &h, &r("src", field), node, &at(&[("l", 2)])), None);
        }
    }
}
