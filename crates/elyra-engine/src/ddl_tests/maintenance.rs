//! `CHECK TABLE` finds what does not fit, and `CHECKSUM TABLE` what changed.

use super::*;

const M: &[&str] = &[
    "CREATE TABLE m (id INT PRIMARY KEY, a INT, s VARCHAR(9), UNIQUE KEY ua (a), KEY ks (s))",
    "INSERT INTO m VALUES (1, 10, 'x'), (2, 20, 'x'), (3, NULL, 'y')",
];

async fn keys(s: &Session, prefix: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
    s.raw_db()
        .scan_batch(prefix.as_bytes().to_vec(), None, 100)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn check_table_finds_damage() {
    // A lost index entry, one too many, a lost row, and a row that cannot
    // be read.
    for damage in 0..4 {
        let (e, s) = engine(M).await;
        let ok = "elyra.m | check | status | OK";
        assert_eq!(answer(&e, &s, "CHECK TABLE m").await, ok);
        let entries = keys(&s, "index::m::ua::").await;
        let rows = keys(&s, "data::m::").await;
        assert_eq!((entries.len(), rows.len()), (2, 3));
        let (puts, deletes) = match damage {
            0 => (vec![], vec![entries[0].0.clone()]),
            1 => {
                let mut key = entries[1].0.clone();
                *key.last_mut().unwrap() ^= 1;
                (vec![(key, entries[1].1.clone())], vec![])
            }
            2 => (vec![], vec![rows[0].0.clone()]),
            _ => (vec![(rows[0].0.clone(), vec![9, 9])], vec![]),
        };
        s.raw_db().commit(puts, deletes).await.unwrap();
        let answer = answer(&e, &s, "CHECK TABLE m").await;
        assert!(answer.contains("Error"), "{damage}: {answer}");
        assert!(answer.ends_with("Corrupt"), "{damage}: {answer}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn checksum_follows_the_rows() {
    let (e, s) = engine(M).await;
    let sum = |table: &'static str| {
        let (e, s) = (&e, &s);
        async move {
            let answer = answer(e, s, &format!("CHECKSUM TABLE {table}")).await;
            answer.split_once(" | ").unwrap().1.to_string()
        }
    };
    let first = sum("m").await;
    assert!(first.parse::<u64>().unwrap() > 0);
    for sql in [
        "CREATE TABLE n (id INT PRIMARY KEY, a INT, s VARCHAR(9))",
        "INSERT INTO n SELECT * FROM m ORDER BY id DESC",
    ] {
        answer(&e, &s, sql).await;
    }
    assert_eq!(sum("n").await, first);
    answer(&e, &s, "UPDATE m SET a = 11 WHERE id = 1").await;
    assert_ne!(sum("m").await, first);
    answer(&e, &s, "UPDATE m SET a = 10 WHERE id = 1").await;
    assert_eq!(sum("m").await, first);
}
