//! A request read once from what its host was sent, for every use to read.

use std::sync::Arc;

use rail_model::body::{BodyBuffer, BodyRead, ByteBudget, Unkept, Unread};
use rail_model::request::ObservedRequest;

// What every body a process keeps, and what's read from their requests, may take together.
const MEMORY_BUDGET_BYTES: usize = 256 * 1024 * 1024;

// The memory budget a process's calls share: made once, as each process runs one role.
pub(crate) fn new_memory_budget() -> Arc<ByteBudget> {
    ByteBudget::new(MEMORY_BUDGET_BYTES)
}

/// A request as its host is sent it: its request line, declared length and the header lines it
/// keeps from its headers, then its body, kept up to a cap within a budget.
pub struct RequestGatherer {
    authority: Vec<u8>,
    method: Vec<u8>,
    path: Vec<u8>,
    header_lines: Vec<(Vec<u8>, Vec<u8>)>,
    declared: Option<u64>,
    body: BodyBuffer,
    cap_bytes: usize,
    budget: Arc<ByteBudget>,
}

// What a gatherer keeps of a request, and whether it reads its declared length, as its use needs;
// a request serving several uses (a proxy judging what it captures) needs the union of theirs.
#[derive(Clone, Copy)]
pub(crate) enum Purpose {
    // No header line, as capture reads none.
    Capture,
    // Every header line but the pseudo-headers, and a first body adopted past the budget, which
    // its host sends back; its declared length read unless its host may decode the body.
    Judging { checks_declared_length: bool },
}

impl Purpose {
    fn keeps_header_lines(self) -> bool {
        match self {
            Self::Capture => false,
            Self::Judging { .. } => true,
        }
    }

    fn keeps_body_past_budget(self) -> bool {
        match self {
            Self::Capture => false,
            Self::Judging { .. } => true,
        }
    }

    fn reads_declared_length(self) -> bool {
        match self {
            Self::Capture => true,
            Self::Judging {
                checks_declared_length,
            } => checks_declared_length,
        }
    }
}

/// How a host saw a body end, in its mode's terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyEnding {
    Whole,
    /// Stopped where the host may have cut it.
    MayBeCut,
    /// Stopped before its end, as a stream ending first.
    CutShort,
    /// The host's configuration sent none of it.
    NotSent,
}

impl RequestGatherer {
    /// From the header lines as sent, pseudo-headers included: the first non-empty `:authority`,
    /// `:method` and `:path` are its request line, the first `content-length` its declared length.
    /// It keeps no header line: capture reads none.
    pub fn start<N, V>(
        lines: impl IntoIterator<Item = (N, V)>,
        cap_bytes: usize,
        budget: &Arc<ByteBudget>,
    ) -> Self
    where
        N: AsRef<[u8]>,
        V: AsRef<[u8]> + Into<Vec<u8>>,
    {
        Self::read(lines, Purpose::Capture, cap_bytes, budget)
    }

    /// From the header lines as `start` reads them, keeping what `purpose` asks and reading the
    /// declared length if it does.
    pub(crate) fn read<N, V>(
        lines: impl IntoIterator<Item = (N, V)>,
        purpose: Purpose,
        cap_bytes: usize,
        budget: &Arc<ByteBudget>,
    ) -> Self
    where
        N: AsRef<[u8]>,
        V: AsRef<[u8]> + Into<Vec<u8>>,
    {
        let (mut authority, mut method, mut path) = (Vec::new(), Vec::new(), Vec::new());
        let (mut header_lines, mut declared, mut length_seen) = (Vec::new(), None, false);
        for (name, value) in lines {
            let name = name.as_ref();
            let part = match name {
                b":authority" => &mut authority,
                b":method" => &mut method,
                b":path" => &mut path,
                // The other pseudo-headers aren't header lines.
                [b':', ..] => continue,
                _ => {
                    if !length_seen && name.eq_ignore_ascii_case(b"content-length") {
                        length_seen = true;
                        declared = read_length(value.as_ref());
                    }
                    if purpose.keeps_header_lines() {
                        header_lines.push((name.to_vec(), value.into()));
                    }
                    continue;
                }
            };
            if part.is_empty() {
                *part = value.into();
            }
        }
        let body = if purpose.keeps_body_past_budget() {
            BodyBuffer::keeping_past_budget(cap_bytes, budget)
        } else {
            BodyBuffer::new(cap_bytes, budget)
        };
        Self {
            authority,
            method,
            path,
            header_lines,
            declared: declared.filter(|_| purpose.reads_declared_length()),
            body,
            cap_bytes,
            budget: Arc::clone(budget),
        }
    }

    pub(crate) fn method(&self) -> &[u8] {
        &self.method
    }

    /// Keeps `body`, without a copy if it's the first; whether it's still kept, else past the cap
    /// or the budget, so a host refusing it can stop.
    pub fn adopt(&mut self, body: Vec<u8>) -> bool {
        self.body.adopt(body);
        self.body.is_kept()
    }

    /// The request, its body read whole if it came whole within the cap and the budget (or was
    /// adopted keeping past it), else unread: not sent, cut short (of its declared length, or
    /// where the host may have cut it), or past either.
    pub fn finish(self, ending: BodyEnding) -> ObservedRequest {
        let received_bytes = self.body.received_bytes();
        // A declared length below what was sent isn't the body's.
        let body_bytes = self.declared.unwrap_or(received_bytes).max(received_bytes);
        // A body declared empty is whole, sent or not.
        let unsent = ending == BodyEnding::NotSent && self.declared != Some(0);
        // A `Content-Length` tells a body that may be cut itself; without one, the host's ending does.
        let cut = ending == BodyEnding::CutShort
            || (ending == BodyEnding::MayBeCut && self.declared.is_none());
        // Past the budget before cut short: a host may stop sending a body dropped past it.
        let kept = self.body.finish();
        let body = if unsent {
            BodyRead::Unread(Unread::NotSent)
        } else if body_bytes > self.cap_bytes as u64 {
            BodyRead::Unread(Unread::PastCap)
        } else if let Err(Unkept::PastBudget) = kept {
            BodyRead::Unread(Unread::PastBudget)
        } else if cut {
            BodyRead::Unread(Unread::CutShort)
        } else if received_bytes < body_bytes {
            let unread = if received_bytes == 0 {
                Unread::NotSent
            } else {
                Unread::CutShort
            };
            BodyRead::Unread(unread)
        } else {
            match kept {
                Ok(body) => BodyRead::Whole(Arc::new(body)),
                Err(unkept) => BodyRead::Unread(unkept.into()),
            }
        };
        ObservedRequest::new(
            self.authority,
            self.method,
            self.path,
            self.header_lines,
            body,
            body_bytes,
            &self.budget,
        )
    }
}

// `Content-Length` as sent; a chunked body declares none.
fn read_length(value: &[u8]) -> Option<u64> {
    std::str::from_utf8(value).ok()?.trim().parse().ok()
}
