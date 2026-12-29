//! A capture plan as Rail Center serves it, read as a policy bundle is: its shape, then what the
//! capture plan contract adds to it. Its values are as Rail Center writes them.

use std::collections::HashSet;
use std::fmt;
use std::ops::RangeInclusive;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::held::NotApplied;
use crate::agent::AgentId;
use crate::condition::{Condition, Path, RequestField, Source, Step};
use crate::json::{parse_object, read_objects};
use crate::redaction::REDACTION_VERSION;
use crate::sanitize::sanitize;
use crate::schema_version::{SchemaVersion, read_other_major};

// The one `schema_version` major read: any minor of it is.
const SCHEMA_MAJOR: u32 = 1;

// The proxy's ceilings on what Rail Center may ask it to hold; the schema has only minimums.
const WINDOW_SECONDS: RangeInclusive<u32> = 60..=86_400;
const MAX_GROUPS_PER_WINDOW: u32 = 100_000;
const MAX_STEPS_PER_WINDOW: u32 = 1_000_000;
const MAX_UNSENT_WINDOWS: u32 = 1_000;

const MAX_ENDPOINT_ID_CHARS: usize = 64;
const MAX_NAME_CHARS: usize = 32;
// How many names an `unlisted_key` compares with.
const LISTED_NAMES: RangeInclusive<usize> = 1..=200;

// The id of the record counting, past the group ceiling, the calls that would open a new
// catch-all group; no record of the plan's may take it.
pub(super) const OVERFLOW_ID: &str = "overflow";

/// The body of Rail Center's `GET /v1/capture-plan`.
#[derive(Debug, Deserialize)]
pub struct Plan {
    pub schema_version: SchemaVersion,
    /// Changes with every field but itself and `generated_at`. It orders nothing.
    pub content_hash: String,
    // `generated_at` goes here: nothing reads it, and it needs a date type.
    pub agent: AgentId,
    pub plan_version: u64,
    /// The `REDACTION_VERSION` its paths were redacted with.
    pub redaction_version: u64,
    pub window_seconds: u32,
    pub budget: PlanBudget,
    /// Tried in this order, each read only from an object.
    #[serde(deserialize_with = "read_objects")]
    pub entries: Vec<Entry>,
    pub catch_all: CatchAll,
}

#[derive(Debug, Deserialize)]
pub struct PlanBudget {
    pub max_groups_per_window: u32,
    pub max_steps_per_window: u32,
    pub on_max_groups: OnMaxGroups,
    pub max_unsent_windows: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnMaxGroups {
    CoarsenToCatchAll,
}

#[derive(Debug, Deserialize)]
pub struct Entry {
    pub id: String,
    /// Rail Center's id for the endpoint, checked, never acted on.
    pub endpoint_id: Option<String>,
    /// Read as written, checked when compiled, so one that fails is `undecided`, not a refused
    /// plan.
    #[serde(rename = "match")]
    pub conditions: Vec<Condition>,
    pub record: Record,
}

/// What a call's record holds, an entry's or the catch-all's alike.
#[derive(Debug, Deserialize)]
pub struct Record {
    pub context_keys: Vec<ContextKey>,
    pub measures: Vec<Measure>,
}

/// How every call no entry takes is counted.
#[derive(Debug, Deserialize)]
pub struct CatchAll {
    /// Rail Center's id for the record, unique among the plan's records.
    pub id: String,
    pub record: Record,
}

/// A value a record groups its calls by: what its function keeps of what its path finds.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(try_from = "RawFields")]
pub struct ContextKey {
    pub name: String,
    pub path: Path,
    /// What the value is, copied into its records' `field_types` where given, never interpreted.
    pub field_type: Option<String>,
    pub function: KeyFunction,
    /// The names `unlisted_key` passes over; empty for any other function.
    pub listed: Vec<String>,
}

/// What its function makes of the values its paths find, added up over the paths and the calls.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(try_from = "RawFields")]
pub struct Measure {
    pub name: String,
    pub function: MeasureFunction,
    pub paths: Vec<Path>,
}

// A measure's `type`: how its numbers add up.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Combine {
    Sum,
}

/// What a context key keeps of what its path finds; but for `IsSet` and `UnlistedKey`, of the text
/// found: a string, or a body's number or bool as written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyFunction {
    /// The text, within the bounds on what leaves.
    None,
    /// The SHA-256 of the text as found, never the text.
    Sha256,
    /// The text's hash under the proxy's own key, never the text.
    KeyedHash,
    /// `true` for a value other than `null`, `false` for none, never the value; an empty header is
    /// none.
    IsSet,
    /// Of an object, the first key, in code-point order, that the context key's `listed` doesn't
    /// hold, never its value; `null` for none.
    UnlistedKey,
    /// Whether the text, as SQL, reads or writes, never the text.
    SqlKind,
}

impl KeyFunction {
    /// Whether it may read a header, which can hold a credential: only a function that keeps
    /// neither the value nor a plain hash of it. Where the proxy has a key, a keyed hash can't be
    /// guessed at without it.
    fn reads_headers(self) -> bool {
        match self {
            Self::None | Self::Sha256 | Self::UnlistedKey | Self::SqlKind => false,
            Self::KeyedHash | Self::IsSet => true,
        }
    }
}

// Headers no hash is kept of: each holds credentials only, or several values in one, so its hash
// tells nothing a rule reads.
const UNHASHED_HEADERS: [&str; 2] = ["cookie", "proxy-authorization"];

/// What a call adds to a measure, from the values its paths find.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasureFunction {
    /// The bytes the values take, as the call sends them.
    #[serde(rename = "size")]
    SizeInBytes,
    /// 1 for a value other than `null`, 0 for none; over `["request"]`, always 1.
    IsSet,
}

/// Why a plan can't be used. It is refused whole.
#[derive(Debug)]
pub struct InvalidPlan(String);

impl fmt::Display for InvalidPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid capture plan: {}", self.0)
    }
}

impl std::error::Error for InvalidPlan {}

/// Why the proxy doesn't apply a plan, in the order it's checked.
#[derive(Debug)]
pub enum UnacceptedPlan {
    /// Its `schema_version` as written, of another major: refused for its version, before what it
    /// holds.
    OtherMajor(String),
    Invalid(InvalidPlan),
    /// Its `redaction_version`: its paths were redacted by another rule than this reader's.
    OtherRedaction(u64),
}

impl UnacceptedPlan {
    /// Why the plan of `content_hash` isn't applied, as a document's `status` names it.
    pub fn not_applied(&self, content_hash: String) -> NotApplied {
        match self {
            Self::OtherMajor(_) => NotApplied::PlanUnknown(content_hash),
            Self::Invalid(_) => NotApplied::PlanInvalid(content_hash),
            Self::OtherRedaction(_) => NotApplied::RedactionMismatch(content_hash),
        }
    }
}

impl fmt::Display for UnacceptedPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OtherMajor(declared) => write!(
                f,
                "schema_version {declared} is a plan shape this proxy doesn't read; it reads \
                 {SCHEMA_MAJOR}.x"
            ),
            Self::Invalid(invalid) => invalid.fmt(f),
            Self::OtherRedaction(version) => write!(
                f,
                "redaction_version {version}: its paths were redacted by another version of the \
                 redaction rule than this proxy's {REDACTION_VERSION}"
            ),
        }
    }
}

impl std::error::Error for UnacceptedPlan {}

/// Reads a plan as the proxy applies it: its `schema_version`'s major, then its shape (the plan and
/// each entry only from an object) and the proxy's ceilings (`InvalidPlan`), then its
/// `redaction_version`. Its `content_hash`'s form and its agent are the caller's to check.
pub fn accept_plan(json: &str) -> Result<Plan, UnacceptedPlan> {
    if let Some(declared) = read_other_major(json, SCHEMA_MAJOR) {
        return Err(UnacceptedPlan::OtherMajor(declared));
    }
    let plan = parse_plan(json).map_err(UnacceptedPlan::Invalid)?;
    // Last, so a mismatch describes only a plan the proxy would otherwise apply.
    if plan.redaction_version != REDACTION_VERSION {
        return Err(UnacceptedPlan::OtherRedaction(plan.redaction_version));
    }
    Ok(plan)
}

/// Reads a plan and checks it against the capture plan contract and the proxy's ceilings;
/// `accept_plan` adds its `schema_version`'s major and its `redaction_version`.
pub(crate) fn parse_plan(json: &str) -> Result<Plan, InvalidPlan> {
    let refuse = |why: &str| InvalidPlan(sanitize(why).to_string());
    let plan: Plan = parse_object(json).map_err(|error| refuse(&error.to_string()))?;
    check_against_reference(&plan).map_err(|why| refuse(&why))?;
    Ok(plan)
}

fn check_against_reference(plan: &Plan) -> Result<(), String> {
    if plan.plan_version == 0 || plan.redaction_version == 0 {
        return Err("plan_version and redaction_version are from 1".to_owned());
    }
    if !WINDOW_SECONDS.contains(&plan.window_seconds) {
        return Err(format!(
            "window_seconds is outside {} to {}",
            WINDOW_SECONDS.start(),
            WINDOW_SECONDS.end()
        ));
    }
    check_budget(&plan.budget)?;
    // The catch-all's and the overflow record's among them, so a record's id names one record
    // whatever it's written as.
    let entries = plan.entries.iter().map(|entry| entry.id.as_str());
    let ids: Vec<&str> = entries
        .chain([plan.catch_all.id.as_str(), OVERFLOW_ID])
        .collect();
    if ids.contains(&"") {
        return Err("a record's id is empty".to_owned());
    }
    unique("record", ids.into_iter())?;
    for entry in &plan.entries {
        check_entry(entry).map_err(|why| format!("entry {}: {why}", entry.id))?;
    }
    check_record(&plan.catch_all.record).map_err(|why| format!("catch_all: {why}"))
}

fn check_budget(budget: &PlanBudget) -> Result<(), String> {
    let groups = budget.max_groups_per_window;
    if !(1..=MAX_GROUPS_PER_WINDOW).contains(&groups) {
        return Err(format!(
            "max_groups_per_window is outside 1 to {MAX_GROUPS_PER_WINDOW}"
        ));
    }
    // Fewer steps than groups would always bind first; none is asking for no order.
    let steps = budget.max_steps_per_window;
    if steps != 0 && !(groups..=MAX_STEPS_PER_WINDOW).contains(&steps) {
        return Err(format!(
            "max_steps_per_window is neither 0 nor max_groups_per_window to {MAX_STEPS_PER_WINDOW}"
        ));
    }
    if budget.max_unsent_windows > MAX_UNSENT_WINDOWS {
        return Err(format!("max_unsent_windows is above {MAX_UNSENT_WINDOWS}"));
    }
    Ok(())
}

fn check_entry(entry: &Entry) -> Result<(), String> {
    if let Some(endpoint_id) = &entry.endpoint_id
        && !(1..=MAX_ENDPOINT_ID_CHARS).contains(&endpoint_id.chars().count())
    {
        return Err(format!(
            "its endpoint_id isn't 1 to {MAX_ENDPOINT_ID_CHARS} characters"
        ));
    }
    if entry.conditions.is_empty() {
        return Err("its match is empty".to_owned());
    }
    check_record(&entry.record)
}

fn check_record(record: &Record) -> Result<(), String> {
    let keys = record.context_keys.iter().map(|key| key.name.as_str());
    unique("context key", keys)?;
    let measures = record.measures.iter().map(|measure| measure.name.as_str());
    unique("measure", measures)
}

fn unique<'a>(what: &str, names: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut seen = HashSet::new();
    for name in names {
        if !seen.insert(name) {
            return Err(format!("{what} {name} appears twice"));
        }
    }
    Ok(())
}

// What a key or a measure may hold; any other field is passed over unread.
#[derive(Deserialize)]
struct RawFields {
    name: Option<Value>,
    path: Option<Value>,
    field_type: Option<Value>,
    #[serde(rename = "type")]
    combine: Option<Value>,
    function: Option<Value>,
    listed: Option<Value>,
    paths: Option<Value>,
}

// A key's fields, its name and path required; `function` is `none` where not given, and `listed` is
// read for `unlisted_key` alone, which requires it.
impl TryFrom<RawFields> for ContextKey {
    type Error = String;

    fn try_from(fields: RawFields) -> Result<Self, String> {
        let name = read_name(fields.name, "context key")?;
        let at = format!("context key {name}");
        let path = present(fields.path, "path", &at)?;
        let field_type = match fields.field_type {
            None => None,
            Some(Value::String(field_type)) if is_name(&field_type) => Some(field_type),
            Some(_) => return Err(format!("{at}: its field_type isn't a name")),
        };
        let function = match fields.function {
            Some(function) => read_listed(function)
                .ok_or_else(|| format!("{at}: its function is none this proxy knows"))?,
            None => KeyFunction::None,
        };
        let listed = if function == KeyFunction::UnlistedKey {
            read_listed_names(fields.listed).ok_or_else(|| {
                format!(
                    "{at}: its listed isn't {} to {} names",
                    LISTED_NAMES.start(),
                    LISTED_NAMES.end()
                )
            })?
        } else {
            Vec::new()
        };
        Ok(Self {
            path: read_key_path(&path, function).map_err(|why| format!("{at}: {why}"))?,
            name,
            field_type,
            function,
            listed,
        })
    }
}

// A measure's fields, each required.
impl TryFrom<RawFields> for Measure {
    type Error = String;

    fn try_from(fields: RawFields) -> Result<Self, String> {
        let name = read_name(fields.name, "measure")?;
        let at = format!("measure {name}");
        let combine = present(fields.combine, "type", &at)?;
        let function = present(fields.function, "function", &at)?;
        let paths = present(fields.paths, "paths", &at)?;
        let unlisted = |field: &str| format!("{at}: its {field} is none the reference lists");
        let Combine::Sum = read_listed(combine).ok_or_else(|| unlisted("type"))?;
        let function: MeasureFunction =
            read_listed(function).ok_or_else(|| unlisted("function"))?;
        let paths = match paths {
            Value::Array(paths) if !paths.is_empty() => paths,
            _ => return Err(format!("{at}: its paths aren't a list of one or more")),
        };
        let paths = paths
            .iter()
            .map(|steps| {
                // Not a record path: always there, so is_set over it counts the calls.
                if function == MeasureFunction::IsSet
                    && let Some(whole) = steps.as_array().and_then(|steps| Path::from_steps(steps))
                    && whole.request_field() == Some(&RequestField::Whole)
                {
                    Ok(whole)
                } else {
                    read_record_path(steps)
                }
            })
            .collect::<Result<_, _>>()
            .map_err(|why| format!("{at}: {why}"))?;
        Ok(Self {
            name,
            function,
            paths,
        })
    }
}

// A name Rail Center gives a key or a measure.
fn read_name(name: Option<Value>, what: &str) -> Result<String, String> {
    let Some(Value::String(name)) = name else {
        return Err(format!("a {what} with no name that's a string"));
    };
    if is_name(&name) {
        Ok(name)
    } else {
        Err(format!(
            "{what} {name}: its name isn't lowercase letters, digits and _, from a letter, up to {MAX_NAME_CHARS}"
        ))
    }
}

// A value from a closed list, as its name: serde would read a one-key object as one too.
fn read_listed<T: DeserializeOwned>(value: Value) -> Option<T> {
    match value {
        Value::String(_) => T::deserialize(value).ok(),
        _ => None,
    }
}

// The names an API's spec lists, whatever they look like.
fn read_listed_names(listed: Option<Value>) -> Option<Vec<String>> {
    let Some(Value::Array(names)) = listed else {
        return None;
    };
    if !LISTED_NAMES.contains(&names.len()) {
        return None;
    }
    names
        .into_iter()
        .map(|name| match name {
            Value::String(name) => Some(name),
            _ => None,
        })
        .collect()
}

fn present(field: Option<Value>, name: &str, at: &str) -> Result<Value, String> {
    field.ok_or_else(|| format!("{at}: no {name}"))
}

fn is_name(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && text.len() <= MAX_NAME_CHARS
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

// What a record may read of a call: its host, its method, the MCP tool it names, its body, its
// query or a path segment.
fn is_record_path(path: &Path) -> bool {
    matches!(
        path.source,
        Source::Request(
            RequestField::Host
                | RequestField::Method
                | RequestField::McpTool
                | RequestField::Body
                | RequestField::Path(Some(_))
                | RequestField::RedactedPath(Some(_))
                | RequestField::Query { .. }
        )
    )
}

// What a context key of `function` may read: what a record may, or one header, by its lower-case
// name with no step past it, where the function may.
fn read_key_path(steps: &Value, function: KeyFunction) -> Result<Path, String> {
    let path = steps.as_array().and_then(|steps| Path::from_steps(steps));
    let Some(Path {
        source: Source::Request(RequestField::Header(name)),
        steps: past_name,
    }) = path
    else {
        return read_record_path(steps);
    };
    // As written, since the path holds it folded.
    let written = steps[2].as_str().unwrap_or_default();
    let refusal = if !function.reads_headers() {
        "a header, which only keyed_hash and is_set read"
    } else if name.as_str().is_empty() {
        "a header with an empty name"
    } else if written.bytes().any(|byte| byte.is_ascii_uppercase()) {
        "a header whose name isn't in lower case"
    } else if !past_name.is_empty() {
        "a step past a header's name"
    } else if function == KeyFunction::KeyedHash && UNHASHED_HEADERS.contains(&name.as_str()) {
        "a header keyed_hash doesn't read"
    } else {
        return Ok(Path::from(RequestField::Header(name)));
    };
    Err(refusal.to_owned())
}

pub(crate) fn read_record_path(steps: &Value) -> Result<Path, String> {
    let path = steps
        .as_array()
        .and_then(|steps| Path::from_steps(steps))
        .filter(is_record_path)
        .ok_or("a path a record doesn't read")?;
    if path
        .steps
        .iter()
        .any(|step| matches!(step, Step::Field(key) if key.as_str().is_empty()))
    {
        return Err("a path with an empty key".to_owned());
    }
    Ok(path)
}
