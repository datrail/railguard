use rail_model::agent::AgentId;
use rail_model::capture::{
    ContextKey, KeyFunction, Measure, MeasureFunction, OnMaxGroups, Plan, PlanCode,
    PlanProblemCode, UnacceptedPlan, accept_plan, check_plan,
};
use rail_model::condition::{Condition, FoldedKey, Path, RequestField, Source, Step};
use rail_model::schema_version::SchemaVersion;
use serde::Deserialize;
use serde_json::Value;

const VECTORS: &str = include_str!("../../../../vectors/capture/plan.json");

#[derive(Deserialize)]
struct Vectors {
    plan: Value,
}

fn vectors() -> Vectors {
    serde_json::from_str(VECTORS).unwrap()
}

fn read_example() -> Plan {
    accept_plan(&vectors().plan.to_string()).unwrap()
}

#[test]
fn test_reads_the_worked_example_as_written() {
    let plan = read_example();
    let body = |keys: &[&str]| {
        let steps = keys
            .iter()
            .map(|key| Step::Field(FoldedKey::new(key)))
            .collect();
        Path {
            source: Source::Request(RequestField::Body),
            steps,
        }
    };

    assert_eq!(plan.schema_version, SchemaVersion { major: 1, minor: 0 });
    assert_eq!(
        plan.content_hash,
        "sha256:fb3733bbe47258024770ac2cc2521f60c5709ddc2a31b87744ed1c213229d77c"
    );
    assert_eq!(
        plan.agent,
        AgentId {
            host_id: "host-7f3c".into(),
            sandbox_name: "agent-finretail".into(),
        }
    );
    assert_eq!(plan.plan_version, 7);
    assert_eq!(plan.redaction_version, 1);
    assert_eq!(plan.window_seconds, 900);
    assert_eq!(plan.budget.max_groups_per_window, 1000);
    assert_eq!(plan.budget.max_steps_per_window, 10000);
    assert_eq!(plan.budget.on_max_groups, OnMaxGroups::CoarsenToCatchAll);
    assert_eq!(plan.budget.max_unsent_windows, 8);
    let [entry] = plan.entries.as_slice() else {
        panic!("{:?}", plan.entries);
    };
    assert_eq!(entry.id, "e1");
    assert_eq!(entry.endpoint_id, None);
    assert_eq!(
        entry.record.context_keys,
        [ContextKey {
            name: "destination".into(),
            path: body(&["params", "arguments", "repo"]),
            field_type: Some("repository".into()),
            function: KeyFunction::None,
            listed: vec![],
        }]
    );
    assert_eq!(
        entry.record.measures,
        [
            Measure {
                name: "call_count".into(),
                function: MeasureFunction::IsSet,
                paths: vec![Path::from(RequestField::Whole)],
            },
            Measure {
                name: "request_bytes".into(),
                function: MeasureFunction::SizeInBytes,
                paths: vec![body(&[])],
            },
            Measure {
                name: "argument_bytes".into(),
                function: MeasureFunction::SizeInBytes,
                paths: vec![body(&["params", "arguments", "content"])],
            },
        ]
    );
    assert_eq!(plan.catch_all.id, "catch_all");
    let key = |name: &str, path| ContextKey {
        name: name.into(),
        path: Path::from(path),
        field_type: None,
        function: KeyFunction::None,
        listed: vec![],
    };
    assert_eq!(
        plan.catch_all.record.context_keys,
        [
            key("host", RequestField::Host),
            key("segment", RequestField::RedactedPath(Some(0))),
            key("method", RequestField::Method),
            key("operation", RequestField::McpTool),
        ]
    );
    assert_eq!(
        plan.catch_all.record.measures,
        [
            Measure {
                name: "call_count".into(),
                function: MeasureFunction::IsSet,
                paths: vec![Path::from(RequestField::Whole)],
            },
            Measure {
                name: "request_bytes".into(),
                function: MeasureFunction::SizeInBytes,
                paths: vec![body(&[])],
            },
        ]
    );
}

// What serde_json can't hold fails the condition, as in a bundle, not the plan.
#[test]
fn test_reads_a_condition_past_what_a_double_holds_as_invalid() {
    let plan =
        vectors()
            .plan
            .to_string()
            .replacen(r#""value":"api.github.com""#, r#""value":1e400"#, 1);

    let plan = accept_plan(&plan).unwrap();

    assert!(matches!(
        plan.entries[0].conditions[0],
        Condition::Invalid(_)
    ));
}

#[test]
fn test_sanitizes_what_a_refusal_quotes() {
    let plan = vectors().plan.to_string().replacen(
        r#""name":"destination""#,
        r#""name":"a\n\u001b[31m""#,
        1,
    );

    let why = accept_plan(&plan).unwrap_err().to_string();

    assert!(!why.contains(['\n', '\u{1b}']), "{why:?}");
}

// Passed over unread, as anywhere else in the plan, so what serde_json can't hold doesn't refuse it;
// a key's and a measure's fields are read alike.
#[test]
fn test_passes_over_a_key_or_measures_unknown_field_unread() {
    let (from, to) = (
        r#""field_type":"repository""#,
        r#""field_type":"repository","x":1e400"#,
    );
    let plan = vectors().plan.to_string().replacen(from, to, 1);

    assert!(plan.contains(to), "{from} not in the plan");
    assert!(accept_plan(&plan).is_ok(), "{to}");
}

// A list fills a struct's fields by position: `["2.0"]` isn't read as another major, and the
// example written as a list, its fields in `Plan`'s order, is no plan.
#[test]
fn test_refuses_a_list_as_an_invalid_plan() {
    let example = vectors().plan;
    let fields = [
        "schema_version",
        "content_hash",
        "agent",
        "plan_version",
        "redaction_version",
        "window_seconds",
        "budget",
        "entries",
        "catch_all",
    ];
    let in_place = Value::from(fields.map(|field| example[field].clone()).to_vec());
    for plan in [r#"["2.0"]"#.to_owned(), in_place.to_string()] {
        assert!(
            matches!(accept_plan(&plan), Err(UnacceptedPlan::Invalid(_))),
            "{plan}"
        );
        let codes: Vec<_> = check_plan(&plan)
            .into_iter()
            .map(|problem| problem.code)
            .collect();
        assert_eq!(
            codes,
            [PlanProblemCode::Plan(PlanCode::InvalidPlan)],
            "{plan}"
        );
    }
}

// Nesting past serde's limit in a field the proxy passes over: the plan is checked as it applies it.
#[test]
fn test_checks_a_plan_holding_what_a_value_cant_hold_as_the_proxy_applies_it() {
    let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
    let plan = vectors()
        .plan
        .to_string()
        .replacen('{', &format!(r#"{{"deep":{deep},"#), 1);

    assert!(accept_plan(&plan).is_ok());
    assert_eq!(check_plan(&plan), []);
}

#[test]
fn test_an_unlisted_key_compares_with_1_to_200_names() {
    for (count, accepted) in [(0, false), (1, true), (200, true), (201, false)] {
        let mut plan = vectors().plan;
        let key = &mut plan["entries"][0]["record"]["context_keys"][0];
        let listed: Vec<_> = (0..count).map(|at| format!("f{at}")).collect();
        key["function"] = "unlisted_key".into();
        key["listed"] = listed.clone().into();

        let read = accept_plan(&plan.to_string());

        assert_eq!(read.is_ok(), accepted, "{count}");
        if let Ok(plan) = read {
            assert_eq!(plan.entries[0].record.context_keys[0].listed, listed);
        }
    }
}
