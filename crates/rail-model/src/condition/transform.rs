//! A path's transforms: each turns the value it's on into a new one, held apart from the call.

use std::borrow::Cow;

use super::budget::{Budget, Refusal};
use super::grammar::Transform;
use super::value::{Items, Lookup, ValueMarker};

/// What `transform` gives on `value`, which is neither absent nor `null`, nor a marker: those
/// never reach a step. One step for each part `split` gives and each item `join` reads.
pub(super) fn apply_transform<'a>(
    transform: &Transform,
    value: Lookup<'a>,
    budget: &mut Budget,
) -> Result<Lookup<'a>, Refusal> {
    match transform {
        Transform::Split { on } => split(value, on, budget),
        Transform::Join { with } => join(value, with, budget),
    }
}

// A string read as a list of one; a `null` or a marker item kept in its place.
fn split<'a>(value: Lookup<'a>, on: &str, budget: &mut Budget) -> Result<Lookup<'a>, Refusal> {
    let mut parts = Vec::new();
    match value {
        Lookup::String(text) => push_parts(&text, on, &mut parts, budget)?,
        Lookup::List(items) => {
            for item in items.iter() {
                match item {
                    Lookup::String(text) => push_parts(&text, on, &mut parts, budget)?,
                    Lookup::Null | Lookup::Marker { .. } => {
                        budget.charge(1)?;
                        parts.push(item);
                    }
                    _ => return Ok(Lookup::stop(ValueMarker::TypeMismatch)),
                }
            }
        }
        _ => return Ok(Lookup::stop(ValueMarker::TypeMismatch)),
    }
    Ok(Lookup::List(Items::Parts(parts.into())))
}

// Each part trimmed of Unicode whitespace, an empty one kept.
fn push_parts<'a>(
    text: &str,
    on: &str,
    parts: &mut Vec<Lookup<'a>>,
    budget: &mut Budget,
) -> Result<(), Refusal> {
    for part in text.split(on) {
        budget.charge(1)?;
        parts.push(Lookup::String(Cow::Owned(part.trim().to_owned())));
    }
    Ok(())
}

// A string read as a list of one; a `null` item read as `""`. A marker item stops it: one string
// can't be built around it.
fn join<'a>(value: Lookup<'a>, with: &str, budget: &mut Budget) -> Result<Lookup<'a>, Refusal> {
    let items = match value {
        Lookup::String(text) => {
            budget.charge(1)?;
            return Ok(Lookup::String(text));
        }
        Lookup::List(items) => items,
        _ => return Ok(Lookup::stop(ValueMarker::TypeMismatch)),
    };
    let mut joined = String::new();
    for (index, item) in items.iter().enumerate() {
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
    Ok(Lookup::String(Cow::Owned(joined)))
}
