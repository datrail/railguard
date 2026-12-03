use rail_model::capture::{PlanCode, PlanProblemCode, UnacceptedPlan, accept_plan, check_plan};
use rail_model::condition::Condition;
use rail_model::conformance::parse_plan;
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
    valid: bool,
    /// Why the proxy doesn't apply it, by `accept_plan`; none where it does.
    refusal: Option<String>,
    /// The first entry's, as read.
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
        let read = parse_plan(&json);
        let refusal = accept_plan(&json).err().map(|unaccepted| match unaccepted {
            UnacceptedPlan::OtherMajor(_) => "other_major",
            UnacceptedPlan::Invalid(_) => "invalid_plan",
            UnacceptedPlan::OtherRedaction(_) => "other_redaction",
        });
        let problems: Vec<Value> = check_plan(&json)
            .into_iter()
            .filter(|problem| !is_refusal(problem.code))
            .map(|problem| json!({"location": problem.location, "code": problem.code}))
            .collect();

        let name = &case.id;
        if problems != case.expect.problems {
            failures.push(format!("{name}: problems {}", Value::from(problems)));
        }
        if refusal != case.expect.refusal.as_deref() {
            failures.push(format!("{name}: refusal {}", json!(refusal)));
        }
        match (read, case.expect.valid) {
            (Ok(plan), true) => {
                let Some(conditions) = &case.expect.conditions else {
                    continue;
                };
                let read: Vec<_> = plan.entries[0]
                    .conditions
                    .iter()
                    .map(condition_kind)
                    .collect();
                if &read != conditions {
                    failures.push(format!("{name}: conditions {read:?}"));
                }
            }
            (Err(_), false) => {}
            (read, _) => failures.push(format!("{name}: {read:?}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
