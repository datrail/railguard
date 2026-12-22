//! A path's transforms: each turns the value it's on into a new one, held apart from the call.

use std::borrow::Cow;
use std::iter;

use super::budget::{Budget, Refusal};
use super::grammar::Transform;
use super::value::{Items, Lookup, ValueMarker};

// Text copied per step, as `matches` charges what it scans.
const BYTES_PER_STEP: usize = 64;

/// What `transform` gives on `value`, which is neither absent nor `null`, nor a marker: those
/// never reach a step. One step for each part `split` gives and each item `join` reads, and one
/// for each 64 bytes of text it copies.
pub(super) fn apply_transform<'a>(
    transform: &Transform,
    value: Lookup<'a>,
    budget: &mut Budget,
) -> Result<Lookup<'a>, Refusal> {
    let Some(items) = read_items(value) else {
        return Ok(Lookup::stop(ValueMarker::TypeMismatch));
    };
    match transform {
        Transform::Split { on } => split(items, on, budget),
        Transform::Join { with } => join(items, with, budget),
    }
}

// A string as a list of one, a list as its items; `None` for any other value.
fn read_items<'a>(value: Lookup<'a>) -> Option<Box<dyn Iterator<Item = Lookup<'a>> + 'a>> {
    match value {
        text @ Lookup::String(_) => Some(Box::new(iter::once(text))),
        Lookup::List(items) => Some(Box::new(items.iter())),
        _ => None,
    }
}

// Each string into its parts, trimmed of Unicode whitespace, an empty one kept; a `null` or a
// marker item kept in its place.
fn split<'a>(
    items: impl Iterator<Item = Lookup<'a>>,
    on: &str,
    budget: &mut Budget,
) -> Result<Lookup<'a>, Refusal> {
    let mut parts = Vec::new();
    let mut copied = 0;
    for item in items {
        match item {
            Lookup::String(text) => {
                for part in text.split(on) {
                    budget.charge(1)?;
                    let part = part.trim();
                    copied += part.len();
                    parts.push(Lookup::String(Cow::Owned(part.to_owned())));
                }
            }
            Lookup::Null | Lookup::Marker { .. } => {
                budget.charge(1)?;
                parts.push(item);
            }
            _ => return Ok(Lookup::stop(ValueMarker::TypeMismatch)),
        }
    }
    budget.charge((copied / BYTES_PER_STEP) as u64)?;
    Ok(Lookup::List(Items::Parts(parts.into())))
}

// The strings joined, a `null` item read as `""`. A marker item stops it: one string can't be
// built around it.
fn join<'a>(
    items: impl Iterator<Item = Lookup<'a>>,
    with: &str,
    budget: &mut Budget,
) -> Result<Lookup<'a>, Refusal> {
    let mut joined = String::new();
    for (index, item) in items.enumerate() {
        budget.charge(1)?;
        if index > 0 {
            joined.push_str(with);
        }
        match item {
            Lookup::String(text) => joined.push_str(&text),
            Lookup::Null => {}
            Lookup::Marker { marker, .. } => return Ok(Lookup::stop(marker)),
            _ => return Ok(Lookup::stop(ValueMarker::TypeMismatch)),
        }
    }
    budget.charge((joined.len() / BYTES_PER_STEP) as u64)?;
    Ok(Lookup::String(Cow::Owned(joined)))
}
