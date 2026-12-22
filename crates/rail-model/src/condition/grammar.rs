use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use crate::case::FoldedKey;

pub(super) const OPS: [&str; 16] = [
    "is_set",
    "not",
    "any",
    "all",
    "eq",
    "lt",
    "lte",
    "gt",
    "gte",
    "in",
    "contains",
    "not_contains",
    "matches",
    // Old forms, read through their rewrites.
    "existing",
    "not_existing",
    "ne",
];

/// The ops that take a `child` condition in place of an operand.
pub(super) const NODE_OPS: [&str; 3] = ["not", "any", "all"];

/// A policy's or a plan entry's condition. The last two evaluate as `undecided`, reason
/// `unknown_op` or `invalid`, never refusing the bundle or the plan.
#[derive(Debug, PartialEq)]
pub enum Condition {
    Valid(Predicate),
    /// An `op` in it isn't one this reader knows, which a newer Rail Center can publish.
    Unknown(Value),
    /// As sent, since it may not read as a `Value` at all: a number past a double, or deep nesting.
    Invalid(String),
}

impl<'de> Deserialize<'de> for Condition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Kept raw, so what serde_json can't hold fails this condition and not the document.
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        let Ok(value) = serde_json::from_str::<Value>(raw.get()) else {
            return Ok(Self::Invalid(raw.get().to_string()));
        };
        Ok(read_condition(value, raw.get()))
    }
}

// Either spelling of its path; which paths a use reads is checked when compiling.
fn read_condition(value: Value, raw: &str) -> Condition {
    // Not only for `op`: a positional array would otherwise read as an `Op`.
    if !value["op"].is_string() {
        return Condition::Invalid(raw.to_string());
    }
    // Whatever the rest holds, as a newer reader may read it otherwise.
    if holds_unknown_op(&list_levels(&value)) {
        return Condition::Unknown(value);
    }
    let path = value.get("path").and_then(Path::read);
    match (path, read_test(&list_levels(&value))) {
        (Some(path), Some(test)) => Condition::Valid(Predicate { path, test }),
        _ => Condition::Invalid(raw.to_string()),
    }
}

/// A condition and each child below it, from its top: a node's `child` is followed where it's an
/// object.
pub(super) fn list_levels(condition: &Value) -> Vec<&Value> {
    let mut levels = vec![condition];
    let mut level = condition;
    while level["op"]
        .as_str()
        .is_some_and(|op| NODE_OPS.contains(&op))
        && let Some(child) = level.get("child").filter(|child| child.is_object())
    {
        levels.push(child);
        level = child;
    }
    levels
}

/// Whether an op at any of `levels` is one this reader doesn't know.
pub(super) fn holds_unknown_op(levels: &[&Value]) -> bool {
    levels
        .iter()
        .any(|level| level["op"].as_str().is_some_and(|op| !OPS.contains(&op)))
}

/// Whether a level below the top holds a `path`: a child reads its node's value, never a path of
/// its own.
pub(super) fn holds_child_path(depth: usize, level: &Value) -> bool {
    depth > 0 && level.get("path").is_some()
}

// The test `levels` make, from the last up; `None` where the last is a node, so without a child, a
// child holds a `path`, or a level isn't one this reader reads.
fn read_test(levels: &[&Value]) -> Option<Test> {
    let (last, nodes) = levels.split_last()?;
    if (levels.iter().enumerate()).any(|(depth, level)| holds_child_path(depth, level)) {
        return None;
    }
    let mut test = read_level_test(last)?;
    for node in nodes.iter().rev() {
        let child = Box::new(test);
        test = match node["op"].as_str()? {
            "not" => Test::Not(child),
            "any" => Test::Any(child),
            "all" => Test::All(child),
            _ => return None,
        };
    }
    Some(test)
}

/// A level's own test, its old forms rewritten; `None` for a node, whose test needs its child, or
/// where its op or operand doesn't read.
pub(super) fn read_level_test(level: &Value) -> Option<Test> {
    Some(match level["op"].as_str()? {
        "is_set" | "existing" => Test::IsSet,
        "not_existing" => Test::Not(Box::new(Test::IsSet)),
        "ne" => {
            let value = Scalar::deserialize(level.get("value")?).ok()?;
            let eq = Test::Compare(Op::Eq { value });
            Test::Any(Box::new(Test::Not(Box::new(eq))))
        }
        op if NODE_OPS.contains(&op) => return None,
        _ => Test::Compare(Op::deserialize(level).ok()?),
    })
}

/// `{path, op, …}`: what the path resolves to, tested.
#[derive(Clone, Debug, PartialEq)]
pub struct Predicate {
    pub path: Path,
    pub test: Test,
}

/// What a condition tests its value with: a comparing op, or a node taking a child test.
#[derive(Clone, Debug, PartialEq)]
pub enum Test {
    Compare(Op),
    /// Whether the path reached its last step, to something but `null`; `undecided` where it
    /// stopped before.
    IsSet,
    /// The child on the same value, `true` and `false` swapped; `undecided` on a path stopped
    /// before its end.
    Not(Box<Test>),
    /// The child on each item, combined by or; a value that isn't a list is a list of one.
    /// `false` on absent or `null`, `undecided` on a stopped path, before any item.
    Any(Box<Test>),
    /// The child on each item, combined by and; a value that isn't a list is a list of one.
    /// `false` on absent or `null`, `undecided` on a stopped path, before any item.
    All(Box<Test>),
}

impl Test {
    /// Its comparing op, where it's one at the top, under no node.
    pub(crate) fn read_top_compared(&self) -> Option<&Op> {
        match self {
            Self::Compare(op) => Some(op),
            _ => None,
        }
    }

    /// The string an `eq` at the top, under no node, takes.
    pub(crate) fn read_top_eq_text(&self) -> Option<&str> {
        match self.read_top_compared()? {
            Op::Eq {
                value: Scalar::String(text),
            } => Some(text),
            _ => None,
        }
    }

    /// The comparing op it ends on, below any nodes, if it ends on one.
    pub(super) fn read_innermost_compared(&self) -> Option<&Op> {
        match self {
            Self::Compare(op) => Some(op),
            Self::IsSet => None,
            Self::Not(child) | Self::Any(child) | Self::All(child) => {
                child.read_innermost_compared()
            }
        }
    }
}

/// A comparing op and the `value` it takes, tagged on `op`; compiled as read.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Eq {
        value: Scalar,
    },
    Lt {
        value: f64,
    },
    Lte {
        value: f64,
    },
    Gt {
        value: f64,
    },
    Gte {
        value: f64,
    },
    In {
        /// Only the operand's strings and numbers: anything else is a member of nothing.
        #[serde(deserialize_with = "read_scalars")]
        value: Vec<Scalar>,
    },
    /// Holds only on a list.
    Contains {
        value: Scalar,
    },
    /// Holds only on a list.
    NotContains {
        value: Scalar,
    },
    /// A whole-string pattern where `*` is the only metacharacter.
    Matches {
        value: String,
    },
}

// Any JSON list; `In` keeps only its scalars.
fn read_scalars<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Scalar>, D::Error> {
    let items = Vec::<Value>::deserialize(deserializer)?;
    Ok(items
        .into_iter()
        .filter_map(|item| Scalar::deserialize(item).ok())
        .collect())
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Scalar {
    Number(f64),
    String(String),
}

/// What a condition, a context key or a measure reads: a source, then steps into it. Spelled as a
/// dotted string, `<source>.<field>.<field>`, every step a field; or as a list,
/// `["<source>", <step>, ...]`, a number step an index, an object a transform. Which paths a
/// condition reads is checked for its use case when compiling; a record's, when its plan is read.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    pub source: Source,
    /// Past the source and, under `request`, its field's fixed part.
    pub steps: Vec<Step>,
}

/// Where a path starts: the ticket, or one of the request's fields with its fixed part.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Ticket,
    Request(RequestField),
}

impl Path {
    /// From either spelling; `None` for any other value, or a path this reader doesn't know.
    pub(crate) fn read(spelled: &Value) -> Option<Self> {
        match spelled {
            Value::String(text) => {
                Self::from_steps(&text.split('.').map(Value::from).collect::<Vec<_>>())
            }
            Value::Array(steps) => Self::from_steps(steps),
            _ => None,
        }
    }

    /// From a list's steps; `None` for a source, a field or a step this reader doesn't know.
    pub(crate) fn from_steps(steps: &[Value]) -> Option<Self> {
        let (source, steps) = steps.split_first()?;
        let (source, steps) = match source.as_str()? {
            "ticket" => (Source::Ticket, steps),
            "request" => {
                let (field, steps) = RequestField::parse(steps)?;
                (Source::Request(field), steps)
            }
            _ => return None,
        };
        // A lookup then folds only what's sent.
        let folds = matches!(source, Source::Request(_));
        let steps: Vec<Step> = steps
            .iter()
            .map(|step| Step::read(step, folds))
            .collect::<Option<_>>()?;
        let takes_steps = match &source {
            Source::Ticket | Source::Request(RequestField::Body) => true,
            Source::Request(RequestField::Whole | RequestField::Headers) => steps.is_empty(),
            // A field holding a string, or a header's or a parameter's values: past its fixed
            // part, only a transform follows.
            Source::Request(_) => matches!(steps.first(), None | Some(Step::Transform(_))),
        };
        takes_steps.then_some(Self { source, steps })
    }

    /// The request's field it reads with no step past it, if it's one.
    pub(crate) fn request_field(&self) -> Option<&RequestField> {
        match (&self.source, self.steps.as_slice()) {
            (Source::Request(field), []) => Some(field),
            _ => None,
        }
    }
}

impl From<RequestField> for Path {
    fn from(field: RequestField) -> Self {
        Self {
            source: Source::Request(field),
            steps: Vec::new(),
        }
    }
}

/// What a condition is read for, which decides the paths it may read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionUse {
    /// A bundle's policy.
    GatewayPolicy,
    /// A capture plan entry's match.
    CapturePlan,
}

impl ConditionUse {
    /// The sources its paths are under.
    pub(crate) fn sources(self) -> &'static [&'static str] {
        match self {
            Self::GatewayPolicy => &["ticket", "request"],
            Self::CapturePlan => &["request"],
        }
    }

    pub(crate) fn reads(self, path: &Path) -> bool {
        match self {
            Self::GatewayPolicy => matches!(
                path.source,
                Source::Ticket
                    | Source::Request(
                        RequestField::Whole
                            | RequestField::EndpointKey
                            | RequestField::Headers
                            | RequestField::Header(_)
                            | RequestField::Host
                    )
            ),
            Self::CapturePlan => matches!(
                path.source,
                Source::Request(
                    RequestField::Body
                        | RequestField::Host
                        | RequestField::Method
                        | RequestField::Path(None)
                        | RequestField::RedactedPath(None)
                        | RequestField::McpMethod
                        | RequestField::McpTool
                )
            ),
        }
    }
}

/// A field of the request, with its fixed part: what a path reads under `request` before its
/// steps.
#[derive(Clone, Debug, PartialEq)]
pub enum RequestField {
    Whole,
    EndpointKey,
    Headers,
    /// By its name, held folded.
    Header(FoldedKey),
    Host,
    Method,
    /// Up to its first `?`, normalised (`/` if empty); or one of its segments, from 0:
    /// `["request", "path", <n>]`. Ambiguous or a marker where servers may read it differently.
    Path(Option<usize>),
    /// The path redacted, or one of its segments, from 0: `["request", "redacted_path", <n>]`; a
    /// segment that looked like a secret reads `[redacted]`.
    RedactedPath(Option<usize>),
    /// A query parameter's values, or one of them from 0, by its name held folded:
    /// `["request", "query", "<name>", <n>]`.
    Query {
        name: FoldedKey,
        index: Option<usize>,
    },
    McpMethod,
    McpTool,
    Body,
}

/// The `host` header's name.
pub(super) static HOST_HEADER: FoldedKey = FoldedKey::from_folded("host");

impl RequestField {
    /// Whether it's read from the body, which a reader may hold only once the request is whole.
    pub(crate) fn reads_the_body(&self) -> bool {
        matches!(self, Self::Body | Self::McpMethod | Self::McpTool)
    }

    /// From the steps past `request`, with the steps past its fixed part; `None` for any field
    /// this reader doesn't know. Its names match exactly: they're the language's, not the client's.
    fn parse(steps: &[Value]) -> Option<(Self, &[Value])> {
        Some(match steps {
            [] => (Self::Whole, steps),
            [field, rest @ ..] if field == "body" => (Self::Body, rest),
            [field, rest @ ..] if field == "path" => {
                let (index, rest) = read_optional_index(rest);
                (Self::Path(index), rest)
            }
            [field, rest @ ..] if field == "redacted_path" => {
                let (index, rest) = read_optional_index(rest);
                (Self::RedactedPath(index), rest)
            }
            [field, Value::String(name), rest @ ..] if field == "query" && !name.is_empty() => {
                let (index, rest) = read_optional_index(rest);
                let name = FoldedKey::new(name);
                (Self::Query { name, index }, rest)
            }
            // One host however it's named, so a rule on it can't be escaped by its spelling.
            [field, Value::String(header), rest @ ..] if field == "headers" => {
                let header = FoldedKey::new(header);
                if header == HOST_HEADER {
                    (Self::Host, rest)
                } else {
                    (Self::Header(header), rest)
                }
            }
            [field, Value::String(name), rest @ ..] if field == "mcp" => match name.as_str() {
                "method" => (Self::McpMethod, rest),
                "tool" => (Self::McpTool, rest),
                _ => return None,
            },
            [field, rest @ ..] => {
                let field = match field.as_str()? {
                    "endpoint_key" => Self::EndpointKey,
                    "headers" => Self::Headers,
                    "host" => Self::Host,
                    "method" => Self::Method,
                    _ => return None,
                };
                (field, rest)
            }
        })
    }
}

// An index first in `steps`, as a field's fixed part takes one, and the steps past it.
fn read_optional_index(steps: &[Value]) -> (Option<usize>, &[Value]) {
    if let [first, rest @ ..] = steps
        && let Some(index) = read_index(first)
    {
        return (Some(index), rest);
    }
    (None, steps)
}

/// A step into a value: a field on an object, an index on a list from 0, or a transform. `Field`
/// belongs under `request`, `Claim` under `ticket`; a step under the other source reads as absent.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// A key under `request`, the client's to spell: held folded, matched without letter case.
    Field(FoldedKey),
    /// A key under `ticket`, its issuer's: held as written, matched exactly.
    Claim(String),
    Index(usize),
    Transform(Transform),
}

impl Step {
    fn read(step: &Value, folds: bool) -> Option<Self> {
        match step {
            Value::String(key) if folds => Some(Self::Field(FoldedKey::new(key))),
            Value::String(key) => Some(Self::Claim(key.clone())),
            Value::Object(fields) => Transform::read(fields).map(Self::Transform),
            index => read_index(index).map(Self::Index),
        }
    }
}

/// What turns a value into a new one, its argument a non-empty string.
#[derive(Clone, Debug, PartialEq)]
pub enum Transform {
    /// A string, or each string of a list, into its parts, each trimmed of Unicode whitespace.
    Split { on: String },
    /// A string, or a list's strings, into one string.
    Join { with: String },
}

impl Transform {
    /// `{"op": "split", "on": <string>}` or `{"op": "join", "with": <string>}`, and no other key.
    fn read(fields: &Map<String, Value>) -> Option<Self> {
        if fields.len() != 2 {
            return None;
        }
        let argument = |name: &str| match fields.get(name)? {
            Value::String(argument) if !argument.is_empty() => Some(argument.clone()),
            _ => None,
        };
        match fields.get("op")?.as_str()? {
            "split" => argument("on").map(|on| Self::Split { on }),
            "join" => argument("with").map(|with| Self::Join { with }),
            _ => None,
        }
    }
}

// A whole number from 0, as a list spells an index.
fn read_index(step: &Value) -> Option<usize> {
    usize::try_from(step.as_u64()?).ok()
}
