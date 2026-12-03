use std::collections::HashSet;
use std::fmt;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use uuid::Uuid;

use super::MAX_SAFE_INTEGER;
use crate::condition::Condition;
use crate::endpoint::ResolvedKey;
use crate::object::{ReadFields, read_object};
use crate::sanitize::sanitize;
use crate::schema_version::{SchemaVersion, read_other_major};

// The one `schema_version` major read: any minor of it is.
const SCHEMA_MAJOR: u32 = 2;

/// The body of Rail Center's `GET /v1/policy-bundle`, read only from an object.
#[derive(Debug, Deserialize)]
#[serde(remote = "Self")]
pub struct Bundle {
    pub schema_version: SchemaVersion,
    /// Changes with every field but itself and `generated_at`. It orders nothing.
    pub content_hash: String,
    // `generated_at` goes here: nothing reads it yet, and it needs a date type.
    pub enforcement: Enforcement,
    /// In evaluation order, as `accept_bundle` leaves it, including the disabled ones Rail Center
    /// publishes.
    pub policies: Vec<Policy>,
    pub bindings: Vec<Binding>,
    /// For an endpoint with no binding: `block` denies, `pass` walks the whole chain.
    pub binding_fallback: Fallback,
    /// For a call with no usable ticket, asked first: `block` denies, `pass` goes on without it.
    pub ticket_fallback: Fallback,
    /// The `iss` a signed ticket for this tenant carries (`2.1`).
    #[serde(default, deserialize_with = "read_ticket_claim")]
    pub ticket_issuer: TicketClaim,
    /// The `aud` a signed ticket for this tenant carries (`2.1`).
    #[serde(default, deserialize_with = "read_ticket_claim")]
    pub ticket_audience: TicketClaim,
}

impl<'de> Deserialize<'de> for Bundle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_object(deserializer)
    }
}

impl<'de> ReadFields<'de> for Bundle {
    fn read_fields<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Bundle::deserialize(deserializer)
    }
}

/// What a signed ticket's `iss` or `aud` must be, as the bundle names it. Without both, a reader
/// accepts no signed ticket.
#[derive(Debug, Default, PartialEq)]
pub enum TicketClaim {
    /// Absent, as before `2.1`, or `null`, while Rail Center signs no tickets.
    #[default]
    Unset,
    Exactly(String),
    /// Not a string: read as unset, not refused, since that only refuses signed tickets, where
    /// refusing the bundle would keep every other change out. The caller warns.
    NotAString,
}

impl TicketClaim {
    /// The value to compare with, if it's set.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Exactly(value) => Some(value),
            Self::Unset | Self::NotAString => None,
        }
    }
}

fn read_ticket_claim<'de, D: Deserializer<'de>>(deserializer: D) -> Result<TicketClaim, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::Null => TicketClaim::Unset,
        Value::String(value) => TicketClaim::Exactly(value),
        _ => TicketClaim::NotAString,
    })
}

#[derive(Debug, Deserialize)]
pub struct Enforcement {
    pub mode: EnforcementMode,
}

/// How much of a verdict is acted on: `observe` judges and reports but refuses nothing.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EnforcementMode {
    None,
    Observe,
    Enforce,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fallback {
    Pass,
    Block,
}

#[derive(Debug, Deserialize)]
pub struct Policy {
    pub id: Uuid,
    pub name: String,
    /// Lowest first, ties broken by id. Within ±(2^53 − 1), so a double holds it exactly.
    #[serde(deserialize_with = "read_priority")]
    pub priority: i64,
    pub condition: Condition,
    pub action: Action,
    pub enabled: bool,
}

// Past the bound, two priorities a double can't tell apart would order differently here.
fn read_priority<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    let priority = i64::deserialize(deserializer)?;
    if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&priority) {
        return Err(D::Error::custom(format!(
            "priority {priority} past ±(2^53 − 1)"
        )));
    }
    Ok(priority)
}

/// `alert` records a match and never denies.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Block,
    Alert,
}

#[derive(Debug, Deserialize)]
pub struct Binding {
    pub endpoint_key: EndpointKey,
    pub mode: BindingMode,
    pub policy_ids: Vec<Uuid>,
}

/// `<slug>#<path>#<method>#<call>` on the wire: a slug, then the key a host resolves.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub struct EndpointKey {
    pub slug: String,
    pub resolved: ResolvedKey,
}

impl TryFrom<String> for EndpointKey {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let Some((slug, rest)) = text.split_once('#').filter(|(slug, _)| !slug.is_empty()) else {
            return Err(format!("endpoint_key {text:?}"));
        };
        let resolved = rest.parse().map_err(|_| format!("endpoint_key {text:?}"))?;
        Ok(Self {
            slug: slug.to_string(),
            resolved,
        })
    }
}

impl fmt::Display for EndpointKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.slug, self.resolved.as_str())
    }
}

/// `gated` applies only `policy_ids`; `open` applies no policy.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BindingMode {
    Gated,
    Open,
}

/// Why a bundle can't be used. It is refused whole.
#[derive(Debug)]
pub struct UnusableBundle(String);

impl fmt::Display for UnusableBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unusable policy bundle: {}", self.0)
    }
}

impl std::error::Error for UnusableBundle {}

/// Why the proxy doesn't apply a bundle, in the order it's checked.
#[derive(Debug)]
pub enum UnacceptedBundle {
    /// Its `schema_version` as written, of another major: refused for its version, before what it
    /// holds.
    OtherMajor(String),
    Unusable(UnusableBundle),
}

impl fmt::Display for UnacceptedBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OtherMajor(declared) => write!(
                f,
                "schema_version {declared} is a bundle shape this gateway doesn't read; it reads \
                 {SCHEMA_MAJOR}.x"
            ),
            Self::Unusable(unusable) => unusable.fmt(f),
        }
    }
}

impl std::error::Error for UnacceptedBundle {}

/// Reads a bundle as the proxy applies it: its `schema_version`'s major, then its shape
/// (`UnusableBundle`). Its `content_hash` is the caller's to compare.
pub fn accept_bundle(json: &str) -> Result<Bundle, UnacceptedBundle> {
    if let Some(declared) = read_other_major(json, SCHEMA_MAJOR) {
        return Err(UnacceptedBundle::OtherMajor(declared));
    }
    parse_bundle(json).map_err(UnacceptedBundle::Unusable)
}

pub(crate) fn parse_bundle(json: &str) -> Result<Bundle, UnusableBundle> {
    let mut bundle: Bundle = serde_json::from_str(json)
        .map_err(|e| UnusableBundle(sanitize(&e.to_string()).to_string()))?;

    let known_policies = check_policies(&bundle.policies)?;
    check_bindings(&bundle.bindings, &known_policies)?;
    bundle
        .policies
        .sort_by_key(|policy| (policy.priority, policy.id));
    Ok(bundle)
}

/// Returns the policy ids, each once.
fn check_policies(policies: &[Policy]) -> Result<HashSet<Uuid>, UnusableBundle> {
    let mut ids = HashSet::new();
    for policy in policies {
        if !ids.insert(policy.id) {
            return Err(UnusableBundle(format!(
                "policy {} appears twice",
                policy.id
            )));
        }
    }
    Ok(ids)
}

fn check_bindings(
    bindings: &[Binding],
    known_policies: &HashSet<Uuid>,
) -> Result<(), UnusableBundle> {
    let refuse = |reason: String| Err(UnusableBundle(reason));
    let mut seen = HashSet::new();
    for binding in bindings {
        let key = &binding.endpoint_key;
        // From the bundle, so a key holding a newline can't forge a line where this is logged.
        let shown = sanitize(&key.to_string()).to_string();
        // The gateway matches keys without the slug, so these reach one endpoint.
        if !seen.insert(&key.resolved) {
            return refuse(format!("two bindings reach {shown}"));
        }
        match (&binding.mode, binding.policy_ids.is_empty()) {
            (BindingMode::Open, false) => {
                return refuse(format!("open binding {shown} names policies"));
            }
            // Read literally, this would disarm the endpoint.
            (BindingMode::Gated, true) => {
                return refuse(format!("gated binding {shown} names no policy"));
            }
            _ => {}
        }
        // Stricter than the contract, where an unknown id binds nothing: Rail Center never sends one.
        if let Some(id) = binding
            .policy_ids
            .iter()
            .find(|id| !known_policies.contains(id))
        {
            return refuse(format!("binding {shown} names unknown policy {id}"));
        }
    }
    Ok(())
}
