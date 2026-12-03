use rail_model::capture::{PlanCode, PlanProblemCode, UnacceptedPlan, accept_plan, check_plan};
use rail_model::condition::Condition;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::capture::patch;

const VECTORS: &str = include_str!("../../../../vectors/capture/plan.json");

#[derive(Deserialize)]
struct Vectors {
    plan: Value,
    cases: Vec<Case>,
}

fn vectors() -> Vectors {
    let vectors: Vectors = serde_json::from_str(VECTORS).unwrap();
    assert!(!vectors.cases.is_empty());
    vectors
}

#[derive(Deserialize)]
struct Case {
    id: String,
    #[serde(default)]
    patch: Vec<Value>,
    expect: Expect,
}

#[derive(Deserialize)]
struct Expect {
    /// Why the proxy doesn't apply it, by `accept_plan`; none where it does.
    refusal: Option<String>,
    /// The first entry's, as read, where the proxy applies it.
    conditions: Option<Vec<String>>,
    /// `check_plan`'s for a plan the proxy applies: each its location and code.
    #[serde(default)]
    problems: Vec<Value>,
}

fn condition_kind(condition: &Condition) -> &'static str {
    match condition {
        Condition::Valid(_) => "valid",
        Condition::Unknown(_) => "unknown",
        Condition::Invalid(_) => "invalid",
    }
}

fn is_refusal(code: PlanProblemCode) -> bool {
    matches!(
        code,
        PlanProblemCode::Plan(
            PlanCode::OtherMajor | PlanCode::InvalidPlan | PlanCode::OtherRedaction
        )
    )
}

#[test]
fn test_vectors() {
    let vectors = vectors();
    let mut failures = Vec::new();
    for case in &vectors.cases {
        let mut plan = vectors.plan.clone();
        case.patch
            .iter()
            .for_each(|operation| patch(&mut plan, operation));

        let json = plan.to_string();
        let accepted = accept_plan(&json);
        let refusal = accepted.as_ref().err().map(|unaccepted| match unaccepted {
            UnacceptedPlan::OtherMajor(_) => PlanCode::OtherMajor,
            UnacceptedPlan::Invalid(_) => PlanCode::InvalidPlan,
            UnacceptedPlan::OtherRedaction(_) => PlanCode::OtherRedaction,
        });
        let checked = check_plan(&json);
        // `check_plan` reports the refusal alone, as `accept_plan` finds it.
        let (refusals, problems): (Vec<_>, Vec<_>) = checked
            .into_iter()
            .partition(|problem| is_refusal(problem.code));
        let refusals: Vec<_> = refusals.into_iter().map(|problem| problem.code).collect();
        let problems: Vec<Value> = problems
            .into_iter()
            .map(|problem| json!({"location": problem.location, "code": problem.code}))
            .collect();

        let name = &case.id;
        if refusals != Vec::from_iter(refusal.map(PlanProblemCode::Plan)) {
            failures.push(format!("{name}: check_plan's refusals {refusals:?}"));
        }
        if problems != case.expect.problems {
            failures.push(format!("{name}: problems {}", Value::from(problems)));
        }
        let refusal = refusal.map(|code| json!(code));
        if refusal.as_ref().and_then(Value::as_str) != case.expect.refusal.as_deref() {
            failures.push(format!("{name}: refusal {}", json!(refusal)));
        }
        match (accepted, &case.expect.conditions) {
            (Ok(plan), Some(conditions)) => {
                let read: Vec<_> = plan.entries[0]
                    .conditions
                    .iter()
                    .map(condition_kind)
                    .collect();
                if &read != conditions {
                    failures.push(format!("{name}: conditions {read:?}"));
                }
            }
            (Err(unaccepted), Some(_)) => failures.push(format!("{name}: {unaccepted}")),
            (_, None) => {}
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
