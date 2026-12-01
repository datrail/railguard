//! The endpoint an MCP call asks for, keyed as the policy bundle binds it.

use std::str::FromStr;

use crate::body::mcp::McpReading;
use crate::sanitize::MAX_CHARS;

/// Messages that open a session or describe it, besides `notifications/…`.
const DISCOVERY_METHODS: [&str; 6] = [
    "initialize",
    "ping",
    "tools/list",
    "prompts/list",
    "resources/list",
    "resources/templates/list",
];

/// Whether an MCP message is judged, and what it names.
#[derive(Clone, Debug, PartialEq)]
pub enum Resolution {
    /// Forwarded unjudged: judging it would let a rule bound to one tool close the session.
    Discovery,
    Judged(Endpoint),
}

/// What a judged message names.
#[derive(Clone, Debug, PartialEq)]
pub enum Endpoint {
    /// A method naming no tool, such as `resources/read`. No binding fallback applies.
    Keyless,
    /// A message without a method, or a `tools/call` naming no tool this reader can key. The
    /// binding fallback applies.
    Unrecognised,
    Resolved(ResolvedKey),
}

impl Endpoint {
    /// Its kind: `keyless`, `unrecognised` or `resolved`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Keyless => "keyless",
            Self::Unrecognised => "unrecognised",
            Self::Resolved(_) => "resolved",
        }
    }
}

/// What a message reading as `mcp`, sent to the path the upstream serves it at, asks for.
pub(crate) fn resolve_endpoint(path: &str, mcp: &McpReading) -> Resolution {
    // Drift or garbage, not a message naming no tool, so it doesn't escape the binding fallback.
    let Some(method) = mcp.method().filter(|method| !method.is_empty()) else {
        return Resolution::Judged(Endpoint::Unrecognised);
    };
    if DISCOVERY_METHODS.contains(&method) || method.starts_with("notifications/") {
        return Resolution::Discovery;
    }
    if method != "tools/call" {
        return Resolution::Judged(Endpoint::Keyless);
    }
    let Some(tool_name) = mcp.tool().filter(|name| !name.is_empty()) else {
        return Resolution::Judged(Endpoint::Unrecognised);
    };
    // A raw `#`, which no conforming client sends, would split the key.
    if path.contains('#') {
        return Resolution::Judged(Endpoint::Unrecognised);
    }
    let text = format!("{path}#{method}#{tool_name}");
    // Rail Center caps a key there, so a longer one is never bound.
    if text.chars().count() > MAX_CHARS {
        return Resolution::Judged(Endpoint::Unrecognised);
    }
    match text.parse() {
        Ok(key) => Resolution::Judged(Endpoint::Resolved(key)),
        Err(_) => Resolution::Judged(Endpoint::Unrecognised),
    }
}

/// An endpoint key as a host resolves it from a call: `<path>#<method>#<call>`, without the slug.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ResolvedKey {
    text: String,
}

impl ResolvedKey {
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl FromStr for ResolvedKey {
    type Err = String;

    /// Only `call` can contain a `#`, and no part is empty.
    fn from_str(text: &str) -> Result<Self, String> {
        let parts: Vec<&str> = text.splitn(3, '#').collect();
        let [path, method, call] = parts[..] else {
            return Err(format!("endpoint key {text:?}"));
        };
        if path.is_empty() || method.is_empty() || call.is_empty() {
            return Err(format!("endpoint key {text:?}"));
        }
        Ok(Self {
            text: text.to_string(),
        })
    }
}
