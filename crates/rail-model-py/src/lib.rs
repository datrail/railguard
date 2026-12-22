//! The Python binding of `rail-model`.

use pyo3::pymodule;

#[pymodule]
mod _native {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use ed25519_dalek::VerifyingKey;
    use pyo3::exceptions::PyValueError;
    use pyo3::types::{PyBytes, PyBytesMethods};
    use pyo3::{Bound, FromPyObject, IntoPyObject, PyResult, pyclass, pyfunction};
    use rail_model::body::{BodyRead, ByteBudget, Unread, keep_whole};
    use rail_model::capture::{Window, accept_plan};
    use rail_model::condition::{
        Budget, ConditionUse, Environment, Evaluation, Items, LocationSegment, Lookup, Stop,
        TicketClaimsSchema, Undecided, ValueMarker, Verdict,
    };
    use rail_model::endpoint::Endpoint;
    use rail_model::policy::{
        Decision, EnforcementMode, FallbackDenial, JudgingMode, Refusal, TicketConfig, TicketState,
        Tracer, accept_bundle, judge_traced, parse_ticket,
    };
    use rail_model::request::{Headers, ObservedRequest};
    use rail_model::sanitize::sanitize;
    use serde::Serialize;
    use serde_json::{Map, Value, json};
    use uuid::Uuid;

    #[pymodule_export]
    const DEFAULT_STEP_LIMIT: u64 = rail_model::condition::DEFAULT_STEP_LIMIT;

    /// Why the proxy wouldn't apply the bundle, or `None` when it would.
    #[pyfunction]
    fn validate_bundle(json: &str) -> Option<String> {
        accept_bundle(json)
            .err()
            .map(|unaccepted| unaccepted.to_string())
    }

    /// A bundle compiled once, to judge many samples against.
    #[pyclass(frozen, module = "datrail_model")]
    struct CompiledBundle {
        compiled: rail_model::policy::CompiledBundle,
        mode: EnforcementMode,
    }

    #[derive(IntoPyObject)]
    enum Compiled {
        Bundle(CompiledBundle),
        Unusable(String),
    }

    /// The compiled bundle, as the proxy accepts it, or why it wouldn't.
    #[pyfunction]
    fn compile_bundle(json: &str) -> Compiled {
        match accept_bundle(json) {
            Ok(bundle) => Compiled::Bundle(CompiledBundle {
                compiled: rail_model::policy::compile_bundle(&bundle),
                mode: bundle.enforcement.mode,
            }),
            Err(unaccepted) => Compiled::Unusable(unaccepted.to_string()),
        }
    }

    /// Why the proxy wouldn't apply the capture plan, or `None` when it would.
    #[pyfunction]
    fn validate_plan(json: &str) -> Option<String> {
        accept_plan(json)
            .err()
            .map(|unaccepted| unaccepted.to_string())
    }

    /// Every problem with the capture plan, as JSON text: the proxy's refusal alone, if it refuses
    /// it; else each entry's conditions and the authoring rules.
    #[pyfunction]
    fn check_plan(json: &str) -> String {
        write_json(&rail_model::capture::check_plan(json))
    }

    /// A capture plan compiled once, to simulate windows against.
    #[pyclass(frozen, module = "datrail_model", name = "_PlanHandle")]
    struct PlanHandle {
        compiled: Arc<rail_model::capture::CompiledPlan>,
    }

    #[derive(IntoPyObject)]
    enum CompiledCapture {
        /// The plan, and its `entries_skipped` as JSON text.
        Plan(PlanHandle, String),
        Unusable(String),
    }

    /// The compiled plan, as the proxy accepts it, or why it wouldn't.
    #[pyfunction]
    fn compile_plan(json: &str) -> CompiledCapture {
        match accept_plan(json) {
            Ok(plan) => {
                let compiled = rail_model::capture::compile_plan(plan);
                let description = write_json(&PlanDescription {
                    entries_skipped: compiled.entries_skipped(),
                });
                CompiledCapture::Plan(
                    PlanHandle {
                        compiled: Arc::new(compiled),
                    },
                    description,
                )
            }
            Err(unaccepted) => CompiledCapture::Unusable(unaccepted.to_string()),
        }
    }

    /// A sample call as `simulate_window` takes it: its request line as sent, its body sent whole
    /// or why it's unread, its declared length, and when it's received, in nanoseconds since the
    /// epoch (the window's start where `None`).
    #[derive(FromPyObject)]
    #[pyo3(from_item_all)]
    struct SampleCall<'py> {
        authority: Bound<'py, PyBytes>,
        method: Bound<'py, PyBytes>,
        path: Bound<'py, PyBytes>,
        body: SampleBody<'py>,
        body_bytes: u64,
        at: Option<u64>,
    }

    /// A body sent whole, as bytes, or the name of why it's unread.
    #[derive(FromPyObject)]
    enum SampleBody<'py> {
        Sent(Bound<'py, PyBytes>),
        Unread(String),
    }

    /// The call record document of a window holding `calls`, as JSON text; every time in
    /// nanoseconds since the epoch. Where `None`, `start` is now, aligned to the plan's
    /// `window_seconds`, `end` where the proxy would close the window, and `generated_at` its end.
    #[pyfunction]
    #[pyo3(signature = (plan, *, calls, start, end, step_limit, document_id, generated_at))]
    fn simulate_window(
        plan: &PlanHandle,
        calls: Vec<SampleCall<'_>>,
        start: Option<u64>,
        end: Option<u64>,
        step_limit: u64,
        document_id: &str,
        generated_at: Option<u64>,
    ) -> PyResult<String> {
        let document_id = document_id
            .parse()
            .map_err(|_| PyValueError::new_err("document_id: not a UUID"))?;
        let start = start.map_or_else(|| align(&plan.compiled, SystemTime::now()), to_time);
        let mut window = Window::open(Arc::clone(&plan.compiled), start);
        let boundary = window
            .end()
            .expect("a start a u64 of nanoseconds holds has a boundary a time holds");
        let end = end.map_or(boundary, to_time);
        if end <= start {
            return Err(PyValueError::new_err("end must be after start"));
        }
        if end > boundary {
            return Err(PyValueError::new_err(
                "end is past where the proxy closes the window: the next multiple of the plan's \
                 window_seconds",
            ));
        }
        // Past any sample's body: what the proxy's budget would refuse is the caller's to say.
        let budget = ByteBudget::new(usize::MAX);
        for call in calls {
            let at = call.at.map_or(start, to_time);
            if !(start..end).contains(&at) {
                return Err(PyValueError::new_err(
                    "a request's at must be within the window",
                ));
            }
            let body = match call.body {
                SampleBody::Sent(body) => match keep_whole(body.as_bytes(), &budget) {
                    Ok(kept) => BodyRead::Whole(Arc::new(kept)),
                    Err(why) => BodyRead::Unread(why),
                },
                SampleBody::Unread(name) => BodyRead::Unread(read_unread(&name, call.body_bytes)?),
            };
            let call = ObservedRequest::new(
                call.authority.as_bytes().to_vec(),
                call.method.as_bytes().to_vec(),
                call.path.as_bytes().to_vec(),
                Vec::new(),
                body,
                call.body_bytes,
                &budget,
            );
            window.record_within(&call, at, Budget::new(step_limit));
        }
        let generated_at = generated_at.map_or(end, to_time);
        let document = window
            .close(end)
            .into_document(document_id, generated_at, 0);
        Ok(write_json(&document))
    }

    /// Why a body of `body_bytes` is unread, from its name, as the proxy could find it.
    fn read_unread(name: &str, body_bytes: u64) -> PyResult<Unread> {
        let Some(unread) = Unread::from_name(name) else {
            return Err(PyValueError::new_err(format!(
                "body_unread \"{}\": not a reason a body is unread",
                sanitize(name)
            )));
        };
        // The proxy reads a body of 0 bytes whole, unless it was never sent.
        if body_bytes == 0 && unread != Unread::NotSent {
            return Err(PyValueError::new_err(format!(
                "a body of 0 bytes is never {name}"
            )));
        }
        Ok(unread)
    }

    /// The start of the window of `plan`'s `window_seconds` holding `now`, by `Window::end`'s rule.
    fn align(plan: &Arc<rail_model::capture::CompiledPlan>, now: SystemTime) -> SystemTime {
        let window = Duration::from_secs(u64::from(plan.plan().window_seconds));
        let boundary = Window::open(Arc::clone(plan), now)
            .end()
            .expect("now has a boundary a time holds");
        boundary - window
    }

    fn to_time(nanos: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_nanos(nanos)
    }

    /// The result as JSON text, in the shape the Python dataclasses read.
    #[pyfunction]
    #[pyo3(signature = (bundle, *, endpoint_key, headers, claims, mode, step_limit))]
    fn judge_sample(
        bundle: &CompiledBundle,
        endpoint_key: &str,
        headers: Vec<(String, String)>,
        claims: Option<&str>,
        mode: Option<&str>,
        step_limit: u64,
    ) -> PyResult<String> {
        let mode = match mode {
            None => bundle.mode.judging_mode(),
            Some("observe") => Some(JudgingMode::Observe),
            Some("enforce") => Some(JudgingMode::Enforce),
            Some(other) => {
                return Err(PyValueError::new_err(format!(
                    "mode \"{}\": not observe or enforce",
                    sanitize(other)
                )));
            }
        };
        // An unreadable sample is reported first, whatever the mode.
        let result = match (read_sample(endpoint_key, claims), mode) {
            (Err(problem), _) => SampleResult::UnreadableSample { problem },
            (Ok(_), None) => SampleResult::NotJudged {
                reason: "mode_none",
            },
            (Ok((endpoint, claims)), Some(mode)) => {
                let headers = Headers::from_lines(headers);
                let environment = Environment::for_judging(claims.as_ref(), &endpoint, &headers);
                let mut recorder = Recorder(Vec::new());
                let outcome = judge_traced(
                    &bundle.compiled,
                    &environment,
                    mode,
                    &mut Budget::new(step_limit),
                    &mut recorder,
                );
                SampleResult::Judged {
                    mode,
                    chain: outcome.chain().map(ChainOutcome::from),
                    fallback_denials: outcome.fallback_denials,
                    trace: recorder.0,
                }
            }
        };
        Ok(write_json(&result))
    }

    /// How an `x-rail` value classifies, as JSON text, with the claims when it's valid.
    #[pyfunction]
    #[pyo3(signature = (raw_ticket, *, now_epoch_seconds, keys, issuer, audience))]
    fn read_ticket(
        raw_ticket: Option<&str>,
        now_epoch_seconds: i64,
        keys: HashMap<String, Bound<'_, PyBytes>>,
        issuer: String,
        audience: String,
    ) -> PyResult<String> {
        let keys: HashMap<String, VerifyingKey> = keys
            .into_iter()
            .map(|(kid, key)| {
                let key = <[u8; 32]>::try_from(key.as_bytes())
                    .ok()
                    .and_then(|key| VerifyingKey::from_bytes(&key).ok())
                    .ok_or_else(|| {
                        let kid = sanitize(&kid);
                        PyValueError::new_err(format!("key \"{kid}\": not an Ed25519 public key"))
                    })?;
                Ok((kid, key))
            })
            .collect::<PyResult<_>>()?;
        let config = TicketConfig {
            keys: &keys,
            issuer: Some(&issuer),
            audience: Some(&audience),
        };
        // One header line, or none.
        let state = parse_ticket(raw_ticket, &config, now_epoch_seconds);
        let name = state.name();
        let claims = match state {
            TicketState::Valid(claims) => Some(claims),
            _ => None,
        };
        Ok(write_json(&TicketReading {
            state: name,
            claims,
        }))
    }

    /// Every problem with the condition, for its `use_case` (`gateway_policy` or `capture_plan`),
    /// as JSON text. The schema and the use case are the caller's, so a malformed one raises.
    #[pyfunction]
    #[pyo3(signature = (condition, *, use_case, ticket_claims_schema))]
    fn check_condition(
        condition: &str,
        use_case: &str,
        ticket_claims_schema: &str,
    ) -> PyResult<String> {
        let use_case = match use_case {
            "gateway_policy" => ConditionUse::GatewayPolicy,
            "capture_plan" => ConditionUse::CapturePlan,
            other => {
                let other = sanitize(other);
                return Err(PyValueError::new_err(format!(
                    "use_case \"{other}\": not gateway_policy or capture_plan"
                )));
            }
        };
        let schema = serde_json::from_str(ticket_claims_schema)
            .map_err(|e| e.to_string())
            .and_then(|schema| TicketClaimsSchema::from_value(&schema))
            .map_err(|problem| PyValueError::new_err(format!("ticket claims schema: {problem}")))?;
        Ok(write_json(&rail_model::condition::check_condition(
            condition, use_case, &schema,
        )))
    }

    /// The endpoint, and the claims of a usable ticket, or why the sample can't be read.
    fn read_sample(
        endpoint_key: &str,
        claims: Option<&str>,
    ) -> Result<(Endpoint, Option<Map<String, Value>>), String> {
        let endpoint = match endpoint_key {
            "keyless" => Endpoint::Keyless,
            "unrecognised" => Endpoint::Unrecognised,
            key => Endpoint::Resolved(key.parse().map_err(|_| {
                format!(
                    "endpoint key \"{}\": not <path>#<method>#<call>, keyless or unrecognised",
                    sanitize(key)
                )
            })?),
        };
        let claims = claims
            .map(serde_json::from_str::<Map<String, Value>>)
            .transpose()
            .map_err(|e| format!("claims: {}", sanitize(&e.to_string())))?;
        Ok((endpoint, claims))
    }

    fn write_json(value: &impl Serialize) -> String {
        serde_json::to_string(value).expect("nothing here fails to serialize")
    }

    // The types below are the Python classes' shapes, which flatten Rust's enums into a tag field
    // and optional fields.

    #[derive(Serialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum SampleResult {
        Judged {
            mode: JudgingMode,
            fallback_denials: Vec<FallbackDenial>,
            chain: Option<ChainOutcome>,
            trace: Vec<TraceStep>,
        },
        NotJudged {
            reason: &'static str,
        },
        UnreadableSample {
            problem: String,
        },
    }

    #[derive(Serialize)]
    struct ChainOutcome {
        decision: &'static str,
        policy: Option<Uuid>,
        #[serde(flatten)]
        unanswered: Unanswered,
        alerts: Vec<Uuid>,
    }

    impl From<&rail_model::policy::ChainOutcome> for ChainOutcome {
        fn from(chain: &rail_model::policy::ChainOutcome) -> Self {
            let (decision, policy, unanswered) = match &chain.decision {
                Decision::Allowed => ("allowed", None, Unanswered::default()),
                Decision::Denied(policy) => ("denied", Some(*policy), Unanswered::default()),
                Decision::Refused { policy, refusal } => {
                    let unanswered = match refusal {
                        Refusal::Undecided(why) => build_unanswered(Ok(why)),
                        Refusal::Stopped(stop) => build_unanswered(Err(*stop)),
                    };
                    ("refused", Some(*policy), unanswered)
                }
            };
            Self {
                decision,
                policy,
                unanswered,
                alerts: chain.alerts.clone(),
            }
        }
    }

    #[derive(Serialize)]
    struct TraceStep {
        policy: Uuid,
        resolved: Option<ResolvedValue>,
        // `None` where the evaluation stopped.
        verdict: Option<&'static str>,
        #[serde(flatten)]
        unanswered: Unanswered,
    }

    /// Why a condition gave neither `true` nor `false`: its reason, and where a condition this
    /// reader can't use sits; or the budget its evaluation stopped on.
    #[derive(Default, Serialize)]
    struct Unanswered {
        reason: Option<&'static str>,
        at: Option<Vec<LocationSegment>>,
        stopped: Option<Stop>,
    }

    fn build_unanswered(evaluated: Result<&Undecided, Stop>) -> Unanswered {
        match evaluated {
            Ok(why) => Unanswered {
                reason: Some(why.as_str()),
                at: match why {
                    Undecided::Unusable { at, .. } => Some(at.clone()),
                    Undecided::Ambiguous | Undecided::BodyUnread(_) => None,
                },
                stopped: None,
            },
            Err(stop) => Unanswered {
                stopped: Some(stop),
                ..Unanswered::default()
            },
        }
    }

    /// Owned, since a trace outlives the call's environment.
    #[derive(Serialize)]
    struct ResolvedValue {
        kind: &'static str,
        value: Option<Value>,
        stopped: bool,
    }

    impl From<&Lookup<'_>> for ResolvedValue {
        fn from(lookup: &Lookup) -> Self {
            let (value, stopped) = match lookup {
                Lookup::Null => (None, false),
                // Spelled as a condition compares it: only `request.host`'s `[unparseable]`.
                Lookup::Marker {
                    marker: ValueMarker::RequestLine(marker),
                    ..
                } => {
                    return Self {
                        kind: "string",
                        value: Some(Value::from(marker.as_str())),
                        stopped: false,
                    };
                }
                Lookup::Marker { stopped, .. } => (None, *stopped),
                lookup => (Some(write_value(lookup)), false),
            };
            Self {
                kind: get_kind(lookup),
                value,
                stopped,
            }
        }
    }

    fn get_kind(lookup: &Lookup) -> &'static str {
        match lookup {
            Lookup::Null => "null",
            Lookup::Bool(_) => "bool",
            Lookup::Number(_) => "number",
            Lookup::String(_) => "string",
            Lookup::List(_) => "list",
            Lookup::Object(_) => "object",
            // `ambiguous` and `body_unread` never come from a sample.
            Lookup::Marker { marker, .. } => marker.name(),
        }
    }

    // As JSON, a marker as `{"marker": kind}`; a ticket's value as the ticket holds it, so a
    // number keeps its precision.
    fn write_value(lookup: &Lookup) -> Value {
        match lookup {
            Lookup::Null => Value::Null,
            Lookup::Bool(value) => Value::from(*value),
            Lookup::Number(number) => Value::from(*number),
            Lookup::String(text) => Value::from(text.as_ref()),
            Lookup::List(Items::Values(values)) => Value::Array(values.to_vec()),
            Lookup::List(items) => {
                Value::Array(items.iter().map(|item| write_value(&item)).collect())
            }
            Lookup::Object(fields) => match fields.as_json() {
                Some(fields) => Value::Object(fields.clone()),
                None => match fields.members() {
                    Ok(members) => Value::Object(
                        members
                            .into_iter()
                            .map(|(key, value)| (key.into_owned(), write_value(&value)))
                            .collect(),
                    ),
                    // Never for a sample, whose headers no byte budget holds.
                    Err(stop) => json!({"stopped": stop}),
                },
            },
            // A request's field: its host spelled as a condition compares it.
            Lookup::Marker {
                marker: ValueMarker::RequestLine(marker),
                ..
            } => Value::from(marker.as_str()),
            Lookup::Marker { marker, .. } => json!({"marker": marker.name()}),
        }
    }

    #[derive(Serialize)]
    struct PlanDescription {
        entries_skipped: usize,
    }

    #[derive(Serialize)]
    struct TicketReading {
        state: &'static str,
        claims: Option<Map<String, Value>>,
    }

    struct Recorder(Vec<TraceStep>);

    impl Tracer for Recorder {
        fn record(&mut self, policy: Uuid, evaluation: &Evaluation) {
            let (verdict, unanswered) = match &evaluation.verdict {
                Ok(Verdict::True) => (Some("true"), Unanswered::default()),
                Ok(Verdict::False) => (Some("false"), Unanswered::default()),
                Ok(Verdict::Undecided(why)) => (Some("undecided"), build_unanswered(Ok(why))),
                Err(stop) => (None, build_unanswered(Err(*stop))),
            };
            self.0.push(TraceStep {
                policy,
                resolved: evaluation.resolved.as_ref().map(ResolvedValue::from),
                verdict,
                unanswered,
            });
        }
    }
}
