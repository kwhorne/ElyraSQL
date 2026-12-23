//! The `Com_*` counters of `SHOW STATUS`: how many statements of each kind a
//! client sent, by MySQL's names, for the server and for each connection.
//!
//! What a stored program runs is not counted (MySQL counts it too), and
//! neither is a statement that is no SQL (1064), as in MySQL.

use std::sync::atomic::{AtomicU64, Ordering};

/// What is counted, in the order `SHOW STATUS` lists it (by name).
const NAMES: &[&str] = &[
    "alter_function",
    "alter_procedure",
    "alter_table",
    "alter_user",
    "alter_user_default_role",
    "analyze",
    "begin",
    "call_procedure",
    "change_db",
    "check",
    "checksum",
    "commit",
    "create_db",
    "create_function",
    "create_index",
    "create_procedure",
    "create_role",
    "create_table",
    "create_trigger",
    "create_user",
    "create_view",
    "dealloc_sql",
    "delete",
    "delete_multi",
    "do",
    "drop_db",
    "drop_function",
    "drop_index",
    "drop_procedure",
    "drop_role",
    "drop_table",
    "drop_trigger",
    "drop_user",
    "drop_view",
    "execute_sql",
    "flush",
    "get_diagnostics",
    "grant",
    "grant_roles",
    "insert",
    "insert_select",
    "kill",
    "load",
    "lock_tables",
    "optimize",
    "other",
    "prepare_sql",
    "release_savepoint",
    "rename_table",
    "rename_user",
    "repair",
    "replace",
    "replace_select",
    "resignal",
    "revoke",
    "revoke_roles",
    "rollback",
    "rollback_to_savepoint",
    "savepoint",
    "select",
    "set_option",
    "set_password",
    "set_role",
    "show_binary_log_status",
    "show_binlogs",
    "show_charsets",
    "show_collations",
    "show_create_db",
    "show_create_func",
    "show_create_proc",
    "show_create_table",
    "show_create_trigger",
    "show_create_user",
    "show_databases",
    "show_engine_status",
    "show_errors",
    "show_events",
    "show_fields",
    "show_function_status",
    "show_grants",
    "show_keys",
    "show_open_tables",
    "show_plugins",
    "show_privileges",
    "show_procedure_status",
    "show_processlist",
    "show_profile",
    "show_profiles",
    "show_replica_status",
    "show_replicas",
    "show_status",
    "show_storage_engines",
    "show_table_status",
    "show_tables",
    "show_triggers",
    "show_variables",
    "show_warnings",
    "signal",
    "truncate",
    "unlock_tables",
    "update",
    "update_multi",
];

/// One set of counters: the server's, or a connection's.
pub struct Commands(Vec<AtomicU64>);

impl Default for Commands {
    fn default() -> Self {
        Commands(NAMES.iter().map(|_| AtomicU64::new(0)).collect())
    }
}

impl Commands {
    /// Count a statement of the kind `kind` (see [`kind`]).
    pub fn count(&self, kind: usize) {
        self.0[kind].fetch_add(1, Ordering::Relaxed);
    }

    /// `(Variable_name, Value)` rows for `SHOW STATUS`.
    pub fn status_rows(&self) -> impl Iterator<Item = (String, String)> + '_ {
        (NAMES.iter().zip(&self.0)).map(|(name, count)| {
            (
                format!("Com_{name}"),
                count.load(Ordering::Relaxed).to_string(),
            )
        })
    }
}

/// The words, names and punctuation of a statement, in lower case, from its
/// start: comments, and what is in quotes, are passed over (a quoted name or
/// string is `` ` ``).
struct Words<'a> {
    text: &'a str,
}

impl<'a> Iterator for Words<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        loop {
            let text = self.text.trim_start();
            let line = text.starts_with('#')
                || text.starts_with("--")
                    && text[2..].chars().next().is_none_or(char::is_whitespace);
            self.text = if line {
                text.split_once('\n').map_or("", |(_, rest)| rest)
            } else if text.starts_with("/*") && !text.starts_with("/*!") {
                text.split_once("*/").map_or("", |(_, rest)| rest)
            } else {
                self.text = text;
                break;
            };
        }
        let first = self.text.chars().next()?;
        let end = if matches!(first, '\'' | '"' | '`') {
            let mut skip = false;
            let close = self.text[1..].find(|c: char| {
                let closes = c == first && !skip;
                skip = c == '\\' && !skip && first != '`';
                closes
            });
            self.text = &self.text[close.map_or(self.text.len(), |at| at + 2)..];
            return Some("`");
        } else if first.is_alphanumeric() || matches!(first, '_' | '$' | '@') {
            self.text
                .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '@')))
                .unwrap_or(self.text.len())
        } else {
            first.len_utf8()
        };
        let (word, rest) = self.text.split_at(end);
        self.text = rest;
        Some(word)
    }
}

/// Which of the counters `sql` is counted in.
pub fn kind(sql: &str) -> usize {
    let name = name(sql);
    NAMES.binary_search(&name).unwrap_or_else(|_| other())
}

/// Whether `sql` is a query, by its first words. A `WITH` may still write.
pub fn is_query(sql: &str) -> bool {
    name(sql) == "select"
}

fn other() -> usize {
    NAMES.binary_search(&"other").unwrap_or(0)
}

fn name(sql: &str) -> &'static str {
    let mut words = Words { text: sql };
    let mut next = || words.next().unwrap_or("").to_ascii_lowercase();
    let mut first = next();
    while first == "(" {
        first = next();
    }
    match first.as_str() {
        "select" | "with" | "table" | "values" => return "select",
        "insert" | "replace" => {
            // The rows it writes are listed, or read by a query.
            let read = loop {
                match next().as_str() {
                    "values" | "value" | "set" | "" => break false,
                    "select" | "with" | "table" => break true,
                    _ => {}
                }
            };
            return match (first.as_str(), read) {
                ("insert", false) => "insert",
                ("insert", true) => "insert_select",
                (_, false) => "replace",
                (_, true) => "replace_select",
            };
        }
        "update" => loop {
            match next().as_str() {
                "," | "join" | "straight_join" => return "update_multi",
                "set" | "" => return "update",
                _ => {}
            }
        },
        "delete" => {
            let mut word = next();
            while matches!(word.as_str(), "low_priority" | "quick" | "ignore") {
                word = next();
            }
            if word != "from" {
                return "delete_multi";
            }
            loop {
                match next().as_str() {
                    "," | "using" => return "delete_multi",
                    "where" | "order" | "limit" | "" => return "delete",
                    _ => {}
                }
            }
        }
        _ => {}
    }
    let second = next();
    match (first.as_str(), second.as_str()) {
        ("alter", "function") => "alter_function",
        ("alter", "procedure") => "alter_procedure",
        ("alter", "table") => "alter_table",
        ("alter", "user") => "alter_user",
        ("alter", "view") => "create_view",
        ("analyze", _) => "analyze",
        ("begin", _) | ("start", "transaction") => "begin",
        ("call", _) => "call_procedure",
        ("check", _) => "check",
        ("checksum", _) => "checksum",
        ("commit", _) => "commit",
        ("create" | "drop", _) => {
            // What comes before the kind of object: OR REPLACE, DEFINER = ...
            let mut word = second;
            loop {
                let made = match word.as_str() {
                    "database" | "schema" => ("create_db", "drop_db"),
                    "function" => ("create_function", "drop_function"),
                    "index" => ("create_index", "drop_index"),
                    "prepare" => ("other", "dealloc_sql"),
                    "procedure" => ("create_procedure", "drop_procedure"),
                    "role" => ("create_role", "drop_role"),
                    "table" | "tables" => ("create_table", "drop_table"),
                    "trigger" => ("create_trigger", "drop_trigger"),
                    "user" => ("create_user", "drop_user"),
                    "view" => ("create_view", "drop_view"),
                    "" | "(" => ("other", "other"),
                    _ => {
                        word = next();
                        continue;
                    }
                };
                break if first == "create" { made.0 } else { made.1 };
            }
        }
        ("deallocate", _) => "dealloc_sql",
        ("describe" | "desc" | "explain", _) => {
            const EXPLAINED: [&str; 13] = [
                "analyze", "format", "select", "with", "table", "values", "insert", "replace",
                "update", "delete", "for", "(", "extended",
            ];
            match EXPLAINED.contains(&second.as_str()) {
                true => "select",
                false => "show_fields",
            }
        }
        ("do", _) => "do",
        ("execute", _) => "execute_sql",
        ("flush", _) => "flush",
        ("get", _) => "get_diagnostics",
        ("grant" | "revoke", _) => {
            // Without ON it is roles that are granted.
            let mut word = second;
            let on = loop {
                match word.as_str() {
                    "on" => break true,
                    "to" | "from" | "" => break false,
                    _ => word = next(),
                }
            };
            match (first.as_str(), on) {
                ("grant", true) => "grant",
                ("grant", false) => "grant_roles",
                (_, true) => "revoke",
                (_, false) => "revoke_roles",
            }
        }
        ("kill", _) => "kill",
        ("load", _) => "load",
        ("lock", _) => "lock_tables",
        ("optimize", _) => "optimize",
        ("prepare", _) => "prepare_sql",
        ("release", _) => "release_savepoint",
        ("rename", "user") => "rename_user",
        ("rename", _) => "rename_table",
        ("repair", _) => "repair",
        ("resignal", _) => "resignal",
        ("rollback", "to") => "rollback_to_savepoint",
        ("rollback", _) => "rollback",
        ("savepoint", _) => "savepoint",
        ("set", "default") => "alter_user_default_role",
        ("set", "password") => "set_password",
        ("set", "role") => "set_role",
        ("set", _) => "set_option",
        ("show", _) => show(second, next),
        ("signal", _) => "signal",
        ("truncate", _) => "truncate",
        ("unlock", _) => "unlock_tables",
        ("use", _) => "change_db",
        _ => "other",
    }
}

fn show(second: String, mut next: impl FnMut() -> String) -> &'static str {
    let mut word = second;
    while matches!(
        word.as_str(),
        "full" | "extended" | "global" | "session" | "local" | "storage"
    ) {
        word = next();
    }
    match word.as_str() {
        "binary" => match (next().as_str(), next().as_str()) {
            ("log", "status") => "show_binary_log_status",
            _ => "show_binlogs",
        },
        "character" | "charset" => "show_charsets",
        "collation" => "show_collations",
        "columns" | "fields" => "show_fields",
        "count" => "select",
        "create" => match next().as_str() {
            "database" | "schema" => "show_create_db",
            "function" => "show_create_func",
            "procedure" => "show_create_proc",
            // MySQL counts a view's so too.
            "table" | "view" => "show_create_table",
            "trigger" => "show_create_trigger",
            "user" => "show_create_user",
            _ => "other",
        },
        "databases" | "schemas" => "show_databases",
        "engine" => "show_engine_status",
        "engines" => "show_storage_engines",
        "errors" => "show_errors",
        "events" => "show_events",
        "function" => "show_function_status",
        "grants" => "show_grants",
        "index" | "indexes" | "keys" => "show_keys",
        "open" => "show_open_tables",
        "plugins" => "show_plugins",
        "privileges" => "show_privileges",
        "procedure" => "show_procedure_status",
        "processlist" => "show_processlist",
        "profile" => "show_profile",
        "profiles" => "show_profiles",
        "replica" | "slave" => "show_replica_status",
        "replicas" => "show_replicas",
        "status" => "show_status",
        "table" => "show_table_status",
        "tables" => "show_tables",
        "triggers" => "show_triggers",
        "variables" => "show_variables",
        "warnings" => "show_warnings",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::{kind, NAMES};

    #[test]
    fn the_names_are_in_order() {
        assert!(NAMES.windows(2).all(|pair| pair[0] < pair[1]));
    }

    /// Each as MySQL 8.4.3 counted it.
    #[test]
    fn a_statement_is_counted_as_mysql_counts_it() {
        for (sql, name) in [
            ("INSERT INTO cmt VALUES (1,1),(2,2)", "insert"),
            ("INSERT INTO cmt SELECT a+10, b FROM cmt", "insert_select"),
            ("INSERT INTO `select` SET a = 1", "insert"),
            ("REPLACE INTO cmt SELECT 2,3", "replace_select"),
            ("UPDATE cmt SET b=3 WHERE a=1", "update"),
            (
                "UPDATE cmt x JOIN cmt y ON x.a=y.a SET x.b=4",
                "update_multi",
            ),
            ("DELETE FROM cmt WHERE a=11", "delete"),
            ("DELETE x FROM cmt x JOIN cmt y ON x.a=y.a", "delete_multi"),
            ("TRUNCATE cmt", "truncate"),
            ("(SELECT 1)", "select"),
            ("/* c */ SELECT 1", "select"),
            ("-- c\nSELECT 1", "select"),
            ("WITH c AS (SELECT 1 a) SELECT * FROM c", "select"),
            (
                "CREATE DEFINER='a'@'%' PROCEDURE p() SELECT 1",
                "create_procedure",
            ),
            (
                "CREATE FUNCTION f() RETURNS INT RETURN 1",
                "create_function",
            ),
            ("ALTER FUNCTION f COMMENT 'x'", "alter_function"),
            ("CALL p()", "call_procedure"),
            ("SHOW CREATE VIEW v", "show_create_table"),
            ("DROP PREPARE s", "dealloc_sql"),
            ("ALTER VIEW v AS SELECT 1", "create_view"),
            ("CREATE UNIQUE INDEX i ON t (a)", "create_index"),
            ("DROP TABLE IF EXISTS cmt", "drop_table"),
            ("START TRANSACTION", "begin"),
            ("ROLLBACK TO s1", "rollback_to_savepoint"),
            ("EXPLAIN SELECT 1", "select"),
            ("EXPLAIN cmt", "show_fields"),
            ("SHOW FULL COLUMNS FROM cmt", "show_fields"),
            ("SHOW GLOBAL STATUS LIKE 'x'", "show_status"),
            ("SHOW TABLE STATUS LIKE 'x'", "show_table_status"),
            ("SHOW COUNT(*) WARNINGS", "select"),
            ("GRANT SELECT ON *.* TO a", "grant"),
            ("GRANT r TO a", "grant_roles"),
            ("REVOKE r FROM a", "revoke_roles"),
            ("SET DEFAULT ROLE NONE TO a", "alter_user_default_role"),
            ("SET PASSWORD FOR a = 'x'", "set_password"),
            ("SET @a = 1", "set_option"),
            ("KILL QUERY 9", "kill"),
        ] {
            assert_eq!(NAMES[kind(sql)], name, "{sql}");
        }
    }
}
