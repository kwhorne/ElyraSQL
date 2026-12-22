//! The names of MySQL's system variables: what `SET` may assign besides a
//! declared variable. MySQL refuses any other name when it creates a routine
//! (1193), and so does ElyraSQL.

use elyra_core::Error;

/// MySQL 8.4's variables, one a line (`performance_schema.global_variables`
/// and `session_variables`), lower-case, and at which scope each may be set.
const NAMES: &str = include_str!("sysvars.txt");

/// Families of variables a MySQL server has when a plugin or component is
/// loaded. A dump may set one, and whether its server had the plugin is not
/// known here, so none is called unknown.
const PLUGINS: &[&str] = &[
    "audit_log",
    "authentication_",
    "clone_",
    "component_",
    "connection_control",
    "daemon_memcached",
    "group_replication_",
    "innodb_",
    "keyring_",
    "mysql_firewall",
    "mysqlx_",
    "ndb",
    "rpl_semi_sync_",
    "thread_pool_",
    "validate_password",
    "version_tokens",
];

/// Whether `name` -- as written after `@@` or in `SET`, with or without its
/// scope (`session.sql_mode`) -- is, or may be, a system variable.
pub(crate) fn is_system_variable(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let name = ["session.", "global.", "local.", "persist.", "persist_only."]
        .iter()
        .find_map(|scope| name.strip_prefix(scope))
        .unwrap_or(&name);
    settable(name).is_some()
        // Older names ElyraSQL takes still.
        || matches!(name, "tx_isolation" | "tx_read_only")
}

/// Where a variable may be set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Settable {
    Not,
    Session,
    Global,
    Both,
}

/// Where the variable `name`, lower-case and without a scope, may be set;
/// `None` when there is no such variable.
pub(crate) fn settable(name: &str) -> Option<Settable> {
    static SET: std::sync::OnceLock<std::collections::HashMap<&'static str, Settable>> =
        std::sync::OnceLock::new();
    let known = SET.get_or_init(|| {
        let lines = NAMES.lines().filter_map(|line| line.split_once(' '));
        lines
            .map(|(name, scope)| {
                let scope = match scope {
                    "session" => Settable::Session,
                    "global" => Settable::Global,
                    "both" => Settable::Both,
                    _ => Settable::Not,
                };
                (name, scope)
            })
            .collect()
    });
    let plugin = || PLUGINS.iter().any(|prefix| name.starts_with(prefix));
    known
        .get(name)
        .copied()
        .or_else(|| plugin().then_some(Settable::Both))
}

/// MySQL's error for a name that is none.
pub(crate) fn unknown(name: &str) -> Error {
    Error::Raised(1193, format!("Unknown system variable '{name}'"))
}

#[cfg(test)]
mod tests {
    use super::is_system_variable;

    #[test]
    fn names_are_known_in_any_case_and_scope() {
        for name in [
            "sql_mode",
            "SQL_MODE",
            "session.foreign_key_checks",
            "GLOBAL.max_connections",
            "insert_id",
            "rpl_semi_sync_source_enabled",
            "validate_password.policy",
        ] {
            assert!(is_system_variable(name), "{name}");
        }
        for name in ["nosuch", "NEW.x", "a.b", "query_cache_type", ""] {
            assert!(!is_system_variable(name), "{name}");
        }
    }
}
