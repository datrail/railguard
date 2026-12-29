//! RailDash's rule for whether a SQL text reads or writes, `sql_statements`', ported, so both judge
//! a statement alike.
//!
//! The dialect isn't known, and dialects disagree on what a quote or a comment is, so a text is read
//! twice: as PostgreSQL, SQLite and SQL Server have it, and as MySQL has it. It writes when either
//! reading writes, and where the two differ (a backslash before a quote, a `#`, a `$$`, a comment
//! never closed) also when it writes with nothing taken out: such a text could hide from both what
//! one server runs. It's a first pass, not a parser: a function that writes (`SELECT setval(...)`)
//! reads as a read.

use unicode_general_category::{GeneralCategory, get_general_category};

/// The longest text judged, in characters.
pub const MAX_CHARS: usize = 200_000;

/// What a SQL text does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlKind {
    /// No write was found in it, which isn't that it changes nothing: a query, or what says nothing
    /// either way (`SELECT 1`, `SHOW TABLES`, an empty text).
    Read,
    /// A statement of it changes data, tables, rights or the server, or may.
    Write,
    /// Not a statement the rule recognises, SQL or not: it may change something.
    Other,
}

impl SqlKind {
    /// Its snake-case name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Other => "other",
        }
    }

    /// What `text` does; `None` for one past [`MAX_CHARS`], which isn't judged.
    ///
    /// Ask only of a field that carries SQL: prose can start with a verb too, and "Update me" is a
    /// `Write`. The time is linear in `text`'s length, whatever it leaves unclosed, so a caller can
    /// charge for it by the length, before asking.
    pub fn of(text: &str) -> Option<Self> {
        if text.chars().nth(MAX_CHARS).is_some() {
            return None;
        }
        let standard = take_out(text, read_standard).map(|bare| fold(&bare));
        let mysql = take_out(text, read_mysql).map(|bare| fold(&bare));
        let readings: Vec<_> = [&standard, &mysql]
            .into_iter()
            .flatten()
            .map(|bare| split(bare))
            .collect();
        let writes = |statements: &[Tokens]| statements.iter().any(|tokens| is_write(tokens));
        let agree = matches!(&readings[..], [standard, mysql] if standard == mysql);
        if readings.iter().any(|reading| writes(reading)) || (!agree && writes(&split(&fold(text))))
        {
            return Some(Self::Write);
        }
        // The reading of the other dialects can be nonsense (PostgreSQL's `data #>> '{a}'` opens a
        // comment in MySQL): one that reads is enough.
        let reads = |statements: &Vec<Tokens>| statements.iter().all(|tokens| is_read(tokens));
        Some(if readings.iter().any(reads) {
            Self::Read
        } else {
            Self::Other
        })
    }
}

// Verbs that write wherever they stand as a statement's own word: SQL Server needs no `;` between
// statements, and a CTE or an IF puts them inside one.
const VERBS: &[&str] = &[
    "insert", "update", "delete", "merge", "drop", "alter", "create", "truncate", "grant",
    "revoke", "exec", "execute",
];
// What also writes, or may, as a statement's first word only: elsewhere each can name a column or a
// function.
const FIRST_VERBS: &[&str] = &[
    "replace",
    "upsert",
    "rename",
    "copy",
    "load",
    "call",
    "do",
    "comment",
    "refresh",
    "reassign",
    "import",
    "prepare",
    "vacuum",
    "attach",
    "detach",
    "deny",
    "bulk",
    "reindex",
    "optimize",
    "install",
    "uninstall",
    "backup",
    "restore",
    "dbcc",
    "kill",
    "shutdown",
    "lock",
    "flush",
    "disable",
];
const READ_FIRST: &[&str] = &[
    "select",
    "show",
    "describe",
    "desc",
    "explain",
    "pragma",
    "values",
    "set",
    "use",
    "begin",
    "start",
    "commit",
    "rollback",
    "end",
    "declare",
    "savepoint",
    "release",
    "reset",
    "if",
];
// `SET` that changes the server or an account, not the session.
const SET_WRITES: &[&str] = &["global", "persist", "persist_only", "password"];
// The `PRAGMA name(value)` forms that read; any other sets.
const PRAGMA_READS: &[&str] = &[
    "table_info",
    "table_xinfo",
    "table_list",
    "index_list",
    "index_info",
    "index_xinfo",
    "foreign_key_list",
    "foreign_key_check",
    "integrity_check",
    "quick_check",
];
// What the statement EXPLAIN explains starts with, or one of `VERBS`; the words before it are options.
const EXPLAINED: &[&str] = &[
    "select", "with", "replace", "table", "values", "declare", "refresh",
];
// Words a select list holds between names, so three names in a row are prose.
const LIST_WORDS: &[&str] = &[
    "select",
    "distinct",
    "all",
    "as",
    "case",
    "when",
    "then",
    "else",
    "end",
    "and",
    "or",
    "not",
    "null",
    "is",
    "in",
    "like",
    "ilike",
    "between",
    "exists",
    "interval",
    "over",
    "partition",
    "by",
    "order",
    "asc",
    "desc",
    "rows",
    "range",
    "filter",
    "where",
    "within",
    "group",
    "at",
    "time",
    "zone",
    "date",
    "timestamp",
    "true",
    "false",
    "collate",
    "percent",
    "ties",
    "with",
    "from",
    "separator",
    "nulls",
    "first",
    "last",
    "ignore",
    "respect",
    "regexp",
    "rlike",
    "similar",
    "to",
    "div",
    "mod",
    "using",
    "double",
    "precision",
    "unsigned",
    "signed",
    "varying",
    "distinctrow",
];
// The words a `[name]` can follow with no space between: after any other, `[` is PostgreSQL's
// subscript.
const BEFORE_BRACKET: &[&str] = &[
    "as", "into", "from", "join", "table", "merge", "delete", "update", "insert", "select",
];
// What stands for something quoted: a name or a value.
const QUOTED: &str = "quoted_";
const QUOTED_BLANK: &str = " quoted_ ";

// What starts at a place of a text, and where it ends.
enum Span {
    // The statement's own.
    Bare,
    Comment(usize),
    Quoted(usize),
    // A string or a comment never closed, so the reading is given up.
    Unclosed,
}

// `text` with what is quoted as `QUOTED` and comments as spaces, as `read` tells them; `None` when
// `read` gives up.
fn take_out(text: &str, read: fn(&str, usize) -> Span) -> Option<String> {
    let mut bare = String::with_capacity(text.len());
    let (mut copied, mut at) = (0, 0);
    while at < text.len() {
        let (end, blank) = match read(text, at) {
            // Inside a character too, where nothing `read` looks for starts.
            Span::Bare => {
                at += 1;
                continue;
            }
            Span::Comment(end) => (end, " "),
            Span::Quoted(end) => (end, QUOTED_BLANK),
            Span::Unclosed => return None,
        };
        bare.push_str(&text[copied..at]);
        bare.push_str(blank);
        (copied, at) = (end, end);
    }
    bare.push_str(&text[copied..]);
    Some(bare)
}

// As PostgreSQL, SQLite and SQL Server read it: comments nest, and a backslash escapes nothing.
fn read_standard(text: &str, at: usize) -> Span {
    match &text.as_bytes()[at..] {
        [b'-', b'-', ..] => Span::Comment(find_from(text, at, ['\r', '\n'])),
        [b'/', b'*', ..] => find_nested_end(text, at).map_or(Span::Unclosed, Span::Comment),
        [b'$', ..] => find_dollar_end(text, at).map_or(Span::Bare, Span::Quoted),
        [b'\'' | b'"', ..] => find_string_end(text, at, false).map_or(Span::Unclosed, Span::Quoted),
        _ => read_quoted_name(text, at),
    }
}

// As MySQL reads it: `#` comments too, comments don't nest, what's in `/*! */` runs, and a backslash
// escapes. What's never closed goes on to the end.
fn read_mysql(text: &str, at: usize) -> Span {
    let end_of_line = || find_from(text, at, ['\n']);
    match &text.as_bytes()[at..] {
        [b'/', b'*', b'!', ..] => Span::Comment(skip_digits(text, at + 3)),
        [b'/', b'*', b'M', b'!', ..] => Span::Comment(skip_digits(text, at + 4)),
        [b'/', b'*', ..] => Span::Comment(find_after(text, at + 2, "*/")),
        [b'#', ..] => Span::Comment(end_of_line()),
        [b'-', b'-', ..] if text[at + 2..].chars().next().is_none_or(is_space) => {
            Span::Comment(end_of_line())
        }
        [b'\'' | b'"', ..] => Span::Quoted(find_string_end(text, at, true).unwrap_or(text.len())),
        _ => read_quoted_name(text, at),
    }
}

// MySQL's `` `name` ``, and SQL Server's and SQLite's `[name]`.
fn read_quoted_name(text: &str, at: usize) -> Span {
    match text.as_bytes()[at] {
        b'`' => Span::Quoted(find_after(text, at + 1, "`")),
        b'[' if starts_name(&text[..at]) => Span::Quoted(find_bracket_end(text, at)),
        _ => Span::Bare,
    }
}

// Whether a `[` after `before` opens a name; after a name, `)` or `]` it's a subscript.
fn starts_name(before: &str) -> bool {
    if before.ends_with([')', ']']) {
        return false;
    }
    let word = before.rsplit(|c| !is_word(c)).next().unwrap_or_default();
    word.is_empty() || is_in(&fold(word), BEFORE_BRACKET)
}

// Where the first of `ends` is, from `at`, or the end of `text`.
fn find_from<const N: usize>(text: &str, at: usize, ends: [char; N]) -> usize {
    text[at..].find(ends).map_or(text.len(), |found| at + found)
}

// Past the first `close` from `at`, or the end of `text`.
fn find_after(text: &str, at: usize, close: &str) -> usize {
    text[at..]
        .find(close)
        .map_or(text.len(), |found| at + found + close.len())
}

fn skip_digits(text: &str, at: usize) -> usize {
    text.len() - text[at..].trim_start_matches(is_digit).len()
}

// Past the comment that opens at `at`, and those nested in it; `None` when one is never closed.
fn find_nested_end(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let (mut depth, mut at) = (1, at + 2);
    while depth > 0 {
        match bytes.get(at..at + 2)? {
            b"/*" => {
                depth += 1;
                at += 2;
            }
            b"*/" => {
                depth -= 1;
                at += 2;
            }
            _ => at += 1,
        }
    }
    Some(at)
}

// Past the `$$` or `$tag$` string that opens at `at`, or the end of `text` when it's never closed;
// `None` when none opens.
fn find_dollar_end(text: &str, at: usize) -> Option<usize> {
    if text[..at].ends_with(|c| is_word(c) || c == '$') {
        return None;
    }
    let rest = &text[at + 1..];
    let name = &rest[..rest.find(|c| !is_word(c))?];
    let is_tag = !name.starts_with(|c: char| !c.is_ascii_alphabetic() && c != '_');
    if !is_tag || !rest[name.len()..].starts_with('$') {
        return None;
    }
    let body = at + name.len() + 2;
    Some(find_after(text, body, &text[at..body]))
}

// Past the string whose quote is at `at`, a doubled quote in it being one character of it, and a
// backslash taking what follows it when `escapes`; `None` when it's never closed.
fn find_string_end(text: &str, at: usize, escapes: bool) -> Option<usize> {
    let bytes = text.as_bytes();
    let quote = bytes[at];
    let mut at = at + 1;
    loop {
        match *bytes.get(at)? {
            b'\\' if escapes => at += 2,
            byte if byte != quote => at += 1,
            _ if bytes.get(at + 1) == Some(&quote) => at += 2,
            _ => return Some(at + 1),
        }
    }
}

// Past the `[name]` that opens at `at`, a doubled `]` in it being one character of it, or where its
// line ends when it's never closed.
fn find_bracket_end(text: &str, at: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = at + 1;
    loop {
        match bytes.get(at) {
            None | Some(b'\n') => return at,
            Some(b']') if bytes.get(at + 1) == Some(&b']') => at += 2,
            Some(b']') => return at + 1,
            Some(_) => at += 1,
        }
    }
}

// A statement's words, numbers and marks.
type Tokens<'a> = Vec<&'a str>;

// The statements of a text.
fn split(bare: &str) -> Vec<Tokens<'_>> {
    let mut statements = Vec::new();
    let mut statement = Vec::new();
    let mut rest = bare;
    while let Some(first) = rest.chars().next() {
        let end = if is_digit(first) {
            rest.find(|c| !is_digit(c))
        } else if is_word(first) {
            rest.find(|c| !is_word(c))
        } else {
            Some(first.len_utf8())
        };
        let (token, after) = rest.split_at(end.unwrap_or(rest.len()));
        rest = after;
        if token == ";" {
            statements.push(std::mem::take(&mut statement));
        } else if !is_space(first) {
            statement.push(token);
        }
    }
    statements.push(statement);
    statements.retain(|tokens| tokens.iter().any(|token| is_name(token)));
    statements
}

// `text` in the case its keywords are compared in: Unicode's case folding, for the characters that can
// spell one.
fn fold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            'ſ' => folded.push('s'),
            '\u{212a}' => folded.push('k'),
            'ß' | 'ẞ' => folded.push_str("ss"),
            'ﬁ' => folded.push_str("fi"),
            'ﬂ' => folded.push_str("fl"),
            'ﬅ' | 'ﬆ' => folded.push_str("st"),
            _ => folded.push(c.to_ascii_lowercase()),
        }
    }
    folded
}

// The part of a statement that runs, from its first word: all of it, what EXPLAIN ANALYZE explains,
// and none of a plain EXPLAIN.
fn executed<'t, 'a>(tokens: &'t [&'a str]) -> &'t [&'a str] {
    let start = tokens.iter().position(|token| is_name(token));
    let tokens = &tokens[start.unwrap_or(tokens.len())..];
    if tokens.first() != Some(&"explain") {
        return tokens;
    }
    let explained = |token: &&str| is_in(token, VERBS) || is_in(token, EXPLAINED);
    let (options, explained) =
        tokens.split_at(tokens.iter().position(explained).unwrap_or(tokens.len()));
    if options.contains(&"analyze") || options.contains(&"analyse") {
        explained
    } else {
        &[]
    }
}

// Whether a statement changes data, or may.
fn is_write(tokens: &[&str]) -> bool {
    let tokens = executed(tokens);
    let Some(&first) = tokens.first() else {
        return false;
    };
    if is_in(first, VERBS) || is_in(first, FIRST_VERBS) {
        return true;
    }
    if first == "set" && sets_server(tokens) {
        return true;
    }
    if first == "pragma" {
        let is_call = tokens.contains(&"(");
        let reads = tokens.iter().any(|token| is_in(token, PRAGMA_READS));
        return tokens.contains(&"=") || (is_call && !reads);
    }
    (0..tokens.len()).any(|at| is_write_at(tokens, at))
}

// Whether a `SET` changes the server or an account in any of its assignments: `SET GLOBAL a = 1`,
// `SET @@global.a = 1`, or either after a comma. What one reads (`SET @a = @@global.b`) doesn't count.
fn sets_server(tokens: &[&str]) -> bool {
    let mut depth = 0_i64;
    for (at, &token) in tokens.iter().enumerate() {
        match token {
            // SQL Server needs no `;` before the next statement.
            "select" if depth == 0 && tokens[at - 1] != "@" => return false,
            "(" => depth += 1,
            ")" => depth -= 1,
            _ => {}
        }
        // An assignment starts after the `set`, or after a comma outside parentheses.
        if at > 0 && (token != "," || depth != 0) {
            continue;
        }
        let assignment = &tokens[at + 1..];
        let writes = match assignment {
            ["@", "@", scope, ".", ..] => is_in(scope, SET_WRITES),
            [scope, after @ ..] => {
                // After a comma the word can be a value: `SET search_path = a, global`.
                let is_named = at == 0
                    || after
                        .first()
                        .is_some_and(|after| matches!(*after, "=" | ":") || is_name(after));
                is_named && is_in(scope, SET_WRITES)
            }
            [] => false,
        };
        if writes {
            return true;
        }
    }
    false
}

// Whether the word at `at`, of a statement whose first word doesn't tell, is a verb that writes.
fn is_write_at(tokens: &[&str], at: usize) -> bool {
    let (before, token) = tokens.split_at(at);
    let (token, after) = (token[0], token.get(1).copied().unwrap_or_default());
    if !is_in(token, VERBS) && token != "into" && token != "replace" {
        return false;
    }
    // A column or a parameter.
    if matches!(before, [.., "." | "@" | ":"]) {
        return false;
    }
    if matches!(token, "exec" | "execute") && matches!(after, "(" | "@") {
        return true;
    }
    // A function, a column, or MySQL's `INTO @variable`.
    if !is_name(after) {
        return false;
    }
    match token {
        "into" => return true,
        "replace" => return after == "into",
        _ => {}
    }
    let is_not_verb = match before {
        // T-SQL's `@as`, a parameter, before a verb.
        [.., "@", "as"] => false,
        // An alias.
        [.., "as"] => true,
        // SHOW CREATE TABLE.
        ["show"] => true,
        // SELECT ... FOR UPDATE only locks.
        [.., "for"] | [.., "no", "key"] => token == "update",
        _ => false,
    };
    // A column so named, and SQL Server's join hints.
    let is_column = after == "from" && token != "delete";
    let is_hint = token == "merge" && matches!(after, "join" | "union");
    !(is_not_verb || is_column || is_hint)
}

// Whether the rule recognises a statement that doesn't write: one that reads, or that says nothing
// either way.
fn is_read(tokens: &[&str]) -> bool {
    let mut tokens = executed(tokens);
    // SQL Server needs no `;` after these.
    if let Some(&"set" | &"declare" | &"begin" | &"if") = tokens.first()
        && let Some(select) = tokens.iter().position(|&token| token == "select")
    {
        tokens = &tokens[select..];
    }
    // A plain EXPLAIN runs nothing.
    let Some(&first) = tokens.first() else {
        return true;
    };
    let has_from = tokens.contains(&"from");
    match first {
        // WITH [RECURSIVE] name [(columns)] AS [[NOT] MATERIALIZED] (
        "with" => {
            let has_body = tokens
                .windows(2)
                .any(|pair| matches!(pair, ["as", "(" | "not" | "materialized"]));
            has_body && has_from && tokens.contains(&"select")
        }
        "select" if has_from => !is_prose(tokens),
        // "Select one for me": no query without a FROM names a bare word.
        "select" if !tokens.contains(&"(") => !tokens.windows(2).any(|pair| {
            is_free_name(pair[1])
                && !pair[1].starts_with("current")
                && !matches!(pair[0], "@" | "." | "as")
        }),
        _ => is_in(first, READ_FIRST),
    }
}

// Whether what stands before the first FROM has three names in a row outside parentheses, as a
// sentence does and a select list doesn't.
fn is_prose(tokens: &[&str]) -> bool {
    let (mut run, mut depth) = (0, 0_i64);
    for pair in tokens[1..].windows(2) {
        let (token, after) = (pair[0], pair[1]);
        match token {
            "from" => return false,
            "(" => depth += 1,
            ")" => depth -= 1,
            _ => {}
        }
        let is_top = token == "top" && (after == "(" || after.starts_with(is_digit));
        run = if is_free_name(token) && depth <= 0 && !is_top {
            run + 1
        } else {
            0
        };
        if run == 3 {
            return true;
        }
    }
    false
}

// A name that isn't quoted, nor a word a select list holds.
fn is_free_name(token: &str) -> bool {
    is_name(token) && !is_in(token, LIST_WORDS) && token != QUOTED
}

fn is_in(token: &str, words: &[&str]) -> bool {
    words.contains(&token)
}

fn is_name(token: &str) -> bool {
    token.starts_with(|c| is_letter(c) || c == '_')
}

// The classes below are Python's, which the rule is written in.

fn is_word(c: char) -> bool {
    is_letter(c)
        || c == '_'
        || is_digit(c)
        || (!c.is_ascii()
            && matches!(
                get_general_category(c),
                GeneralCategory::LetterNumber | GeneralCategory::OtherNumber
            ))
}

fn is_letter(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphabetic();
    }
    matches!(
        get_general_category(c),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
    )
}

fn is_digit(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_digit();
    }
    get_general_category(c) == GeneralCategory::DecimalNumber
}

fn is_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}
