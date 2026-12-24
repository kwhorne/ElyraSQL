//! `UPDATE` and `DELETE ... ORDER BY <indexed columns> LIMIT n`, read in index
//! order (`crate::orderwalk`): the rows are those sorting the table takes, and
//! no more of it is read than they need. The rows expected by name are MySQL
//! 8.4.3's.

use super::{Engine, Privilege, QueryResult, Session};

async fn run(e: &Engine, s: &Session, sql: &str) -> elyra_core::Result<Vec<String>> {
    let mut out = Vec::new();
    for result in e.execute(sql, Privilege::Admin, s).await? {
        let QueryResult::Rows(mut stream) = result else {
            continue;
        };
        loop {
            let batch = stream.next_batch(1024).await?;
            if batch.is_empty() {
                break;
            }
            out.extend(batch.into_iter().map(|row| {
                row.iter()
                    .map(|v| v.to_wire_string().unwrap_or_else(|| "NULL".into()))
                    .collect::<Vec<_>>()
                    .join(",")
            }));
        }
    }
    Ok(out)
}

async fn ok(e: &Engine, s: &Session, sql: &str) -> String {
    run(e, s, sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}\n  -> {error}"))
        .join(" ")
}

fn engine() -> (Engine, Session) {
    let e = Engine::new(elyra_storage::Db::in_memory().unwrap());
    let s = e.session();
    (e, s)
}

/// Pseudorandom, the same every run.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % sides
    }

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.roll(of.len() as u64) as usize]
    }
}

const COLUMNS: &str = "(id INT, a INT NOT NULL, b INT NOT NULL, v INT, s VARCHAR(5), u BIGINT \
                       UNSIGNED, mark INT, PRIMARY KEY (b, id)";
const KEYS: &str = ", KEY kv (v), KEY ks (s), UNIQUE KEY ku (u), KEY kab (a, b), KEY kav (a, v), \
                    KEY kba (b, a))";

/// The same statements on a table with indexes and on one without, inside and
/// outside transactions.
#[tokio::test(flavor = "multi_thread")]
async fn the_rows_are_those_sorting_takes() {
    let (e, s) = engine();
    let mut dice = Dice(46);
    ok(&e, &s, &format!("CREATE TABLE t1 {COLUMNS}{KEYS}")).await;
    ok(&e, &s, &format!("CREATE TABLE t2 {COLUMNS})")).await;
    let mut id = 0;
    let mut insert = |dice: &mut Dice, rows: usize| {
        let rows: Vec<String> = (0..rows)
            .map(|_| {
                id += 1;
                let value = |dice: &mut Dice| match dice.roll(6) {
                    0 => "NULL".to_string(),
                    _ => dice.roll(8).to_string(),
                };
                let (v, s) = (
                    value(dice),
                    dice.pick(&["NULL", "'a'", "'A'", "'b'", "''", "'é'"]),
                );
                let u = if dice.roll(4) == 0 {
                    "NULL".into()
                } else {
                    (id * 7919 % 100_003).to_string()
                };
                format!(
                    "({id}, {}, {}, {v}, {s}, {u}, NULL)",
                    dice.roll(3),
                    dice.roll(4)
                )
            })
            .collect();
        format!("INSERT INTO t VALUES {}", rows.join(", "))
    };
    let both = |sql: &str| ["t1", "t2"].map(|t| sql.replacen(" t ", &format!(" {t} "), 1));
    for sql in both(&insert(&mut dice, 300)) {
        ok(&e, &s, &sql).await;
    }
    let orders = [
        "v", "s", "u", "a", "b", "a, b", "a, v", "b, a", "b, id", "v, b", "v, b, id", "s, b",
        "a, b, id",
    ];
    // With the column a range is on: an index on another than the order's
    // decides which of the rows equal by the order come first.
    let filters = [
        ("", ""),
        ("", ""),
        ("", ""),
        ("WHERE v > 3", "v"),
        ("WHERE v < 3", "v"),
        ("WHERE v BETWEEN 2 AND 5", "v"),
        ("WHERE v IS NULL", ""),
        ("WHERE a = 1", ""),
        ("WHERE a = 1 AND v >= 2", "v"),
        ("WHERE a = 1 AND b < 2", "b"),
        ("WHERE b > 1", "b"),
        ("WHERE b = 2", ""),
        ("WHERE s > 'a'", "s"),
        ("WHERE s <= 'A'", "s"),
        ("WHERE u < 50000", "u"),
        ("WHERE id % 40 = 0", ""),
        ("WHERE v = 99", ""),
        ("WHERE v > NULL", ""),
        ("WHERE mark IS NULL", ""),
        ("WHERE v > 2 AND v < 2", "v"),
    ];
    let mut open = false;
    for round in 0..600 {
        if !open && dice.roll(4) == 0 {
            ok(&e, &s, "BEGIN").await;
            open = true;
        }
        if dice.roll(3) == 0 {
            let rows = 1 + dice.roll(20) as usize;
            let sql = match dice.roll(3) {
                0 => format!("DELETE FROM t WHERE id % 31 = {}", dice.roll(31)),
                1 => format!(
                    "UPDATE t SET v = {} WHERE id % 13 = {}",
                    dice.roll(8),
                    dice.roll(13)
                ),
                _ => insert(&mut dice, rows),
            };
            for sql in both(&sql) {
                ok(&e, &s, &sql).await;
            }
        }
        let direction = dice.pick(&["", " DESC"]);
        let (filter, ranged) = filters[dice.roll(filters.len() as u64) as usize];
        let columns = dice.pick(&orders);
        let ties = if ranged.is_empty() || columns.starts_with(ranged) {
            ""
        } else {
            ", b, id"
        };
        let order: Vec<String> = format!("{columns}{ties}")
            .split(", ")
            .map(|column| format!("{column}{direction}"))
            .collect();
        let rest = format!(
            "{} ORDER BY {} LIMIT {}",
            filter,
            order.join(", "),
            [1, 2, 3, 10, 40, 1000][dice.roll(6) as usize]
        );
        let sql = match dice.roll(4) {
            0 => format!("DELETE FROM t {rest}"),
            1 => format!("UPDATE t SET mark = {round}, v = v + 1 {rest}"),
            _ => format!("UPDATE t SET mark = {round} {rest}"),
        };
        for sql in both(&sql) {
            ok(&e, &s, &sql).await;
        }
        let [with, without] = both("SELECT * FROM t ORDER BY id");
        let (with, without) = (ok(&e, &s, &with).await, ok(&e, &s, &without).await);
        let other = with
            .split(' ')
            .zip(without.split(' '))
            .find(|(a, b)| a != b);
        assert!(
            with == without,
            "{round}: {sql}
{other:?}"
        );
        if open && dice.roll(4) == 0 {
            ok(&e, &s, dice.pick(&["COMMIT", "ROLLBACK"])).await;
            open = false;
        }
        if dice.roll(3) == 0 {
            for sql in both(&insert(&mut dice, 12)) {
                ok(&e, &s, &sql).await;
            }
        }
    }
}

/// Far more rows equal than are read at a time, and more than are wanted.
#[tokio::test(flavor = "multi_thread")]
async fn many_equal_rows() {
    let (e, s) = engine();
    ok(
        &e,
        &s,
        "CREATE TABLE t (id INT PRIMARY KEY, v INT, m INT, KEY (v))",
    )
    .await;
    for part in 0..10 {
        let rows: Vec<String> = (part * 1000..(part + 1) * 1000)
            .map(|id| {
                format!(
                    "({id}, {}, 0)",
                    if id % 3 == 0 {
                        "NULL".into()
                    } else {
                        (id % 3).to_string()
                    }
                )
            })
            .collect();
        ok(&e, &s, &format!("INSERT INTO t VALUES {}", rows.join(", "))).await;
    }
    for (order, limit, taken) in [
        ("v DESC", 2, "2,2,5"),
        ("v DESC", 3333, "3333,2,9998"),
        ("v DESC", 3335, "3335,1,9998"),
        ("v DESC", 6669, "6669,0,9998"),
        ("v", 2, "2,0,3"),
        ("v", 3335, "3335,0,9999"),
        ("v DESC, id DESC", 2, "2,9995,9998"),
    ] {
        ok(&e, &s, "UPDATE t SET m = 0").await;
        ok(
            &e,
            &s,
            &format!("UPDATE t SET m = 1 ORDER BY {order} LIMIT {limit}"),
        )
        .await;
        assert_eq!(
            ok(
                &e,
                &s,
                "SELECT COUNT(*), MIN(id), MAX(id) FROM t WHERE m = 1"
            )
            .await,
            taken,
            "{order} LIMIT {limit}"
        );
    }
}

/// A SERIALIZABLE transaction is held to what it read: with the index that is
/// the rows it took, not the table.
#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_conflicts_over_what_it_read() {
    for (statement, other, conflicts) in [
        (
            "UPDATE t SET m = 1 ORDER BY v LIMIT 2",
            "UPDATE t SET m = 2 WHERE id = 90",
            false,
        ),
        (
            "UPDATE t SET m = 1 ORDER BY v LIMIT 2",
            "UPDATE t SET v = 2000 WHERE id = 90",
            false,
        ),
        (
            "UPDATE t SET m = 1 ORDER BY v LIMIT 2",
            "INSERT INTO t VALUES (500, 15, 0)",
            true,
        ),
        (
            "UPDATE t SET m = 1 ORDER BY v LIMIT 2",
            "INSERT INTO t VALUES (500, NULL, 0)",
            true,
        ),
        (
            "UPDATE t SET m = 1 ORDER BY v LIMIT 2",
            "UPDATE t SET v = 1 WHERE id = 90",
            true,
        ),
        (
            "UPDATE t SET m = 1 ORDER BY v LIMIT 2",
            "DELETE FROM t WHERE id = 1",
            true,
        ),
        (
            "DELETE FROM t ORDER BY v DESC LIMIT 2",
            "UPDATE t SET m = 2 WHERE id = 5",
            false,
        ),
        (
            "DELETE FROM t ORDER BY v DESC LIMIT 2",
            "INSERT INTO t VALUES (500, 995, 0)",
            true,
        ),
        (
            "DELETE FROM t ORDER BY id DESC LIMIT 2",
            "UPDATE t SET m = 2 WHERE id = 5",
            false,
        ),
        (
            "DELETE FROM t ORDER BY id DESC LIMIT 2",
            "INSERT INTO t VALUES (500, 5, 0)",
            true,
        ),
        (
            "DELETE FROM t ORDER BY id LIMIT 2",
            "UPDATE t SET m = 2 WHERE id = 90",
            false,
        ),
        (
            "DELETE FROM t ORDER BY id LIMIT 2",
            "INSERT INTO t VALUES (0, 5, 0)",
            true,
        ),
        // Read and passed over by the filter.
        (
            "UPDATE t SET m = 1 WHERE id % 2 = 0 ORDER BY v LIMIT 1",
            "UPDATE t SET m = 2 WHERE id = 1",
            true,
        ),
        // Sorted: the table is read.
        (
            "UPDATE t SET m = 1 ORDER BY v + 0 LIMIT 2",
            "UPDATE t SET m = 2 WHERE id = 90",
            true,
        ),
    ] {
        let (e, s) = engine();
        ok(
            &e,
            &s,
            "CREATE TABLE t (id INT PRIMARY KEY, v INT, m INT, KEY (v))",
        )
        .await;
        let rows: Vec<String> = (1..=100)
            .map(|id| format!("({id}, {}, 0)", id * 10))
            .collect();
        ok(&e, &s, &format!("INSERT INTO t VALUES {}", rows.join(", "))).await;
        ok(
            &e,
            &s,
            "SET SESSION TRANSACTION ISOLATION LEVEL SERIALIZABLE",
        )
        .await;
        ok(&e, &s, "BEGIN").await;
        ok(&e, &s, statement).await;
        ok(&e, &e.session(), other).await;
        let committed = run(&e, &s, "COMMIT").await;
        assert_eq!(
            committed.is_err(),
            conflicts,
            "{statement}; {other}: {committed:?}"
        );
    }
}
