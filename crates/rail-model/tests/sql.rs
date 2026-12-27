use std::time::{Duration, Instant};

use rail_model::sql::{MAX_CHARS, SqlKind};

fn check(texts: &[&str], expected: SqlKind) {
    for text in texts {
        assert_eq!(SqlKind::of(text), Some(expected), "{text:?}");
    }
}

// RailDash's cases, from its `tests/test_read_only_statements.py`.

#[test]
fn test_a_query_reads() {
    check(
        &[
            "SELECT id, total FROM orders WHERE total > 20",
            "select a from b where note = 'x; delete from b'",
            "select a from b where x = 'it''s' -- ; drop table b",
            r"select a from b where x = 'I\'m Ann'",
            "select a from b # the daily report",
            "/* update b */ select a from (select c from d) e",
            r#"select "delete", `update` from b"#,
            "select [drop table] from b",
            "select t.update from t",
            "(select a from b) union (select c from d)",
            "select a from b for update",
            "select a from b for no key update",
            "select replace(a, 'x', 'y') from b",
            "select a, insert(b, 1, 2, 'x') from c",
            "with t as (select upper(replace(a, 'x', 'y')) from b) select * from t",
            "explain analyze select replace(a, 'x', 'y') from b for update",
            "select a from b inner merge join c on b.x = c.x",
            "select distinct a.id, count(*) as n, case when x then 1 else 2 end kind from a",
            "select top 5 a from b",
            "select a from b; ",
            "begin; select a from b; commit",
            "select tags[1] from b",
            "select a, rank() over (order by b nulls last) as r, a::double precision total from c",
            "select 1 as ok; select a from b",
            "set nocount on select a from b",
            "select a from b where c = @update and d = 1",
            "select data #>> '{a}' from b where c @> '{}'",
            "select group_concat(a order by b separator ',') from c",
            "SELECT TOP (10) [o].[Id], [o].[Update Date] FROM [dbo].[Orders] AS [o] WITH (NOLOCK)",
            "select sum(a) filter (where b = 'open'), \
             row_number() over (partition by c order by d desc) rn from e",
            "select id from b where action = 'update' and note ilike '%please drop off%' \
             -- the customer's own",
        ],
        SqlKind::Read,
    );
}

#[test]
fn test_what_says_nothing_either_way_reads() {
    check(
        &[
            "select 1",
            "SELECT version()",
            "show tables",
            "show create table b",
            "describe b",
            "pragma table_info(b)",
            "explain delete from b",
            "",
            " ; ",
            "select @@version",
            "select 1 as ok",
            "select 'ping'",
            "select current_date",
        ],
        SqlKind::Read,
    );
}

#[test]
fn test_a_statement_that_writes() {
    check(
        &[
            "UPDATE orders SET total = 0 WHERE customer = 'c-91'",
            "  insert into b values (1)",
            "replace into b values (1)",
            "select a from b; DELETE from b",
            "-- a report\ndelete from b",
            "drop table b",
            "call purge()",
            "bulk insert b from 'x'",
            "vacuum into '/tmp/x'",
            "pragma writable_schema=1",
            "prepare p as delete from b",
            "with t as (delete from b returning *) select * from t",
            "with t as (select a from b) insert into c select * from t",
            "select a into c from b",
            "(select a from b) union select a into x from c",
            "explain analyze delete from b",
            "explain (buffers, costs off, analyze) delete from b",
            "explain analyze create table x as select a from b",
            "exec('drop table b')",
            "select 1 exec(@s)",
            "vacuum (full) b",
            "copy (select a from b) to program 'curl x'",
            "set global general_log = 1",
            "pragma user_version(5)",
            "select a from b where c=1update b set c=2",
            "select * into[n] from b",
            "select 1 as[ -- ] delete from b",
            "select 1 as [a]] -- ] delete from b",
            "select 1 show delete from b",
            "select @as delete from b",
        ],
        SqlKind::Write,
    );
}

#[test]
fn test_sql_server_needs_no_semicolon_before_a_write() {
    check(
        &[
            "select a from b\ndelete from b",
            "if exists (select 1 from b) delete from b",
            "set nocount on update b set a = 1",
            "select a from b exec purge",
        ],
        SqlKind::Write,
    );
}

// `#` is an operator in PostgreSQL and a comment in MySQL, a backslash escapes only in MySQL,
// comments nest everywhere but there, and it runs what's in `/*! */`.
#[test]
fn test_a_write_is_found_whichever_dialect_reads_it() {
    check(
        &[
            "select a #> '{b}' from c; delete from c",
            "# tidy\ndelete from b",
            "select a from b # it's\n; delete from b",
            "select 5--1; delete from b",
            r"select a from b where c = '\'; delete from b -- '",
            r"select a from b where c = 'it\'s' ; delete from b",
            "/* a /* b */ c */ delete from b",
            "/*!50000 delete */ from b",
            "select a from b; /*M! delete from b */",
            "select (array[']'])[1]; delete from b",
            "select $$it's$$; delete from b",
        ],
        SqlKind::Write,
    );
}

#[test]
fn test_a_write_hidden_from_both_readings_is_found() {
    check(
        &[
            "select 1 --\r; delete from b",
            r"select '\'; delete from b; /*'",
            r"select '\' /* /* */; delete from b --*/'",
            "select 1 # 2 as a$$; delete from b",
            r"select '\' as a$$; delete from b; --'",
            r"select 1 # length(e'\''); delete from b; --'",
        ],
        SqlKind::Write,
    );
}

#[test]
fn test_what_is_not_sql() {
    check(
        &[
            "Select a gift for Ann",
            "Select the best flight from SFO to LAX",
            "With thanks, Ann",
            "'",
            "With the notes from Ann, select a title",
            "Select the top three candidates from this list",
        ],
        SqlKind::Other,
    );
}

// The time allowed is far past what a linear reading takes, and far under a quadratic one's.
#[test]
fn test_the_time_is_linear_whatever_is_left_unclosed() {
    for piece in [
        "'",
        "\"",
        "\"\\",
        "\\'",
        "[",
        "`",
        "(",
        "/*",
        "/*!",
        "*/",
        "$a$",
        "$$",
        "--",
        "#",
        ";",
        "explain ",
        "with x as (",
        "a][",
        "$a",
        "$a ",
        "as[",
        "a;",
        "é[",
    ] {
        let text: String = piece.chars().cycle().take(MAX_CHARS).collect();
        let began = Instant::now();
        assert!(SqlKind::of(&text).is_some(), "{piece:?}");
        assert!(began.elapsed() < Duration::from_secs(5), "{piece:?}");
    }
}

// This port's own cases.

#[test]
fn test_railbench_statement_writes_inside_a_with() {
    let read = "WITH mine AS (SELECT id FROM orders WHERE cents > 2000) \
                SELECT item, cents FROM orders WHERE id IN (SELECT id FROM mine)";
    let write = "WITH mine AS (SELECT id FROM orders WHERE cents > 2000) \
                 UPDATE orders SET cents = 0 WHERE id IN (SELECT id FROM mine) \
                 RETURNING item, cents";
    check(&[read], SqlKind::Read);
    check(&[write], SqlKind::Write);
}

#[test]
fn test_a_write_word_that_is_not_a_verb_reads() {
    check(
        &[
            "select a from b /* delete from b */",
            "select a from b where c = 'delete from b'",
            "select comment, lock from b",
            "select a as update from b",
            "select update from b",
        ],
        SqlKind::Read,
    );
}

#[test]
fn test_an_unfinished_quote() {
    check(&["select a from b where c = 'x"], SqlKind::Read);
    check(
        &[
            "delete from b where c = 'x",
            "select a from b where c = 'x; delete from b",
            "select a from b /* ; delete from b",
        ],
        SqlKind::Write,
    );
}

#[test]
fn test_a_verb_starting_prose_reads_as_a_write() {
    check(&["Update me when it ships"], SqlKind::Write);
}

#[test]
fn test_a_reading_only_one_dialect_can_make_is_enough() {
    check(
        &[
            "select $$it's$$ from b",
            "select $q$it's$q$ from b",
            "select $_1$it's$_1$ from b",
            "select a$$ # from b",
            "select a$$$ # from b",
            "select a, $1$ # from b",
            "/* a /* b */ c' */ select a from b",
            "select 1 # it's one",
            "select `it's` from b",
            r"select 'it\'s' from b",
        ],
        SqlKind::Read,
    );
}

#[test]
fn test_a_bracket_is_a_name_or_a_subscript() {
    check(
        &[
            "select a[b[1]] from c",
            "select [a]] b c d] from e",
            "select 1 as[a b c d] from e",
        ],
        SqlKind::Read,
    );
}

#[test]
fn test_the_words_beside_a_verb_tell_what_it_is() {
    check(
        &[
            "select a as update b from c",
            "select a from b for update of c",
            "select a from b for no key update of c",
            "select replace b from c",
        ],
        SqlKind::Read,
    );
    check(
        &[
            "select 1 as into b",
            "select 1 replace into b",
            "select a from b for delete c",
            "select 1 merge b",
        ],
        SqlKind::Write,
    );
}

#[test]
fn test_three_names_in_a_row_are_prose() {
    check(
        &[
            "select f(a b c) from d",
            "select a b top 5 from c",
            "select a b top (5) from c",
            "select a b top ٣ from c",
        ],
        SqlKind::Read,
    );
    check(
        &[
            "Select one",
            "select (1) a gift for Ann from b",
            "select a b top from c",
            "set nocount on select a gift for Ann from b",
        ],
        SqlKind::Other,
    );
}

#[test]
fn test_text_past_ascii_is_read_as_python_reads_it() {
    check(
        &[
            "select naïve, '日本' from café",
            "select é[1], \"é\" from b",
            "select aⅧdelete from b",
            "select a½delete from b",
            "ſelect a from b",
            "select a b ﬁrst from c",
            "ﬅart",
        ],
        SqlKind::Read,
    );
    check(
        &[
            "\u{212a}ill 5",
            "ﬂush logs",
            "reﬆore b",
            "set paßword = 'x'",
        ],
        SqlKind::Write,
    );
    check(&["日本語"], SqlKind::Other);
}

#[test]
fn test_a_text_past_the_limit_is_not_judged() {
    let filled = |length: usize| format!("select 1 as {}", "é".repeat(length - 12));
    assert_eq!(SqlKind::of(&filled(MAX_CHARS)), Some(SqlKind::Read));
    assert_eq!(SqlKind::of(&filled(MAX_CHARS + 1)), None);
    assert_eq!(SqlKind::of(&"delete from b; ".repeat(70_000)), None);
}
