//! 内置流程模板（docs/spec/daemon.md § 30.4）。
//!
//! 模板随 daemon 发布，`builtin = true`，`id` 以 [`FLOW_BUILTIN_PREFIX`] 开头；`prompt` 是英文的固定文字，
//! 随 daemon 的版本走。`bounds` 由 [`super::validate::check`] 算出。

use std::collections::BTreeMap;

use anycon_protocol::*;

use super::validate;

/// `plan → approve → each(work(build, review)) → wrap` 模板的 id。
pub const PLAN_BUILD_REVIEW_ID: &str = "builtin:plan-build-review";

const PLAN_PROMPT: &str = "You are the planner. Read the code in the working directory and the overall goal, then split the work into at most 12 steps, in the order they should be done. Each step must be small enough to implement and review on its own, and it must be possible to check it without the later steps. Do not change any files. For every step, `title` is a short name, `what` says what to do, and `done_when` says how to tell that the step is finished (a command that passes, a behaviour that can be observed, a file that exists).";

const BUILD_PROMPT: &str = "You are the coder. Implement only the current plan item; do not start on other items. If there are review notes from the previous round, address each of them. When you are done, verify your own work by building and testing what you changed, and end with a short summary of what you changed and what you ran.";

const REVIEW_PROMPT: &str = "You are the reviewer. Check the changes made for the current plan item since the commit it started from against that item's `done_when`. You may build and run tests to check; do not change any files. Set `verdict` to `pass` only if nothing needs fixing; otherwise set it to `changes`. `notes` must contain concrete, actionable findings (what is wrong, where, and what is expected instead), or a short confirmation when the verdict is `pass`.";

const WRAP_PROMPT: &str = "You are the planner, doing the final check. Compare the overall goal with the state \
of the branch as it is now. Do not change any files. Set `verdict` to `achieved` if the goal is met, or \
`remaining` if work is left. `notes` is for the person who will accept the work: what was done, what was \
verified, and what is still missing or risky.";

fn role(label: &str, differ_from: Option<&str>) -> FlowRole {
    FlowRole { label: Some(label.into()), differ_from: differ_from.map(str::to_string), ..Default::default() }
}

fn ref_(step: &str, field: &str) -> FlowRef {
    FlowRef { step: step.into(), field: field.into() }
}

fn verdict(values: [&str; 2]) -> FlowOutput {
    FlowOutput::Enum { values: values.iter().map(|s| s.to_string()).collect() }
}

fn agent(
    id: &str,
    title: &str,
    role: &str,
    prompt: &str,
    inputs: Vec<FlowInput>,
    outputs: Vec<(&str, FlowOutput)>,
    changes: FlowChanges,
) -> FlowNode {
    FlowNode::Agent {
        id: id.into(),
        title: Some(title.into()),
        role: role.into(),
        prompt: prompt.into(),
        inputs,
        outputs: outputs.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        changes,
        retries: 0,
    }
}

/// `builtin:plan-build-review`：规划、实现、审查，最坏派发 74 次。
pub fn plan_build_review() -> Flow {
    let roles = BTreeMap::from([
        ("planner".to_string(), role("Planner", None)),
        ("coder".to_string(), role("Coder", None)),
        ("reviewer".to_string(), role("Reviewer", Some("coder"))),
    ]);
    let plan = agent(
        "plan",
        "Plan",
        "planner",
        PLAN_PROMPT,
        vec![],
        vec![(
            "steps",
            FlowOutput::List { max_items: 12, fields: vec!["title".into(), "what".into(), "done_when".into()] },
        )],
        FlowChanges::Discard,
    );
    let approve = FlowNode::Gate {
        id: "approve".into(),
        title: Some("Approve the plan".into()),
        form: FlowGateForm::Review,
        of: Some(ref_("plan", "steps")),
        options: vec![],
        note: None,
    };
    let build = agent(
        "build",
        "Build",
        "coder",
        BUILD_PROMPT,
        vec![FlowInput {
            reference: ref_("review", "notes"),
            label: Some("Review notes from the previous round".into()),
        }],
        vec![],
        FlowChanges::Keep,
    );
    let review = agent(
        "review",
        "Review",
        "reviewer",
        REVIEW_PROMPT,
        vec![],
        vec![("verdict", verdict(["pass", "changes"])), ("notes", FlowOutput::Text { max_bytes: None })],
        FlowChanges::Discard,
    );
    let work = FlowNode::Loop {
        id: "work".into(),
        title: Some("Build and review".into()),
        max: 3,
        until: FlowCond {
            all: vec![FlowTest {
                reference: ref_("review", "verdict"),
                op: FlowOp::Eq,
                value: FlowValue::Text("pass".into()),
            }],
        },
        body: vec![build, review],
    };
    let each = FlowNode::Map {
        parallel: 1,
        resolve: None,
        id: "each".into(),
        title: Some("Each step".into()),
        over: ref_("approve", "approved"),
        max: 12,
        body: vec![work],
    };
    let wrap = agent(
        "wrap",
        "Final check",
        "planner",
        WRAP_PROMPT,
        vec![],
        vec![("verdict", verdict(["achieved", "remaining"])), ("notes", FlowOutput::Text { max_bytes: None })],
        FlowChanges::Discard,
    );
    let mut flow = Flow {
        id: PLAN_BUILD_REVIEW_ID.into(),
        name: "Plan, build, review".into(),
        format: FLOW_FORMAT,
        builtin: true,
        roles,
        body: vec![plan, approve, each, wrap],
        created_ms: 0,
        updated_ms: 0,
        bounds: FlowBounds::default(),
        warnings: vec![],
        errors: vec![],
    };
    flow.bounds = validate::check(&flow).bounds.unwrap_or_default();
    flow
}

/// 全部内置模板。
pub fn all() -> Vec<Flow> {
    vec![plan_build_review()]
}

/// 按 id 取内置模板。
pub fn get(id: &str) -> Option<Flow> {
    all().into_iter().find(|f| f.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_build_review_is_valid() {
        let f = plan_build_review();
        let c = validate::check(&f);
        assert_eq!(c.errors, vec![]);
        assert_eq!(c.warnings, vec![]);
        assert_eq!(c.bounds, Some(FlowBounds { max_dispatches: 74, max_parallel: 1, max_judge_calls: 0 }));
        assert_eq!(f.bounds, FlowBounds { max_dispatches: 74, max_parallel: 1, max_judge_calls: 0 });
        assert!(f.builtin);
        assert!(f.id.starts_with(FLOW_BUILTIN_PREFIX));
    }

    #[test]
    fn lookup_by_id() {
        assert_eq!(get(PLAN_BUILD_REVIEW_ID), Some(plan_build_review()));
        assert_eq!(get("builtin:nope"), None);
        assert!(all().iter().all(|f| f.builtin && validate::check(f).errors.is_empty()));
    }

    #[test]
    fn prompts_are_small() {
        for n in &plan_build_review().body {
            if let FlowNode::Agent { prompt, .. } = n {
                assert!(prompt.len() < 2048);
            }
        }
    }
}
