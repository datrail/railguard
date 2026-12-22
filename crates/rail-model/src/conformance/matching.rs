//! Layer 8: a plan compiled, and the record a call is taken by, and why.

use serde::Deserialize;
use serde_json::{Value, json};

use super::environment::CallSpec;
use super::plans::{NamedPlans, PlanSpec};
use super::value::{encode_stop, encode_undecided, encode_unmatchable};
use super::{Outcome, build_budget, read_cases, run_each};
use crate::capture::{Taken, Untaken};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    #[serde(rename = "note")]
    _note: Option<String>,
    plan: PlanSpec,
    entries: Option<Value>,
    call: CallSpec,
    step_limit: Option<u64>,
    expect: Value,
}

pub(super) fn run_cases(text: &str, plans: &NamedPlans) -> Result<Vec<Outcome>, String> {
    run_each(read_cases::<Case>(text)?, |case| {
        let got = run_case(&case, plans);
        (case.id, case.expect, got)
    })
}

fn run_case(case: &Case, plans: &NamedPlans) -> Result<Value, String> {
    let plan = plans.compile(&case.plan, case.entries.as_ref())?;
    let taken = plan.capture(&case.call.to_call()?, build_budget(case.step_limit));
    Ok(json!({
        "entries_skipped": plan.entries_skipped(),
        "taken": encode_taken(&taken),
    }))
}

fn encode_taken(taken: &Taken) -> Value {
    match taken {
        Taken::Entry(_, entry) => json!({"entry": entry.id}),
        Taken::CatchAll(catch_all, why) => {
            json!({"catch_all": catch_all.id, "why": encode_untaken(why)})
        }
    }
}

fn encode_untaken(why: &Untaken) -> Value {
    match why {
        Untaken::NoEntry => json!("no_entry"),
        Untaken::Unmatchable(why) => json!({"unmatchable": encode_unmatchable(*why)}),
        Untaken::Undecided(entry, why) => with_entry(encode_undecided(why), &entry.id),
        Untaken::Stopped(entry, stop) => with_entry(encode_stop(*stop), &entry.id),
    }
}

// The entry's verdict or stop, naming the entry.
fn with_entry(mut encoded: Value, entry: &str) -> Value {
    encoded["entry"] = json!(entry);
    encoded
}
