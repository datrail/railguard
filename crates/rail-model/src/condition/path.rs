//! A path resolved in an environment: its source, then each step into it.

use super::budget::{Budget, Refusal};
use super::environment::Environment;
use super::grammar::{BodyStep, Path, RequestPath};
use super::request_fields::{read_body, read_request_field, read_segment};
use super::value::{
    Fields, Items, Lookup, Resolved, ValueMarker, View, read_member, read_node, read_value,
};

/// One step of a path: a field on an object, an index on a list.
#[derive(Clone, Copy)]
enum Step<'s> {
    Key(&'s str),
    Index(usize),
}

/// What `path` resolves to.
pub(crate) fn resolve_path<'a>(
    path: &Path,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<Resolved<'a>, Refusal> {
    match path {
        Path::Ticket(path) => {
            let Some(claims) = environment.ticket else {
                return Ok((Lookup::ABSENT, None));
            };
            let steps = path.0.iter().map(|key| Step::Key(key));
            walk(
                (Lookup::Object(Fields(View::Ticket(claims))), None),
                steps,
                budget,
            )
        }
        Path::Request(path) => resolve_request(path, environment, budget),
    }
}

/// Each step from `found`: a field on an object, an index on a list. Nothing there below a value
/// holding nothing inside; a step it can't take stops the path at a marker.
fn walk<'a, 's>(
    mut found: Resolved<'a>,
    steps: impl IntoIterator<Item = Step<'s>>,
    budget: &mut Budget,
) -> Result<Resolved<'a>, Refusal> {
    for step in steps {
        found = match (found.0, step) {
            (
                Lookup::Null
                | Lookup::Bool(_)
                | Lookup::Number(_)
                | Lookup::String(_)
                | Lookup::Marker {
                    marker: ValueMarker::Absent,
                    ..
                },
                _,
            ) => return Ok((Lookup::ABSENT, None)),
            (Lookup::Marker { marker, .. }, _) => return Ok((Lookup::stop(marker), None)),
            (Lookup::Object(_), Step::Index(_)) | (Lookup::List(_), Step::Key(_)) => {
                return Ok((Lookup::stop(ValueMarker::TypeMismatch), None));
            }
            // Every member read, for a key repeated past the first.
            (Lookup::Object(Fields(View::Body(node))), Step::Key(key)) => {
                budget.charge(node.members().count() as u64)?;
                read_member(node.get(key))
            }
            (Lookup::Object(fields), Step::Key(key)) => (fields.get(key), None),
            // One step for each item it passes.
            (Lookup::List(Items::Body(node)), Step::Index(index)) => {
                let mut passed = 0;
                let item = node.items().inspect(|_| passed += 1).nth(index);
                budget.charge(passed)?;
                item.map_or((Lookup::ABSENT, None), |item| (read_node(item), Some(item)))
            }
            (Lookup::List(Items::Values(values)), Step::Index(index)) => {
                (values.get(index).map_or(Lookup::ABSENT, read_value), None)
            }
        };
    }
    Ok(found)
}

// A field of the request, then the steps its path takes into it.
fn resolve_request<'a>(
    path: &RequestPath,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<Resolved<'a>, Refusal> {
    let field = |name| Ok((read_request_field(environment, name)?, None));
    let (found, step) = match path {
        // Refused as a path to its headers is.
        RequestPath::Whole => {
            environment.headers().ok_or(Refusal::PastBudget)?;
            let request = Fields(View::Request(environment.without_ticket()));
            ((Lookup::Object(request), None), None)
        }
        RequestPath::EndpointKey => (field("endpoint_key")?, None),
        RequestPath::Headers => (field("headers")?, None),
        RequestPath::Header(name) => (field("headers")?, Some(Step::Key(name))),
        RequestPath::Host => (field("host")?, None),
        RequestPath::Method => (field("method")?, None),
        RequestPath::Path(None) => (field("path")?, None),
        RequestPath::RedactedPath(None) => (field("redacted_path")?, None),
        RequestPath::Path(Some(index)) => {
            let segment = environment.request_line().map_or(Lookup::ABSENT, |line| {
                read_segment(line.path(), line.path_segment(*index))
            });
            ((segment, None), None)
        }
        RequestPath::RedactedPath(Some(index)) => {
            let segment = environment.request_line().map_or(Lookup::ABSENT, |line| {
                read_segment(line.redacted_path(), line.redacted_path_segment(*index))
            });
            ((segment, None), None)
        }
        // One of the parameter's values, however many it was sent with.
        RequestPath::Query {
            name,
            index: Some(index),
        } => match field("query")? {
            (Lookup::Object(Fields(View::Query(query))), _) => {
                let value = query.get(name).and_then(|values| values.get(*index));
                ((value.map_or(Lookup::ABSENT, read_value), None), None)
            }
            query => (query, Some(Step::Key(name))),
        },
        RequestPath::Query { name, index: None } => (field("query")?, Some(Step::Key(name))),
        RequestPath::McpMethod => (field("mcp")?, Some(Step::Key("method"))),
        RequestPath::McpTool => (field("mcp")?, Some(Step::Key("tool"))),
        RequestPath::Body(path) => {
            let steps = path.0.iter().map(|step| match step {
                BodyStep::Key(key) => Step::Key(key),
                BodyStep::Index(index) => Step::Index(*index),
            });
            return walk(read_body(environment), steps, budget);
        }
    };
    walk(found, step, budget)
}
