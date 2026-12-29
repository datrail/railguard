use std::time::{Duration, Instant};

use rail_model::sql::{MAX_CHARS, SqlKind};

fn check(texts: &[&str], expected: SqlKind) {
    for text in texts {
        assert_eq!(SqlKind::of(text), Some(expected), "{text:?}");
    }
}

// `statement`, with each of `words` in turn where it says `WORD`.
fn check_each(words: &str, statement: &str, expected: SqlKind) {
    for word in words.split_whitespace() {
        check(&[&statement.replace("WORD", word)], expected);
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
            "set session a = 1, b = 2",
            "set @@session.a = 1",
            "set @old = @@global.sql_mode",
            "set @a = 1, @b = @@global.c",
            "set search_path = a, global",
            "set @a = concat(b, global c)",
            "set a = 1 select b, global c from d",
            "set @@global = 1",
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
            "set @@global.general_log = 1",
            "SET @@GLOBAL . a = 1",
            "set persist_only a = 1",
            "set @@persist_only.a = 1",
            "set session a = 1, global b = 2",
            "set @old = @@sql_mode, @@global.sql_mode = ''",
            "set @a = f(1, 2), persist b = 2",
            "set @a = (select 1), global b = 2",
            "set password = 'x'",
            "set @a = 1, password := 'x'",
            "set @a = 1, password = 'x'",
            "set @select = 1, global b = 2",
            "set password for ann = 'x'",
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
fn test_each_statement_that_writes_is_told_by_its_first_word() {
    check_each(
        "insert update delete merge drop alter create truncate grant revoke exec execute \
         replace upsert rename copy load call do comment refresh reassign import prepare vacuum \
         attach detach deny bulk reindex optimize install uninstall backup restore dbcc kill \
         shutdown lock flush disable",
        "WORD b",
        SqlKind::Write,
    );
    check_each(
        "global persist persist_only password",
        "set WORD a = 1",
        SqlKind::Write,
    );
}

#[test]
fn test_a_verb_writes_anywhere_or_as_a_first_word_only() {
    check_each(
        "insert update delete merge drop alter create truncate grant revoke exec execute",
        "begin WORD c",
        SqlKind::Write,
    );
    // No row for `replace`: past the first word it's told by the `into` after it.
    check_each(
        "upsert rename copy load call do comment refresh reassign import prepare vacuum attach \
         detach deny bulk reindex optimize install uninstall backup restore dbcc kill shutdown \
         lock flush disable",
        "select a from WORD b",
        SqlKind::Read,
    );
}

// No row for `values` or `declare`: no statement a person would write tells them apart.
#[test]
fn test_what_explain_analyze_runs_is_told_by_its_first_word() {
    check(
        &[
            "explain analyze refresh materialized view b",
            "explain analyze replace into b values (1)",
        ],
        SqlKind::Write,
    );
    check(
        &["explain analyze table b", "explain analyze with b"],
        SqlKind::Other,
    );
}

#[test]
fn test_a_write_word_that_is_not_a_verb_reads() {
    check(
        &[
            "select a from b /* delete from b */",
            "select a from b where c = 'delete from b'",
            "select \"x; delete from b\" from c",
            "select comment, lock from b",
            "select a as update from b",
            "select update from b",
            "select exec from b",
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
            "select 1 as [b\n; delete from c",
        ],
        SqlKind::Write,
    );
}

#[test]
fn test_a_verb_starting_prose_reads_as_a_write() {
    check(
        &["Update me when it ships", "Into the woods"],
        SqlKind::Write,
    );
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
            "SELECT a FROM[b; drop table c]",
            "select [] from b",
        ],
        SqlKind::Read,
    );
    check(
        &[
            "select a(b)[1; delete from c] from d",
            "select a[1][b; drop table c] from d",
        ],
        SqlKind::Write,
    );
    check_each(
        "as into from join table merge delete update insert select",
        "explain WORD[a; drop table b]",
        SqlKind::Read,
    );
}

#[test]
fn test_where_a_string_ends() {
    check(
        &[
            "select a from b where c = '' and d = 'x; drop table b'",
            "select a from b where c = 'it''' and d = 'x; drop table b'",
            "select a from b where c in ('x','drop table b')",
            r"select 'I\'', 'it is' from b",
        ],
        SqlKind::Read,
    );
    check(&[r"select 'x; delete from b \'[''"], SqlKind::Write);
}

#[test]
fn test_a_text_can_end_where_something_opens() {
    check(
        &[
            "select 1 `",
            "select 1 [",
            "select 1 [a]]",
            "select 1 $$",
            "select 1 /*!",
            "select 1 /*M!",
        ],
        SqlKind::Read,
    );
}

#[test]
fn test_where_a_comment_of_the_other_dialects_ends() {
    check(&["--note\nshutdown"], SqlKind::Write);
    check(
        &[
            "/*/ delete from b */",
            "/**/ select data #>> '{a}' from b",
            "/* /**/ a */ select 1",
            "/* /*/ a */ b */ select data #>> '{a}' from c",
        ],
        SqlKind::Read,
    );
}

#[test]
fn test_where_a_comment_of_mysql_ends() {
    check(
        &[
            "select 1 --\t; delete from b",
            "select 1 # it's one\r more",
            "select 'drop table b' --",
            "/*/* it's */ select a from b",
        ],
        SqlKind::Read,
    );
    check(
        &[
            "set /*!50000 global */ a = 1",
            "set /*M!50000 global */ a = 1",
        ],
        SqlKind::Write,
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
            "select :delete b from c",
            "select a from b merge union select c from d",
            "select t.delete b from t",
        ],
        SqlKind::Read,
    );
    check(
        &[
            "select 1 as into b",
            "select 1 replace into b",
            "select a from b for delete c",
            "select 1 merge b",
            "explain analyse delete from b",
            "select 1 execute(@s)",
            "select 1 exec @s",
            "select 1 replace into @b",
            "select a from b key update c",
            "select a from b update union",
        ],
        SqlKind::Write,
    );
}

#[test]
fn test_a_with_reads_when_it_holds_a_query() {
    check(
        &[
            "with t as materialized (select a from b) select a from t",
            "with t as not materialized (select a from b) select a from t",
        ],
        SqlKind::Read,
    );
    check(
        &[
            "with thanks as (a note) from Ann",
            "with t as (select 1) select 2",
        ],
        SqlKind::Other,
    );
}

#[test]
fn test_a_select_without_a_from_reads_a_variable() {
    check(
        &["select current_user", "select @@session.sql_mode"],
        SqlKind::Read,
    );
}

#[test]
fn test_three_names_in_a_row_are_prose() {
    check(
        &[
            "select f(a b c) from d",
            "select f((a) b c d) from e",
            "select a from",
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
            "select ) a gift for Ann from b",
            "select _a _b _c from d",
            "Select the best gift from",
            "Select our best gifts (5) from this list",
            "set nocount on select a gift for Ann from b",
        ],
        SqlKind::Other,
    );
}

#[test]
fn test_each_word_of_a_select_list_breaks_a_run_of_names() {
    // No row for `from`: the first one ends the list, whether or not it's a word of one.
    check_each(
        "select distinct all as case when then else end and or not null is in like ilike between \
         exists interval over partition by order asc desc rows range filter where within group at \
         time zone date timestamp true false collate percent ties with separator nulls first last \
         ignore respect regexp rlike similar to div mod using double precision unsigned signed \
         varying distinctrow",
        "select a b WORD c from d",
        SqlKind::Read,
    );
}

#[test]
fn test_each_statement_that_reads_is_told_by_its_first_word() {
    check_each(
        "show describe desc pragma values set use begin start commit rollback end declare \
         savepoint release reset if",
        "WORD b",
        SqlKind::Read,
    );
    check(&["set"], SqlKind::Read);
    check_each(
        "table_info table_xinfo table_list index_list index_info index_xinfo foreign_key_list \
         foreign_key_check integrity_check quick_check",
        "pragma WORD(b)",
        SqlKind::Read,
    );
}

#[test]
fn test_a_select_after_a_statement_with_no_semicolon_can_be_prose() {
    check_each(
        "set declare begin if",
        "WORD 1=1 select a gift for Ann from b",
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
            "select ½delete from b",
            "select Ⅷ Ⅷ Ⅷ from b",
            "select\u{3000}a from b",
            "select $\u{3000}a from b",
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
            "set paẞword = 'x'",
            "set\u{1c}global a = 1",
        ],
        SqlKind::Write,
    );
    check(
        &[
            "日本語",
            "select $é$it's$é$ from b",
            "select É Ü Ö from b",
            "select é ü ö from b",
            "select ǅ ǈ ǋ from b",
            "select ʰ ʲ ʷ from b",
        ],
        SqlKind::Other,
    );
}

#[test]
fn test_a_text_past_the_limit_is_not_judged() {
    let filled = |length: usize| format!("select 1 as {}", "é".repeat(length - 12));
    assert_eq!(SqlKind::of(&filled(MAX_CHARS)), Some(SqlKind::Read));
    assert_eq!(SqlKind::of(&filled(MAX_CHARS + 1)), None);
    assert_eq!(SqlKind::of(&"delete from b; ".repeat(70_000)), None);
}
