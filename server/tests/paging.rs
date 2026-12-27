mod common;

use common::{Output, TestDb, both, collect, run};
use rustgres::pg::{
    event::{FailKind, Tx},
    registry::{Limits, Registry},
    session::{Options, RowCells, Session},
};
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::mpsc, time::sleep};

const MILLION: &str = "select g from generate_series(1,1000000) g";

fn result_id(out: &Output) -> u64 {
    out.one("columns")["resultId"].as_u64().unwrap()
}

async fn rows(s: &Session, id: u64, offset: u64) -> Output {
    collect(|out| s.rows(id, offset, out)).await
}

fn failure(out: &Output) -> &str {
    out.one("failed")["error"]["kind"].as_str().unwrap()
}

/// States of other backends in the test database.
async fn backends(db: &TestDb) -> Vec<String> {
    let sql = "select coalesce(state, '') from pg_stat_activity
               where datname = current_database() and application_name = 'Rustgres'";
    let rows = db.client().await.query(sql, &[]).await.unwrap();
    rows.iter().map(|r| r.get(0)).collect()
}

async fn eventually<F: Future<Output = bool>>(check: impl Fn() -> F) {
    let started = Instant::now();
    while !check().await {
        assert!(started.elapsed() < Duration::from_secs(4), "condition not reached in 4 s");
        sleep(Duration::from_millis(20)).await;
    }
}

fn registry(cursor_ms: u64, session_ms: u64) -> Registry {
    Registry::new(Limits {
        cursor_idle: Duration::from_millis(cursor_ms),
        session_idle: Duration::from_millis(session_ms),
        ..Limits::default()
    })
}

#[tokio::test]
async fn rows_at_any_offset() {
    both(|db| async move {
        let s = db.session().await;
        let id = result_id(&run(&s, MILLION).await.ok());
        let out = rows(&s, id, 999_800).await.ok();
        assert_eq!(out.rows().len(), 200);
        assert_eq!(out.rows()[199], &json!(["1000000"]));
        assert_eq!(out.one("done")["end"], "all");
        let out = rows(&s, id, 0).await.ok();
        assert_eq!(out.rows()[0], &json!(["1"]));
        assert_eq!(out.one("done")["end"], "more");
        assert_eq!(rows(&s, id, 2_000_000).await.ok().rows().len(), 0);
    })
    .await;
}

#[tokio::test]
async fn count_reads_to_end() {
    both(|db| async move {
        let s = db.session().await;
        let id = result_id(&run(&s, MILLION).await.ok());
        assert_eq!(s.count(id).await.unwrap(), 1_000_000);
        assert_eq!(rows(&s, id, 0).await.ok().rows()[0], &json!(["1"]));
    })
    .await;
}

#[tokio::test]
async fn cell_returns_full_value() {
    both(|db| async move {
        let s = db.session().await;
        let sql = "select g, repeat('é', 6000), null from generate_series(1,600) g";
        let id = result_id(&run(&s, sql).await.ok());
        assert_eq!(s.cell(id, 0, 1).await.unwrap().unwrap(), "é".repeat(6000));
        assert_eq!(s.cell(id, 599, 0).await.unwrap().as_deref(), Some("600"));
        assert_eq!(s.cell(id, 0, 2).await.unwrap(), None);
        assert_eq!(s.cell(id, 600, 0).await.unwrap_err().kind, FailKind::Rejected);
        assert_eq!(s.cell(id, 0, 3).await.unwrap_err().kind, FailKind::Rejected);
    })
    .await;
}

fn wanted(list: &[(u64, &[usize])]) -> Vec<RowCells> {
    list.iter().map(|(row, columns)| RowCells { row: *row, columns: columns.to_vec() }).collect()
}

#[tokio::test]
async fn cells_returns_full_values_in_the_order_asked() {
    both(|db| async move {
        let s = db.session().await;
        let sql = "select g, repeat('é', 6000) || g, null, '' from generate_series(1,600) g";
        let id = result_id(&run(&s, sql).await.ok());
        let long = |row: u64| Some(format!("{}{row}", "é".repeat(6000)));
        let values =
            s.cells(id, &wanted(&[(599, &[1, 0]), (0, &[2, 3, 1]), (4, &[]), (0, &[0])])).await;
        assert_eq!(
            values.unwrap(),
            [
                vec![long(600), Some("600".into())],
                vec![None, Some(String::new()), long(1)],
                vec![],
                vec![Some("1".into())],
            ]
        );
        assert!(s.cells(id, &[]).await.unwrap().is_empty());
        for missing in [(600, &[0]), (0, &[4]), (u64::MAX, &[0]), (i32::MAX as u64, &[0])] {
            let some = wanted(&[(0, &[0]), (missing.0, missing.1), (1, &[0])]);
            let fail = s.cells(id, &some).await.unwrap_err();
            assert_eq!(
                (fail.kind, &*fail.message),
                (FailKind::Rejected, "The result has no such cell.")
            );
        }
        // The result is as good as before.
        assert_eq!(rows(&s, id, 500).await.ok().rows().len(), 100);
        run(&s, "select 1").await.ok();
        assert_eq!(s.cells(id, &wanted(&[(0, &[0])])).await.unwrap_err().kind, FailKind::Expired);
    })
    .await;
}

#[tokio::test]
async fn cells_has_limits() {
    both(|db| async move {
        let s = db.session().await;
        let megabyte = "select g, repeat('x', 1048576) from generate_series(1,501) g";
        let id = result_id(&run(&s, megabyte).await.ok());
        let first = |rows: u64, column: usize| -> Vec<RowCells> {
            (0..rows).map(|row| RowCells { row, columns: vec![column] }).collect()
        };
        assert_eq!(s.cells(id, &first(500, 0)).await.unwrap()[499], [Some("500".into())]);
        assert_eq!(s.cells(id, &first(501, 0)).await.unwrap_err().kind, FailKind::Rejected);
        let one_row = wanted(&[(0, &[0; 501])]);
        assert_eq!(s.cells(id, &one_row).await.unwrap_err().kind, FailKind::Rejected);
        let no_columns = vec![RowCells { row: 0, columns: vec![] }; 501];
        assert_eq!(s.cells(id, &no_columns).await.unwrap_err().kind, FailKind::Rejected);
        assert_eq!(s.cells(id, &first(10, 1)).await.unwrap().len(), 10);
        let fail = s.cells(id, &first(11, 1)).await.unwrap_err();
        assert_eq!(fail.kind, FailKind::Rejected);
        assert!(fail.message.contains("10 MB"), "{}", fail.message);
        assert_eq!(rows(&s, id, 500).await.ok().rows().len(), 1);
    })
    .await;
}

/// A mistake or a cancel must not cost the user's transaction more than reading a page does.
#[tokio::test]
async fn cells_keeps_an_open_transaction() {
    both(|db| async move {
        let s = db.session().await;
        run(&s, "begin; create table t(x int)").await.ok();
        let id = result_id(&run(&s, "select g from generate_series(1,600) g").await.ok());
        s.cells(id, &wanted(&[(9999, &[0])])).await.unwrap_err();
        s.cells(id, &wanted(&[(0, &[0; 501])])).await.unwrap_err();
        assert_eq!(s.cells(id, &wanted(&[(9, &[0])])).await.unwrap(), [[Some("10".into())]]);
        assert_eq!(s.tx(), Tx::Open);
        run(&s, "select * from t").await.ok();
    })
    .await;
}

/// The values may be further than any row so far, so reading them can take long and can fail.
#[tokio::test]
async fn cells_that_cannot_be_read_leave_the_tab_usable() {
    both(|db| async move {
        let s = db.session().await;
        let slow =
            "select g, case when g > 500 then pg_sleep(30) end from generate_series(1,600) g";
        let id = result_id(&run(&s, slow).await.ok());
        let last = wanted(&[(599, &[0])]);
        let (read, ()) = tokio::join!(s.cells(id, &last), async {
            sleep(Duration::from_millis(200)).await;
            s.cancel().await.unwrap();
        });
        assert_eq!(read.unwrap_err().kind, FailKind::Cancelled);
        assert_eq!(s.tx(), Tx::Auto);
        assert_eq!(failure(&rows(&s, id, 0).await), "expired");
        run(&s, "select 1").await.ok();

        run(&s, "begin").await.ok();
        let id =
            result_id(&run(&s, "select 1 / (g - 550) from generate_series(1,600) g").await.ok());
        assert_eq!(s.cells(id, &last).await.unwrap_err().sqlstate.as_deref(), Some("22012"));
        assert_eq!(s.tx(), Tx::Failed);
        assert_eq!(s.cells(id, &last).await.unwrap_err().kind, FailKind::Expired);
        run(&s, "rollback").await.ok();
        run(&s, "select 1").await.ok();
    })
    .await;
}

#[tokio::test]
async fn new_run_expires_old_result() {
    both(|db| async move {
        let s = db.session().await;
        let id = result_id(&run(&s, MILLION).await.ok());
        run(&s, "select 1").await.ok();
        assert_eq!(failure(&rows(&s, id, 0).await), "expired");
        assert_eq!(s.count(id).await.unwrap_err().kind, FailKind::Expired);
        assert_eq!(s.cell(id, 0, 0).await.unwrap_err().kind, FailKind::Expired);
    })
    .await;
}

/// Postgres works out a cursor's rows again when it moves back, unless told to keep them.
#[tokio::test]
async fn functions_run_once_for_each_row() {
    both(|db| async move {
        let s = db.session().await;
        run(
            &s,
            r#"create sequence calls; create schema "Odd s";
               create function "Odd s"."Side Effect"(n int) returns int language plpgsql
                   as 'begin perform nextval(''public.calls''); return n; end';
               create view chance as select g, random() as r from generate_series(1, 1200) g"#,
        )
        .await
        .ok();
        for sql in [
            "select g, random() from generate_series(1, 1200) g",
            "select * from chance -- a view hides the function",
            "values (1, random()), (2, random())",
            "select 1 a, 2 a, 'x', gen_random_uuid() from generate_series(1, 1200) order by 4 desc",
        ] {
            let first = run(&s, sql).await.ok();
            if first.one("done")["open"] == true {
                let id = result_id(&first);
                rows(&s, id, 500).await.ok();
                assert_eq!(rows(&s, id, 0).await.ok().rows(), first.rows(), "{sql}");
            }
        }
        let sql = r#"select "Odd s"."Side Effect"(g) from generate_series(1, 1200) g"#;
        let id = result_id(&run(&s, sql).await.ok());
        assert_eq!(s.count(id).await.unwrap(), 1200);
        rows(&s, id, 0).await.ok();
        let calls = run(&s, "select last_value from calls").await.ok();
        assert_eq!(calls.rows()[0][0], "1200");

        // Errors found while planning are still reported once, and leave the session usable.
        assert_eq!(run(&s, "select 1 / 0").await.one("failed")["error"]["sqlstate"], "22012");
        run(&s, "select 1").await.ok();
    })
    .await;
}

/// A plan shows an operator or a cast without the name of its function.
#[tokio::test]
async fn volatile_operators_and_casts_run_once_for_each_row() {
    both(|db| async move {
        let s = db.session().await;
        run(
            &s,
            r#"create function noisy(int, int) returns float8 language plpgsql
                   as 'begin return random(); end';
               create function noisy(int) returns float8 language plpgsql
                   as 'begin return random(); end';
               create operator <~> (leftarg = int, rightarg = int, function = noisy);
               create operator @# (rightarg = int, function = noisy);
               create schema other;
               create operator other.<~> (leftarg = int, rightarg = int, function = public.noisy);
               create type drawn as (v float8);
               create function boxed(int) returns drawn language plpgsql
                   as 'begin return row(random())::drawn; end';
               create cast (int as drawn) with function boxed(int);
               create type num as (v int);
               create function plus(num, num) returns float8 language plpgsql
                   as 'begin return random(); end';
               create operator + (leftarg = num, rightarg = num, function = plus);
               create view chance as select g <~> 1 from generate_series(1, 1200) g;
               create function same(int, int) returns int language plpgsql stable
                   as 'begin return $1; end';
               create operator <@@> (leftarg = int, rightarg = int, function = same)"#,
        )
        .await
        .ok();
        for value in [
            "g <~> 1",
            "@# g",
            "g operator(other.<~>) 1",
            "g::drawn",
            "1 - (@# g)",
            "row(g)::num + row(g)::num",
        ] {
            let sql = format!("select g, {value} from generate_series(1, 1200) g");
            stays_the_same(&s, &sql).await;
            stays_the_same(&s, &format!("begin; {sql}")).await;
            run(&s, "rollback").await.ok();
        }
        stays_the_same(&s, "select * from chance").await;

        // Rows that need not be kept are not, as the query of the cursor tells.
        for (value, kept) in [("g - 1", "f"), ("g <@@> 1", "f"), ("g::text", "f"), ("g <~> 1", "t")] {
            let sql = format!(
                "select statement like '%MATERIAL' || 'IZED%', {value} from pg_cursors, generate_series(1, 2) g"
            );
            assert_eq!(run(&s, &sql).await.ok().rows()[0][0], kept, "{value}");
        }
        // They are still worked out only when they are read, or this would fail.
        run(&s, "select g <~> 1, 1 / (601 - g) from generate_series(1, 1200) g").await.ok();
    })
    .await;
}

/// Reads another page, and expects the first one to be as it was.
async fn stays_the_same(s: &Session, sql: &str) {
    let first = run(s, sql).await.ok();
    let id = result_id(&first);
    rows(s, id, 500).await.ok();
    assert_eq!(rows(s, id, 0).await.ok().rows(), first.rows(), "{sql}");
}

#[tokio::test]
async fn paging_works_inside_a_user_transaction() {
    both(|db| async move {
        let s = db.session().await;
        run(&s, "begin; create table t as select generate_series(1,600) a").await.ok();
        let id = result_id(&run(&s, "select * from t").await.ok());
        assert_eq!(rows(&s, id, 500).await.ok().rows().len(), 100);
        run(&s, "select * from t").await.ok();
        run(&s, "rollback").await.ok();
        assert!(run(&s, "select * from t").await.all("failed").len() == 1);
    })
    .await;
}

#[tokio::test]
async fn cancel_stops_pg_sleep() {
    both(|db| async move {
        let s = db.session().await;
        let started = Instant::now();
        let (out, ()) = tokio::join!(run(&s, "select pg_sleep(30)"), async {
            sleep(Duration::from_millis(200)).await;
            s.cancel().await.unwrap();
        });
        assert_eq!(out.one("failed")["error"]["sqlstate"], "57014");
        assert!(started.elapsed() < Duration::from_secs(2));
        s.cancel().await.unwrap(); // nothing runs, so this must not harm the next statement
        run(&s, "select pg_sleep(0.1)").await.ok();
    })
    .await;
}

/// Postgres can deliver one cancel request twice, so a copy may arrive during the clean-up.
#[tokio::test]
async fn repeated_cancels_leave_no_failed_transaction() {
    both(|db| async move {
        let s = db.session().await;
        for _ in 0..10 {
            let (out, ()) = tokio::join!(run(&s, "select pg_sleep(30)"), async {
                sleep(Duration::from_millis(50)).await;
                let cancels = (0..12).map(|_| s.cancel());
                futures_util::future::join_all(cancels).await;
            });
            assert_eq!(out.one("failed")["error"]["sqlstate"], "57014");
            sleep(Duration::from_millis(50)).await;
            run(&s, "select 1").await.ok();
        }
    })
    .await;
}

#[tokio::test]
async fn cancel_during_paging_recovers() {
    both(|db| async move {
        let s = db.session().await;
        let sql = "select g, case when g > 500 then pg_sleep(30) end from generate_series(1,600) g";
        let id = result_id(&run(&s, sql).await.ok());
        let (out, ()) = tokio::join!(rows(&s, id, 500), async {
            sleep(Duration::from_millis(200)).await;
            s.cancel().await.unwrap();
        });
        assert_eq!(out.one("failed")["error"]["sqlstate"], "57014");
        assert_eq!(s.tx(), Tx::Auto);
        assert_eq!(failure(&rows(&s, id, 0).await), "expired");
        run(&s, "select 1").await.ok();
    })
    .await;
}

#[tokio::test]
async fn dropped_receiver_cancels_query() {
    both(|db| async move {
        let s = db.session().await;
        for script in ["select pg_sleep(30)", "do $$ begin perform pg_sleep(30); end $$"] {
            let (sender, receiver) = mpsc::channel(64);
            let task = tokio::spawn({
                let s = s.clone();
                async move { s.run(script, Options::default(), sender).await }
            });
            sleep(Duration::from_millis(200)).await;
            assert_eq!(backends(&db).await, ["active"]);
            drop(receiver);
            eventually(|| async { backends(&db).await == ["idle"] }).await;
            task.await.unwrap();
            run(&s, "select 1").await.ok();
        }
    })
    .await;
}

#[tokio::test]
async fn abandoned_page_keeps_the_result() {
    both(|db| async move {
        let s = db.session().await;
        let id = result_id(&run(&s, MILLION).await.ok());
        let (sender, receiver) = mpsc::channel(1);
        drop(receiver);
        s.rows(id, 5000, sender).await;
        assert_eq!(rows(&s, id, 0).await.ok().rows()[0], &json!(["1"]));
    })
    .await;
}

#[tokio::test]
async fn idle_cursor_closes() {
    both(|db| async move {
        let r = registry(1000, 60_000);
        let s = r.get_or_open("tab", &db.config).await.unwrap();
        let id = result_id(&run(&s, MILLION).await.ok());
        assert_eq!(backends(&db).await, ["idle in transaction"]);
        eventually(|| async { backends(&db).await == ["idle"] }).await;
        assert_eq!(failure(&rows(&s, id, 0).await), "expired");

        run(&s, "begin").await.ok();
        let id = result_id(&run(&s, MILLION).await.ok());
        sleep(Duration::from_millis(1600)).await;
        assert_eq!(failure(&rows(&s, id, 0).await), "expired");
        assert_eq!(s.tx(), Tx::Open);
        run(&s, "commit").await.ok();
    })
    .await;
}

#[tokio::test]
async fn idle_session_rolls_back_unless_pinged() {
    both(|db| async move {
        db.client().await.batch_execute("create table t(a int)").await.unwrap();
        let r = registry(60_000, 1000);
        let idle = r.get_or_open("idle", &db.config).await.unwrap();
        let kept = r.get_or_open("kept", &db.config).await.unwrap();
        run(&idle, "begin; insert into t values (1)").await.ok();
        run(&kept, "begin; insert into t values (2)").await.ok();
        drop((idle, kept));
        for _ in 0..10 {
            sleep(Duration::from_millis(200)).await;
            r.ping(&["kept".into(), "unknown".into()]);
        }
        assert!(r.get("idle").is_none());
        run(&r.get("kept").unwrap(), "commit").await.ok();
        let row = db.client().await.query_one("select array_agg(a) from t", &[]).await.unwrap();
        assert_eq!(row.get::<_, Vec<i32>>(0), [2]);
    })
    .await;
}

#[tokio::test]
async fn closing_a_tab_stops_its_query() {
    both(|db| async move {
        let r = registry(60_000, 60_000);
        let s = r.get_or_open("tab", &db.config).await.unwrap();
        let task = tokio::spawn(async move { run(&s, "select pg_sleep(30)").await });
        sleep(Duration::from_millis(200)).await;
        r.close("tab").await;
        assert!(r.get("tab").is_none());
        task.await.unwrap();
        eventually(|| async { backends(&db).await.is_empty() }).await;
    })
    .await;
}

#[tokio::test]
async fn sessions_are_reused_only_for_the_same_connection() {
    both(|mut db| async move {
        let r = registry(60_000, 60_000);
        let first = r.get_or_open("tab", &db.config).await.unwrap();
        assert!(Arc::ptr_eq(&first, &r.get_or_open("tab", &db.config).await.unwrap()));
        db.config.read_only = true;
        assert!(!Arc::ptr_eq(&first, &r.get_or_open("tab", &db.config).await.unwrap()));
    })
    .await;
}

#[tokio::test]
async fn backend_termination_is_reported() {
    both(|db| async move {
        let r = registry(60_000, 60_000);
        let s = r.get_or_open("tab", &db.config).await.unwrap();
        run(&s, "set idle_in_transaction_session_timeout = 200").await.ok();
        let id = result_id(&run(&s, MILLION).await.ok());
        sleep(Duration::from_millis(600)).await;
        let started = Instant::now();
        let out = rows(&s, id, 500).await;
        assert_eq!(failure(&out), "connection");
        let message = out.one("failed")["error"]["message"].as_str().unwrap().to_owned();
        assert!(message.contains("idle-in-transaction"), "{message}");
        assert!(started.elapsed() < Duration::from_secs(2));

        let fresh = r.get_or_open("tab", &db.config).await.unwrap();
        run(&fresh, "begin").await.ok();
        db.client()
            .await
            .batch_execute(
                "select pg_terminate_backend(pid) from pg_stat_activity
                 where application_name = 'Rustgres' and datname = current_database()",
            )
            .await
            .unwrap();
        sleep(Duration::from_millis(100)).await;
        assert_eq!(failure(&run(&fresh, "select 1").await), "connection");
        assert_eq!(fresh.tx(), Tx::Auto);
        run(&r.get_or_open("tab", &db.config).await.unwrap(), "select 1").await.ok();
    })
    .await;
}

#[tokio::test]
async fn a_lost_transaction_is_reported_once() {
    both(|db| async move {
        let r = registry(60_000, 1000);
        let kill = "select pg_terminate_backend(pid) from pg_stat_activity
                    where application_name = 'Rustgres' and datname = current_database()";
        for lose_by_timeout in [false, true] {
            run(&r.get_or_open("tab", &db.config).await.unwrap(), "begin").await.ok();
            if lose_by_timeout {
                sleep(Duration::from_millis(1600)).await;
            } else {
                db.client().await.batch_execute(kill).await.unwrap();
                sleep(Duration::from_millis(100)).await;
            }
            let fail = r.get_or_open("tab", &db.config).await.err().unwrap();
            assert_eq!(fail.kind, FailKind::Connection);
            let fresh = r.get_or_open("tab", &db.config).await.unwrap();
            assert_eq!(run(&fresh, "select 1").await.ok().all("notice").len(), 0);
        }

        // Without a transaction, only a notice says that the connection is new.
        db.client().await.batch_execute(kill).await.unwrap();
        sleep(Duration::from_millis(100)).await;
        let s = r.get_or_open("tab", &db.config).await.unwrap();
        let out = run(&s, "select 1").await.ok();
        assert!(out.one("notice")["message"].as_str().unwrap().contains("reopened"));
        assert_eq!(run(&s, "select 1").await.ok().all("notice").len(), 0);
    })
    .await;
}

const WORK: &str = "create table done(n int);
    create function work(n int) returns int language plpgsql as
        'begin if n < 0 then raise division_by_zero; end if; insert into done values (n); return n; end'";

#[tokio::test]
async fn side_effects_of_a_select_run_in_full_and_are_kept() {
    both(|db| async move {
        let r = registry(60_000, 60_000);
        let s = r.get_or_open("tab", &db.config).await.unwrap();
        run(&s, WORK).await.ok();
        let done = async || -> i64 {
            db.client().await.query_one("select count(*) from done", &[]).await.unwrap().get(0)
        };
        let select = "select work(g) from generate_series(1, 1200) g";
        let id = result_id(&run(&s, select).await.ok());
        assert_eq!(done().await, 1200);
        // The result needs no open transaction, and still scrolls both ways.
        assert_eq!(backends(&db).await, ["idle"]);
        assert_eq!(rows(&s, id, 1000).await.ok().rows()[199], &json!(["1200"]));
        assert_eq!(rows(&s, id, 0).await.ok().rows()[0], &json!(["1"]));
        assert_eq!(s.count(id).await.unwrap(), 1200);
        assert_eq!(done().await, 1200);

        // Also when another statement follows.
        run(&s, &format!("{select}; select 1")).await.ok();
        assert_eq!(done().await, 2400);

        // A failure keeps nothing, like any failed statement.
        let out = run(&s, "select work(1000 - g) from generate_series(1, 1200) g").await;
        assert_eq!(out.one("failed")["error"]["sqlstate"], "22012");
        assert_eq!((done().await, s.tx()), (2400, Tx::Auto));
        assert_eq!(run(&s, "select 1").await.ok().all("notice").len(), 0);

        // The user's own transaction decides.
        run(&s, &format!("begin; {select}")).await.ok();
        assert_eq!(run(&s, "select count(*) from done").await.ok().rows()[0], &json!(["3600"]));
        run(&s, "rollback").await.ok();
        assert_eq!(done().await, 2400);

        run(&s, select).await.ok();
        r.close("tab").await;
        assert_eq!(done().await, 3600);
    })
    .await;
}

#[tokio::test]
async fn changed_settings_do_not_lose_a_transaction_silently() {
    both(|db| async move {
        let r = registry(60_000, 60_000);
        run(&r.get_or_open("tab", &db.config).await.unwrap(), "begin").await.ok();
        let mut changed = db.config.clone();
        changed.read_only = true;
        let fail = r.get_or_open("tab", &changed).await.err().unwrap();
        assert_eq!(fail.kind, FailKind::Connection);
        let s = r.get_or_open("tab", &changed).await.unwrap();
        run(&s, "set search_path = pg_catalog").await.ok();

        let s = r.get_or_open("tab", &db.config).await.unwrap();
        let out = run(&s, "select 1").await.ok();
        assert!(out.one("notice")["message"].as_str().unwrap().contains("reopened"));
    })
    .await;
}

#[tokio::test]
async fn a_timed_out_session_says_that_its_settings_are_gone() {
    both(|db| async move {
        let r = registry(60_000, 800);
        run(&r.get_or_open("tab", &db.config).await.unwrap(), "set work_mem = '5MB'").await.ok();
        sleep(Duration::from_millis(1400)).await;
        let out = run(&r.get_or_open("tab", &db.config).await.unwrap(), "select 1").await.ok();
        assert!(out.one("notice")["message"].as_str().unwrap().contains("reopened"));
    })
    .await;
}

#[tokio::test]
async fn slow_work_does_not_count_as_idle() {
    both(|db| async move {
        let r = registry(1000, 60_000);
        let s = r.get_or_open("tab", &db.config).await.unwrap();
        let slow = |row| {
            format!("select g, case when g = {row} then pg_sleep(1.2) end from generate_series(1, 2000) g")
        };
        let id = result_id(&run(&s, &slow(1)).await.ok());
        sleep(Duration::from_millis(500)).await;
        rows(&s, id, 0).await.ok();

        let id = result_id(&run(&s, &slow(1900)).await.ok());
        assert_eq!(s.count(id).await.unwrap(), 2000);
        sleep(Duration::from_millis(500)).await;
        rows(&s, id, 0).await.ok();
    })
    .await;
}
