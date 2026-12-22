//! A capture plan compiled for matching calls: each entry's conditions compiled once, and the
//! entries a call to a host is tried against indexed by that host.

use std::collections::HashMap;

use super::plan::{Entry, Plan};
use crate::condition::{CompiledCondition, ConditionUse, Undecided, compile_condition};

/// A plan compiled for matching: built once per plan, then used for every call.
#[derive(Debug)]
pub struct CompiledPlan {
    plan: Plan,
    /// In plan order, one per entry.
    entries: Vec<CompiledEntry>,
    /// For each host an entry's conditions imply, as written, the indexes of those entries.
    hosts: HashMap<String, Vec<usize>>,
    /// The indexes of the entries implying no host, tried for every host.
    any_host: Vec<usize>,
    entries_skipped: usize,
}

/// An entry compiled for matching.
#[derive(Debug)]
pub struct CompiledEntry {
    id: String,
    /// The host its conditions require, if they do.
    host: Option<String>,
    /// Its "and", the request line's before the body's, each in plan order with its position in
    /// `match`: the body is read only for an entry the request line fits.
    conditions: Vec<(usize, CompiledCondition)>,
}

impl CompiledEntry {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The position in its `match` of its first condition this reader can't use, and its verdict
    /// there: such an entry takes no call, its "and" never `true`.
    pub fn unusable(&self) -> Option<(usize, &Undecided)> {
        self.conditions
            .iter()
            .filter_map(|(position, condition)| Some((*position, condition.unusable()?)))
            .min_by_key(|(position, _)| *position)
    }

    pub(super) fn conditions(&self) -> &[(usize, CompiledCondition)] {
        &self.conditions
    }
}

impl CompiledPlan {
    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    /// The entries holding a condition this reader can't use, in plan order: none takes a call.
    pub fn skipped_entries(&self) -> impl Iterator<Item = &CompiledEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.unusable().is_some())
    }

    /// How many entries `skipped_entries` gives.
    pub fn entries_skipped(&self) -> usize {
        self.entries_skipped
    }

    /// The entry at `index`, in plan order, compiled.
    #[cfg(feature = "conformance")]
    pub(crate) fn entry(&self, index: usize) -> Option<&CompiledEntry> {
        self.entries.get(index)
    }

    /// The entries a call to `host` is tried against, with their indexes, in plan order.
    pub(super) fn entries_for<'a>(
        &'a self,
        host: &str,
    ) -> impl Iterator<Item = (usize, &'a Entry, &'a CompiledEntry)> {
        let own = self.hosts.get(host).map_or(&[][..], Vec::as_slice);
        let (mut own, mut any) = (own.iter().peekable(), self.any_host.iter().peekable());
        // The two lists merged in plan order, each index in one of them only.
        let merged = std::iter::from_fn(move || match (own.peek(), any.peek()) {
            (Some(a), b) if b.is_none_or(|b| a < b) => own.next(),
            _ => any.next(),
        });
        merged.map(|&index| (index, &self.plan.entries[index], &self.entries[index]))
    }
}

/// Compiles every entry of `plan`, which [`accept_plan`](super::accept_plan) has read.
pub fn compile_plan(plan: Plan) -> CompiledPlan {
    let entries: Vec<CompiledEntry> = plan.entries.iter().map(compile_entry).collect();
    let mut hosts: HashMap<String, Vec<usize>> = HashMap::new();
    let mut any_host = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        match &entry.host {
            Some(host) => hosts.entry(host.clone()).or_default().push(index),
            None => any_host.push(index),
        }
    }
    let entries_skipped = entries
        .iter()
        .filter(|entry| entry.unusable().is_some())
        .count();
    CompiledPlan {
        plan,
        entries,
        hosts,
        any_host,
        entries_skipped,
    }
}

fn compile_entry(entry: &Entry) -> CompiledEntry {
    let mut conditions: Vec<(usize, CompiledCondition)> = entry
        .conditions
        .iter()
        .map(|condition| compile_condition(condition, ConditionUse::CapturePlan))
        .enumerate()
        .collect();
    // The first, as every condition of the entry's "and" holds for a call it takes.
    let host = conditions
        .iter()
        .find_map(|(_, condition)| condition.implied_host())
        .map(str::to_string);
    // Stable, so a group keeps plan order.
    conditions.sort_by_key(|(_, condition)| condition.reads_the_body());
    CompiledEntry {
        id: entry.id.clone(),
        host,
        conditions,
    }
}
