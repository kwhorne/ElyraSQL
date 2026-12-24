//! `LOAD DATA`'s statement and files, read as MySQL 8.4 read them.

use crate::dialect::MySqlDialect;
use crate::loadfile::{load_insert, parse_load_data, Reader};
use sqlparser::ast::{Expr, Value};

/// The rows of `text`, three columns wide, as `clauses` say; `+` is a line
/// with more.
fn rows(text: &str, clauses: &str) -> Vec<String> {
    let sql = format!("LOAD DATA INFILE '/f' INTO TABLE t {clauses}");
    let spec = parse_load_data(&sql).unwrap();
    let rows = Reader::new(&spec, text, 3).map(|row| {
        let fields: Vec<String> = row
            .fields
            .iter()
            .map(|field| match field {
                Expr::Value(Value::SingleQuotedString(text)) => text.clone(),
                _ => "~".into(),
            })
            .collect();
        format!("{}{}", fields.join("|"), if row.cut { "+" } else { "" })
    });
    rows.collect()
}

#[test]
fn a_file_is_read_as_mysql_reads_it() {
    let csv = "FIELDS TERMINATED BY ',' ENCLOSED BY '\"'";
    let cases: &[(&str, &str, &[&str])] = &[
        ("a\tb\tc\nd\te\tf", "", &["a|b|c", "d|e|f"]),
        (
            "a\\\tb\tx\ty\n1\\\\2\tq\\nr\tz\n",
            "",
            &["a\tb|x|y", "1\\2|q\nr|z"],
        ),
        (
            "\\N\tN\t\\\\N\n\\Nx\tx\\N\tNULL\n",
            "",
            &["~|N|\\N", "Nx|xN|NULL"],
        ),
        ("\\a\\0\\Z\\r\\t\t\\'\t\\å\n", "", &["a\0\u{1a}\r\t|'|å"]),
        // Quotes hold separators and lines; one doubled is itself.
        (
            "\"a,b\",\"c\"\"d\",\"e\\\"f\"\n1,\"x\ny\",3\n",
            csv,
            &["a,b|c\"d|e\"f", "1|x\ny|3"],
        ),
        (
            "\"a\"b,\"c\",NULL\n\"NULL\",\\N,\"\\N\"\n",
            csv,
            &["a\"b,\"c|~", "NULL|~|~"],
        ),
        ("\"abc,d,e\nf,g,h\n", csv, &["\"abc,d,e\nf,g,h\n"]),
        (
            "a\"b,c\"d\",\"\"\n\"\",\"\"\"\",\"a\"\"\"\n",
            csv,
            &["a\"b|c\"d\"|", "|\"|a\""],
        ),
        ("\"1\",\"2\",\"3\",\n", csv, &["1|2|3"]),
        (
            "a\\,b,c\\d,e\n",
            "FIELDS TERMINATED BY ',' ESCAPED BY ''",
            &["a\\|b|c\\d+"],
        ),
        (
            "a!,b,c!n!!,!N\n\\N,\\n,x\n",
            "FIELDS TERMINATED BY ',' ESCAPED BY '!'",
            &["a,b|c\n!|~", "\\N|\\n|x"],
        ),
        (
            "\"a\"\"b\",\"c\\n\",\"d\"\n",
            "COLUMNS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '\"' ESCAPED BY '\"'",
            &["a\"b|c\\n|d"],
        ),
        (
            "xxx1,2,3\njunk xxx4,5,6\nno\nxxx7,8,9\n",
            "FIELDS TERMINATED BY ',' LINES STARTING BY 'xxx'",
            &["1|2|3", "4|5|6", "7|8|9"],
        ),
        (
            "1||2||3;;4||5|6||7;;",
            "FIELDS TERMINATED BY '||' LINES TERMINATED BY ';;'",
            &["1|2|3", "4|5|6|7"],
        ),
        (
            "h\\\n1,h2,h3\n1,2,3\n",
            "FIELDS TERMINATED BY 0x2C IGNORE 1 LINES",
            &["1|2|3"],
        ),
        (
            "1,2\n\n3,4,5,6\n7,8,9,10",
            "FIELDS TERMINATED BY ','",
            &["1|2", "", "3|4|5+", "7|8|9"],
        ),
        (
            "1,2,3,4,5,6,",
            "FIELDS TERMINATED BY ',' LINES TERMINATED BY ','",
            &["1|2|3", "4|5|6"],
        ),
        ("1,2,3\\", "FIELDS TERMINATED BY ','", &["1|2|3\\"]),
        ("", "", &[]),
        ("a\n", "IGNORE 5 ROWS", &[]),
    ];
    for (text, clauses, expected) in cases {
        assert_eq!(rows(text, clauses), *expected, "{text:?} {clauses}");
    }
}

#[test]
fn a_statement_that_is_not_understood_is_refused() {
    for (clauses, code) in [
        ("FIELDS TERMINATED BY ',' ENCLOSED BY 'ab'", 1083),
        ("FIELDS ESCAPED BY 'ab'", 1083),
        ("LINES TERMINATED BY 'x' FIELDS TERMINATED BY ','", 1064),
        ("FIELDS LINES TERMINATED BY 'x'", 1064),
        ("FIELDS TERMINATED BY ',' SOMETHING", 1064),
        ("FIELDS TERMINATED BY ''", 1235),
        ("CHARACTER SET latin1", 1235),
        ("(a, @b)", 1235),
        ("(a) SET b = 1", 1235),
    ] {
        let error = parse_load_data(&format!("LOAD DATA INFILE '/f' INTO TABLE t {clauses}"));
        assert_eq!(error.err().map(|e| e.mysql_code()), Some(code), "{clauses}");
    }
    // The words of a clause in the file's name are not the clause.
    let spec = parse_load_data(
        "LOAD DATA LOW_PRIORITY LOCAL INFILE '/lines terminated by/ignore 3' REPLACE INTO TABLE \
         `d`.`a b` PARTITION (p0) (`x y`, t.b)",
    )
    .unwrap();
    assert_eq!((spec.ignore, spec.local), (0, true));
    assert_eq!(spec.table.to_string(), "d.a b");
    assert_eq!(spec.cols, ["x y", "b"]);
}

/// The statement built directly is the one the parser makes of its text.
#[test]
fn the_built_insert_equals_the_parsed_text() {
    let spec = parse_load_data(
        "LOAD DATA INFILE '/f' INTO TABLE items PARTITION (p0) FIELDS ENCLOSED BY '\"' \
         IGNORE 1 LINES (id, label)",
    )
    .unwrap();
    let text = "header\n1\t\"it's\"\n2\t\\N\n4\t\n5\t''\n";
    let rows = Reader::new(&spec, text, 2).map(|row| row.fields).collect();
    let got = load_insert(&spec, "items", &spec.cols, rows).unwrap();
    let want = "INSERT INTO `items` PARTITION (`p0`) (`id`, `label`) VALUES ('1', 'it''s'), \
                ('2', NULL), ('4', ''), ('5', '''''')";
    let want = crate::opprec::parse_sql(&MySqlDialect {}, want)
        .unwrap()
        .remove(0);
    assert_eq!(got, want);
}
