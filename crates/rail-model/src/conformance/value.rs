//! The vectors' encoding of this reader's values and verdicts: a value as plain JSON, a marker as
//! `{"marker": name, …}`, a verdict as `true`, `false` or `{"undecided": reason, …}`.

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::DEFAULT_BYTE_BUDGET;
use crate::body::tree::Kind;
use crate::body::{ByteBudget, RequestBody, Unparsed, Unread, keep_whole};
use crate::condition::{BodyUnread, Fields, Items, Lookup, Refusal, ValueMarker, Verdict};
use crate::request_line::{Marker, Unmatchable};

/// Bytes as a vector writes them: text, or `{"hex": …}` for bytes that aren't UTF-8.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Bytes {
    Text(String),
    Hex { hex: String },
}

impl Bytes {
    pub(super) fn to_bytes(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::Text(text) => Ok(text.as_bytes().to_vec()),
            Self::Hex { hex } => decode_hex(hex),
        }
    }
}

fn decode_hex(hex: &str) -> Result<Vec<u8>, String> {
    let digits = hex.as_bytes();
    if !digits.len().is_multiple_of(2) {
        return Err(format!("hex {hex:?}: an odd number of digits"));
    }
    digits
        .chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or_else(|| format!("hex {hex:?}: not hex"))
        })
        .collect()
}

pub(super) fn encode_lookup(lookup: &Lookup) -> Value {
    match lookup {
        Lookup::Null => Value::Null,
        Lookup::String(text) => json!(text),
        Lookup::Number(number) => encode_number(*number),
        Lookup::Bool(value) => json!(value),
        Lookup::List(items) => {
            // No more items than the list has bytes, so a tree that never ends still ends here.
            let most = match items {
                Items::Values(values) => values.len(),
                Items::Body(node) => node.raw().len(),
            };
            let items = items.iter().take(most + 1);
            json!(items.map(|item| encode_lookup(&item)).collect::<Vec<_>>())
        }
        Lookup::Object(fields) => Value::Object(
            fields
                .members()
                .into_iter()
                .map(|(key, value)| (key.into_owned(), encode_lookup(&value)))
                .collect(),
        ),
        Lookup::Marker { marker, stopped } => {
            let mut encoded = encode_value_marker(*marker);
            if *stopped {
                encoded["stopped"] = json!(true);
            }
            encoded
        }
    }
}

fn encode_value_marker(marker: ValueMarker) -> Value {
    match marker {
        ValueMarker::Absent => encode_absent(),
        ValueMarker::Ambiguous => encode_ambiguous(),
        ValueMarker::TypeMismatch => format_marker("type_mismatch"),
        ValueMarker::BodyUnread(why) => encode_body_unread_marker(why),
        ValueMarker::RequestLine(marker) => encode_marker(marker),
    }
}

pub(super) fn encode_absent() -> Value {
    format_marker("absent")
}

pub(super) fn encode_ambiguous() -> Value {
    format_marker("ambiguous")
}

pub(super) fn encode_body_unread_marker(why: BodyUnread) -> Value {
    json!({"marker": "body_unread", "why": encode_body_unread(why)})
}

pub(super) fn encode_marker(marker: Marker) -> Value {
    format_marker(get_marker_name(marker))
}

fn format_marker(name: &str) -> Value {
    json!({"marker": name})
}

fn get_marker_name(marker: Marker) -> &'static str {
    match marker {
        Marker::UnparseableHost => "unparseable_host",
        Marker::HostPastLongest => "host_past_longest",
        Marker::UnparseableTarget => "unparseable_target",
        Marker::OtherMethod => "other_method",
        Marker::RedactedSegment => "redacted_segment",
    }
}

// Past a double as a body's number saturates; a whole number as one, so `1` and `1.0` are one.
fn encode_number(number: f64) -> Value {
    match number {
        f64::INFINITY => json!({"number": "inf"}),
        f64::NEG_INFINITY => json!({"number": "-inf"}),
        whole
            if whole.fract() == 0.0
                && whole.abs() < 2f64.powi(53)
                && !(whole == 0.0 && whole.is_sign_negative()) =>
        {
            json!(whole as i64)
        }
        number => json!(number),
    }
}

pub(super) fn encode_body_unread(why: BodyUnread) -> Value {
    match why {
        BodyUnread::Unread(why) => json!({"unread": encode_unread(why)}),
        BodyUnread::Unparsed(why) => json!({"unparsed": encode_unparsed(why)}),
        BodyUnread::Batch => json!("batch"),
    }
}

fn encode_unread(why: Unread) -> &'static str {
    match why {
        Unread::PastCap => "past_cap",
        Unread::PastBudget => "past_budget",
        Unread::NotSent => "not_sent",
        Unread::CutShort => "cut_short",
    }
}

pub(super) fn encode_unparsed(why: Unparsed) -> &'static str {
    match why {
        Unparsed::Malformed => "malformed",
        Unparsed::PastBudget => "past_budget",
    }
}

pub(super) fn encode_refusal(refusal: Refusal) -> Value {
    json!({"refused": refusal})
}

pub(super) fn encode_verdict(verdict: Verdict) -> Value {
    match verdict {
        Verdict::Holds => json!(true),
        Verdict::DoesNotHold => json!(false),
        Verdict::Ambiguous => json!({"undecided": "ambiguous"}),
        Verdict::BodyUnread(why) => {
            json!({"undecided": "body_unread", "why": encode_body_unread(why)})
        }
        Verdict::Refused(refusal) => encode_refusal(refusal),
    }
}

pub(super) fn encode_read(read: Result<&str, Marker>) -> Value {
    match read {
        Ok(read) => json!({"read": read}),
        Err(marker) => encode_marker(marker),
    }
}

pub(super) fn encode_unmatchable(why: Unmatchable) -> &'static str {
    match why {
        Unmatchable::NotUtf8 => "not_utf8",
        Unmatchable::NotAbsolute => "not_absolute",
        Unmatchable::Fragment => "fragment",
        Unmatchable::EncodedSlash => "encoded_slash",
        Unmatchable::DotSegment => "dot_segment",
        Unmatchable::EmptySegment => "empty_segment",
        Unmatchable::Nul => "nul",
        Unmatchable::Bracket => "bracket",
    }
}

fn decode_unparsed(name: &str) -> Option<Unparsed> {
    match name {
        "malformed" => Some(Unparsed::Malformed),
        "past_budget" => Some(Unparsed::PastBudget),
        _ => None,
    }
}

/// A value as a vector writes it, decoded and held, for a `Lookup` to borrow.
pub(super) enum HeldValue {
    Null,
    String(String),
    Number(f64),
    Bool(bool),
    /// A list or an object, written as a body and read as one, so an item reads as a body's does.
    Composite(RequestBody),
    Marker(ValueMarker),
}

impl HeldValue {
    pub(super) fn decode(value: &Value) -> Result<Self, String> {
        if let Value::Object(fields) = value
            && let Some(held) = decode_object(fields)?
        {
            return Ok(held);
        }
        Ok(match value {
            Value::Null => Self::Null,
            Value::String(text) => Self::String(text.clone()),
            Value::Number(number) => Self::Number(
                number
                    .as_f64()
                    .ok_or_else(|| format!("not a number: {number}"))?,
            ),
            Value::Bool(value) => Self::Bool(*value),
            Value::Array(_) | Value::Object(_) => {
                let mut text = String::new();
                write_body_text(value, &mut text)?;
                let body = keep_whole(text.as_bytes(), &ByteBudget::new(DEFAULT_BYTE_BUDGET))
                    .map_err(|why| format!("{why:?}"))?;
                // `lookup` reads it back as JSON.
                if body.json().is_err() {
                    return Err(format!("not a value: {value}"));
                }
                Self::Composite(body)
            }
        })
    }

    pub(super) fn lookup(&self) -> Lookup<'_> {
        match self {
            Self::Null => Lookup::Null,
            Self::String(text) => Lookup::String(Cow::Borrowed(text)),
            Self::Number(number) => Lookup::Number(*number),
            Self::Bool(value) => Lookup::Bool(*value),
            Self::Composite(body) => {
                let node = body.json().expect("a value written as JSON");
                match node.kind() {
                    Kind::Array => Lookup::List(Items::Body(node)),
                    _ => Lookup::Object(Fields::Body(node)),
                }
            }
            Self::Marker(marker) => (*marker).into(),
        }
    }
}

fn decode_marker(name: &str) -> Option<Marker> {
    [
        Marker::UnparseableHost,
        Marker::HostPastLongest,
        Marker::UnparseableTarget,
        Marker::OtherMethod,
        Marker::RedactedSegment,
    ]
    .into_iter()
    .find(|marker| get_marker_name(*marker) == name)
}

// An object with a `marker` key is a marker, one whose only key is `number` a number past a
// double; `None` for any other object.
fn decode_object(fields: &Map<String, Value>) -> Result<Option<HeldValue>, String> {
    let not_a_value = || format!("not a value: {}", Value::Object(fields.clone()));
    if let Some(number) = fields.get("number")
        && fields.len() == 1
    {
        return match number.as_str() {
            Some("inf") => Ok(Some(HeldValue::Number(f64::INFINITY))),
            Some("-inf") => Ok(Some(HeldValue::Number(f64::NEG_INFINITY))),
            _ => Err(not_a_value()),
        };
    }
    let Some(name) = fields.get("marker") else {
        return Ok(None);
    };
    let marker = match (name.as_str(), fields.get("why"), fields.len()) {
        (Some("absent"), None, 1) => ValueMarker::Absent,
        (Some("ambiguous"), None, 1) => ValueMarker::Ambiguous,
        (Some("body_unread"), Some(why), 2) => ValueMarker::BodyUnread(decode_body_unread(why)?),
        (Some(name), None, 1) => {
            ValueMarker::RequestLine(decode_marker(name).ok_or_else(not_a_value)?)
        }
        _ => return Err(not_a_value()),
    };
    Ok(Some(HeldValue::Marker(marker)))
}

fn decode_body_unread(why: &Value) -> Result<BodyUnread, String> {
    let decoded = match why {
        Value::String(name) if name == "batch" => Some(BodyUnread::Batch),
        Value::Object(fields) if fields.len() == 1 => match fields.iter().next() {
            Some((kind, Value::String(name))) if kind == "unread" => {
                Unread::from_name(name).map(BodyUnread::Unread)
            }
            Some((kind, Value::String(name))) if kind == "unparsed" => {
                decode_unparsed(name).map(BodyUnread::Unparsed)
            }
            _ => None,
        },
        _ => None,
    };
    decoded.ok_or_else(|| format!("not a reason a body is unread: {why}"))
}

// A value as a body would write it: a number past a double as one, a value that can't be told as
// a string that doesn't decode.
fn write_body_text(value: &Value, text: &mut String) -> Result<(), String> {
    match value {
        Value::Array(items) => {
            text.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    text.push(',');
                }
                write_body_text(item, text)?;
            }
            text.push(']');
        }
        Value::Object(fields) => match decode_object(fields)? {
            None => {
                text.push('{');
                for (index, (key, item)) in fields.iter().enumerate() {
                    if index > 0 {
                        text.push(',');
                    }
                    text.push_str(&Value::from(key.as_str()).to_string());
                    text.push(':');
                    write_body_text(item, text)?;
                }
                text.push('}');
            }
            Some(HeldValue::Number(f64::INFINITY)) => text.push_str("1e400"),
            Some(HeldValue::Number(f64::NEG_INFINITY)) => text.push_str("-1e400"),
            Some(HeldValue::Marker(ValueMarker::Ambiguous)) => text.push_str(r#""\ud800""#),
            Some(_) => return Err(format!("not an item: {value}")),
        },
        scalar => text.push_str(&scalar.to_string()),
    }
    Ok(())
}
