//! A path resolved in an environment: its source, then each step into it.

use super::budget::{Budget, Refusal};
use super::environment::Environment;
use super::grammar::{Path, RequestField, Source, Step, Transform};
use super::request_fields::{read_body, read_request_field, read_segment};
use super::transform::apply_transform;
use super::value::{
    FieldKey, Fields, Items, Lookup, Resolved, ValueMarker, View, read_member, read_parameter,
    read_value,
};
use crate::body::tree::Member;
use crate::request_line::RequestLine;

/// One step the evaluator takes: a path's, or the field its fixed part looks up.
#[derive(Clone, Copy)]
enum Walked<'s> {
    Field(FieldKey<'s>),
    Index(usize),
    Transform(&'s Transform),
}

impl<'s> From<&'s Step> for Walked<'s> {
    fn from(step: &'s Step) -> Self {
        match step {
            Step::Field(key) => Self::Field(FieldKey::Folded(key)),
            Step::Claim(key) => Self::Field(FieldKey::Exact(key)),
            Step::Index(index) => Self::Index(*index),
            Step::Transform(transform) => Self::Transform(transform),
        }
    }
}

/// What `path` resolves to.
pub(crate) fn resolve_path<'a>(
    path: &Path,
    environment: &Environment<'a>,
    budget: &mut Budget,
) -> Result<Resolved<'a>, Refusal> {
    let (found, key) = match &path.source {
        Source::Ticket => match environment.ticket {
            Some(claims) => ((Lookup::Object(Fields(View::Ticket(claims))), None), None),
            None => return Ok((Lookup::ABSENT, None)),
        },
        Source::Request(field) => resolve_request(field, environment),
    };
    let steps = key.into_iter().chain(path.steps.iter().map(Walked::from));
    walk(found, steps, budget)
}

/// Each step from `found`: a field on an object, an index on a list, a transform. Nothing there
/// below a value holding nothing inside; a step it can't take stops the path at a marker.
fn walk<'a, 's>(
    mut found: Resolved<'a>,
    steps: impl IntoIterator<Item = Walked<'s>>,
    budget: &mut Budget,
) -> Result<Resolved<'a>, Refusal> {
    for step in steps {
        found = match (found.0, step) {
            (
                Lookup::Null
                | Lookup::Marker {
                    marker: ValueMarker::Absent,
                    ..
                },
                _,
            ) => return Ok((Lookup::ABSENT, None)),
            (Lookup::Marker { marker, .. }, _) => return Ok((Lookup::stop(marker), None)),
            (value, Walked::Transform(transform)) => {
                (apply_transform(transform, value, budget)?, None)
            }
            (Lookup::Bool(_) | Lookup::Number(_) | Lookup::String(_), _) => {
                return Ok((Lookup::ABSENT, None));
            }
            (Lookup::Object(_), Walked::Index(_)) | (Lookup::List(_), Walked::Field(_)) => {
                return Ok((Lookup::stop(ValueMarker::TypeMismatch), None));
            }
            // Every member read, for a key repeated past the first.
            (Lookup::Object(Fields(View::Body(node))), Walked::Field(FieldKey::Folded(key))) => {
                budget.charge(node.members().count() as u64)?;
                read_member(node.get(key))
            }
            (Lookup::Object(fields), Walked::Field(key)) => (fields.get(key)?, None),
            // One step for each item it passes.
            (Lookup::List(Items::Body(node)), Walked::Index(index)) => {
                let mut passed = 0;
                let item = node.items().inspect(|_| passed += 1).nth(index);
                budget.charge(passed)?;
                read_member(item.map_or(Member::Absent, Member::Found))
            }
            (Lookup::List(Items::Values(values)), Walked::Index(index)) => {
                (values.get(index).map_or(Lookup::ABSENT, read_value), None)
            }
            (Lookup::List(Items::Parts(parts)), Walked::Index(index)) => {
                (parts.get(index).cloned().unwrap_or(Lookup::ABSENT), None)
            }
        };
    }
    Ok(found)
}

// A field of the request as its fixed part reads it, with the field that part looks up, if any.
fn resolve_request<'a, 'p>(
    field: &'p RequestField,
    environment: &Environment<'a>,
) -> (Resolved<'a>, Option<Walked<'p>>) {
    let read = |name| (read_request_field(environment, name), None);
    match field {
        RequestField::Whole => {
            let request = Fields(View::Request(*environment));
            ((Lookup::Object(request), None), None)
        }
        RequestField::EndpointKey => (read("endpoint_key"), None),
        RequestField::Headers => (read("headers"), None),
        RequestField::Header(name) => {
            (read("headers"), Some(Walked::Field(FieldKey::Folded(name))))
        }
        RequestField::Host => (read("host"), None),
        RequestField::Method => (read("method"), None),
        RequestField::Path(None) => (read("path"), None),
        RequestField::RedactedPath(None) => (read("redacted_path"), None),
        RequestField::Path(Some(index)) => {
            let segment = read_segment(environment, RequestLine::path, |line| {
                line.path_segment(*index)
            });
            ((segment, None), None)
        }
        RequestField::RedactedPath(Some(index)) => {
            let segment = read_segment(environment, RequestLine::redacted_path, |line| {
                line.redacted_path_segment(*index)
            });
            ((segment, None), None)
        }
        // One of the parameter's values, however many it was sent with.
        RequestField::Query {
            name,
            index: Some(index),
        } => match read("query") {
            (Lookup::Object(Fields(View::Query(query))), _) => {
                ((read_parameter(query, name, Some(*index)), None), None)
            }
            query => (query, Some(Walked::Field(FieldKey::Folded(name)))),
        },
        RequestField::Query { name, index: None } => {
            (read("query"), Some(Walked::Field(FieldKey::Folded(name))))
        }
        RequestField::McpMethod => (read("mcp"), Some(Walked::Field(FieldKey::Exact("method")))),
        RequestField::McpTool => (read("mcp"), Some(Walked::Field(FieldKey::Exact("tool")))),
        RequestField::Body => (read_body(environment), None),
    }
}
