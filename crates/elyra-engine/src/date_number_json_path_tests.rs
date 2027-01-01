//! A date column compared with a number, and the JSON paths that lead to
//! several values. Every expected answer is MySQL 8.4's.

use super::recorded::check;

/// The number is read as the date it writes. `d = 20240229` compared it with
/// `20240229000000`: nothing was equal, and `d > 20240201` was every row.
#[tokio::test(flavor = "multi_thread")]
async fn a_date_column_against_a_number() {
    check(&[
        ("CREATE TABLE t (i INT PRIMARY KEY, y DATETIME, x DATE, n INT, KEY (y))", "ok 0"),
        ("INSERT INTO t VALUES (1,'2024-02-29 00:00:00','2024-02-29',20240229), (2,'2024-03-01 10:15:00','2024-03-01',20240301), (3,NULL,NULL,NULL)", "ok 3"),
        ("SELECT i, y = 20240229, y > 20240229, y <=> 20240229, 20240229 < y, y = 20240228 + 1, y = 20240229.0, y > 240228 FROM t ORDER BY i", "1,1,0,1,0,1,1,1 2,0,1,0,1,0,0,1 3,NULL,NULL,0,NULL,NULL,NULL,NULL"),
        ("SELECT i, y IN (20240229), y IN (20240229, 5), y IN (20240229, NULL), y NOT IN (20240229, 20240301), y BETWEEN 20240229 AND 20240301 FROM t ORDER BY i", "1,1,0,NULL,0,1 2,0,0,NULL,1,0 3,NULL,NULL,NULL,NULL,NULL"),
        ("SELECT i, x = 20240229, x > 20240229000000, x = 20240229101010, x < 20240229101010 FROM t ORDER BY i", "1,1,0,1,0 2,0,1,0,0 3,NULL,NULL,NULL,NULL"),
        ("SELECT i, NULLIF(y, 20240229), y = n, CAST(y AS DATETIME) = 20240229 FROM t ORDER BY i", "1,NULL,0,0 2,2024-03-01 10:15:00,0,0 3,NULL,NULL,NULL"),
        ("SELECT MAX(y) > 20240301, MIN(y) = 20240229 FROM t", "1,0"),
        ("SELECT i FROM t WHERE y > 20240229", "2"),
        ("SELECT i FROM t WHERE y <= 20240229.0", "1"),
        ("SELECT i FROM t WHERE y >= 20240229.0 ORDER BY i", "1 2"),
        ("SELECT i FROM t WHERE y IN (20240229, 20240301101500) ORDER BY i", "1 2"),
        ("SELECT i, y FROM t GROUP BY i, y HAVING y = 20240229", "1,2024-02-29 00:00:00"),
        ("SELECT i FROM t GROUP BY i HAVING MAX(y) = 20240229", ""),
        ("SELECT i FROM (SELECT i, y FROM t LIMIT 9) q WHERE y = 20240229", "1"),
        ("DELETE FROM t WHERE y > 20240229", "ok 1"),
        ("SELECT i FROM t ORDER BY i", "1 3"),
    ])
    .await;
}

/// Wildcards, ranges and `last` were error 3143 but in `JSON_TABLE`.
#[tokio::test(flavor = "multi_thread")]
async fn json_paths_to_several_values() {
    check(&[
        ("SELECT JSON_EXTRACT('[1,[2,3]]', '$[*]'), JSON_EXTRACT('{\"a\":{\"b\":1},\"b\":2}', '$**.b'), JSON_EXTRACT('{\"a\":{\"b\":1}}', '$.*.b')", "[1, [2, 3]],[2, 1],[1]"),
        ("SELECT JSON_EXTRACT('[1,2,3]', '$[last]'), JSON_EXTRACT('[1,2,3]', '$[ last - 1 ]'), JSON_EXTRACT('[1,2,3]', '$[0 to 1]'), JSON_EXTRACT('[1]', '$[0 to 0]')", "3,2,[1, 2],[1]"),
        ("SELECT JSON_EXTRACT('{\"a\":1,\"b\":2}', '$.a', '$.*'), JSON_EXTRACT('[]', '$[*]'), JSON_EXTRACT('5', '$[*]'), JSON_EXTRACT('5', '$[0 to 3]')", "[1, 1, 2],NULL,NULL,[5]"),
        ("SELECT JSON_EXTRACT('{\"a\":[1,{\"a\":3}]}', '$.a**[0]')", "[1, {\"a\": 3}, 3]"),
        ("SELECT JSON_EXTRACT('[1]', '$**')", "error 3143"),
        ("SELECT JSON_EXTRACT('[1]', '$[2 to 1]')", "error 3143"),
        ("SELECT JSON_EXTRACT('{\"a-b\":1}', '$.a-b')", "error 3143"),
        ("SELECT JSON_LENGTH('[[1,2],[3]]', '$[*]'), JSON_CONTAINS_PATH('{\"a\":[{\"b\":1}]}', 'all', '$**.b', '$.c')", "2,0"),
        ("SELECT JSON_VALUE('[1]', '$[*]'), JSON_VALUE('[1,2]', '$[*]'), JSON_VALUE('[1,2]', '$[last]')", "1,NULL,2"),
        ("SELECT JSON_VALUE('[1,2]', '$[*]' ERROR ON ERROR)", "error 3967"),
        ("SELECT JSON_SEARCH('{\"a\":[\"x\",\"y\"],\"b\":\"x\"}', 'all', 'x', NULL, '$**[0]'), JSON_SEARCH('[\"x\",\"y\",\"x\"]', 'all', 'x', NULL, '$[last]'), JSON_SEARCH('\"x\"', 'all', 'x', NULL, '$[0]')", "\"$.a[0]\",\"$[last]\",NULL"),
        ("CREATE TABLE t (id INT, j JSON)", "ok 0"),
        ("INSERT INTO t VALUES (1, '{\"a\": 1, \"b\": [1,2]}'), (2, '[1,2,3]'), (3, NULL)", "ok 3"),
        ("SELECT id, j->'$[last]', j->>'$.b[*]' FROM t ORDER BY id", "1,{\"a\": 1, \"b\": [1, 2]},[1, 2] 2,3,NULL 3,NULL,NULL"),
        ("SELECT id FROM t WHERE j->'$[*]' = JSON_ARRAY(1,2,3)", "2"),
    ])
    .await;
}

/// A value that is no array is one of itself, `last` counts from the end, and
/// a path to several places is refused.
#[tokio::test(flavor = "multi_thread")]
async fn json_changes_at_one_place() {
    check(&[
        ("SELECT JSON_SET('[1,2]', '$[last]', 9), JSON_SET('[1,2]', '$[last-5]', 9), JSON_SET('1', '$[1]', 9), JSON_SET('{\"a\":1}', '$.a[0]', 9), JSON_SET('{\"a\":1}', '$.a[3]', 9)", "[1, 9],[9, 1, 2],[1, 9],{\"a\": 9},{\"a\": [1, 9]}"),
        ("SELECT JSON_SET('{\"a\":{\"b\":1}}', '$.a[0].b', 9), JSON_INSERT('1', '$[last-1]', 9), JSON_REPLACE('[1,2]', '$[last-1]', 9), JSON_SET('{\"a\":1}', '$.b.c', 9)", "{\"a\": {\"b\": 9}},[9, 1],[9, 2],{\"a\": 1}"),
        ("SELECT JSON_REMOVE('[1,2,3]', '$[last-1]'), JSON_REMOVE('{\"a\":1}', '$.a[last]'), JSON_REMOVE('1', '$[0]'), JSON_REMOVE('{\"a\":1}', '$[0].a')", "[1, 3],{},1,{}"),
        ("SELECT JSON_ARRAY_APPEND('[1,[2]]', '$[last]', 9), JSON_ARRAY_APPEND('{\"a\":1}', '$.a[0]', 9)", "[1, [2, 9]],{\"a\": [1, 9]}"),
        ("SELECT JSON_ARRAY_INSERT('[1,2]', '$[last]', 9), JSON_ARRAY_INSERT('[]', '$[last]', 9), JSON_ARRAY_INSERT('{\"a\":[1]}', '$[0].a[0]', 9)", "[1, 9, 2],[9],{\"a\": [1]}"),
        ("SELECT JSON_SET('[1]', '$[*]', 1)", "error 3149"),
        ("SELECT JSON_REMOVE('[1]', '$[0 to 1]')", "error 3149"),
        ("SELECT JSON_REMOVE('[1]', '$')", "error 3153"),
        ("SELECT JSON_KEYS('[1]', '$[*]')", "error 3149"),
        ("SELECT JSON_CONTAINS('[1]', '1', '$**[0]')", "error 3149"),
        ("SELECT JSON_ARRAY_INSERT('[1]', '$.a', 9)", "error 3165"),
    ])
    .await;
}
