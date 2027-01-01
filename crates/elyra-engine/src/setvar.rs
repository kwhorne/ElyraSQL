//! `SET` of system variables: which there are, who may set them where, and
//! what a value may be.
//!
//! A variable that decides something here is set, for the session or -- with
//! `SET GLOBAL` -- for the sessions that connect afterwards. One that only
//! sizes MySQL's buffers or steers its optimizer is kept and shown, and
//! decides nothing. Any other is refused, unless the value is what ElyraSQL
//! does anyway: `SET sql_safe_updates = 0` is true, `= 1` would not be.
//!
//! Global values last until the server stops. `SET PERSIST` is refused, as
//! there is nothing they are kept in.

use elyra_core::{Error, Result, Value};

use crate::{diag, session, spanned_tokens, sqllex, sysvars, SpanTok};

/// What a variable's values are.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Bool,
    /// The least and the greatest value, and what it is a multiple of.
    Int(u64, u64, u64),
    SqlMode,
    Isolation,
    Encryption,
    TimeZone,
    Charset,
    Collation,
    Switches,
    Text,
}

/// What setting it does.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Effect {
    /// The session takes it (see [`apply`]).
    Sets,
    /// Kept and shown.
    Shown,
    /// Taken, and the server goes on as before, which is what it shows.
    Taken,
    /// Only the value it has.
    Fixed,
    /// Only the value it has and longer: no connection is closed for waiting.
    AtLeast,
}

#[derive(Debug)]
struct Var {
    name: &'static str,
    kind: Kind,
    effect: Effect,
    default: &'static str,
}

const MAX: u64 = u64::MAX;
const MAX32: u64 = u32::MAX as u64;
const YEAR: u64 = 31_536_000;

const SWITCHES: &str = "index_merge=on,index_merge_union=on,index_merge_sort_union=on,\
index_merge_intersection=on,engine_condition_pushdown=on,index_condition_pushdown=on,mrr=on,\
mrr_cost_based=on,block_nested_loop=on,batched_key_access=off,materialization=on,semijoin=on,\
loosescan=on,firstmatch=on,duplicateweedout=on,subquery_materialization_cost_based=on,\
use_index_extensions=on,condition_fanout_filter=on,derived_merge=on,use_invisible_indexes=off,\
skip_scan=on,hash_join=on,subquery_to_derived=off,prefer_ordering_index=on,\
hypergraph_optimizer=off,derived_condition_pushdown=on,hash_set_operations=on";

/// The variables `SET` takes, by name.
#[rustfmt::skip]
const VARS: &[Var] = &{
    use Effect::*;
    use Kind::*;
    const fn var(name: &'static str, kind: Kind, effect: Effect, default: &'static str) -> Var {
        Var { name, kind, effect, default }
    }
    [
        var("auto_increment_increment", Int(1, 65_535, 1), Fixed, "1"),
        var("auto_increment_offset", Int(1, 65_535, 1), Fixed, "1"),
        var("autocommit", Bool, Sets, "1"),
        var("big_tables", Bool, Shown, "0"),
        var("block_encryption_mode", Encryption, Sets, "aes-128-ecb"),
        var("bulk_insert_buffer_size", Int(0, MAX, 1), Shown, "8388608"),
        var("character_set_client", Charset, Taken, "utf8mb4"),
        var("character_set_connection", Charset, Taken, "utf8mb4"),
        var("character_set_database", Charset, Fixed, "utf8mb4"),
        var("character_set_results", Charset, Taken, "utf8mb4"),
        var("character_set_server", Charset, Fixed, "utf8mb4"),
        var("collation_connection", Collation, Taken, "utf8mb4_0900_ai_ci"),
        var("collation_database", Collation, Fixed, "utf8mb4_0900_ai_ci"),
        var("collation_server", Collation, Fixed, "utf8mb4_0900_ai_ci"),
        var("completion_type", Text, Fixed, "NO_CHAIN"),
        var("cte_max_recursion_depth", Int(0, MAX32, 1), Sets, "1000"),
        var("default_storage_engine", Text, Fixed, "InnoDB"),
        var("default_tmp_storage_engine", Text, Fixed, "InnoDB"),
        var("default_week_format", Int(0, 7, 1), Fixed, "0"),
        var("div_precision_increment", Int(0, 30, 1), Fixed, "4"),
        var("eq_range_index_dive_limit", Int(0, MAX32, 1), Shown, "200"),
        var("foreign_key_checks", Bool, Sets, "1"),
        var("group_concat_max_len", Int(4, MAX, 1), Sets, "1024"),
        var("histogram_generation_max_mem_size", Int(1_000_000, MAX, 1), Shown, "20000000"),
        var("information_schema_stats_expiry", Int(0, YEAR, 1), Shown, "0"),
        var("interactive_timeout", Int(1, YEAR, 1), AtLeast, "28800"),
        var("join_buffer_size", Int(128, MAX - 127, 128), Shown, "262144"),
        var("lc_time_names", Text, Fixed, "en_US"),
        var("log_bin_trust_function_creators", Bool, Fixed, "1"),
        var("low_priority_updates", Bool, Fixed, "0"),
        var("max_error_count", Int(0, 65_535, 1), Sets, "1024"),
        var("max_execution_time", Int(0, MAX, 1), Fixed, "0"),
        var("max_heap_table_size", Int(16_384, MAX - 1023, 1024), Shown, "16777216"),
        var("max_seeks_for_key", Int(1, MAX, 1), Shown, "18446744073709551615"),
        var("max_sp_recursion_depth", Int(0, 255, 1), Sets, "0"),
        var("net_read_timeout", Int(1, YEAR, 1), Shown, "30"),
        var("net_write_timeout", Int(1, YEAR, 1), Shown, "60"),
        var("optimizer_prune_level", Int(0, 1, 1), Shown, "1"),
        var("optimizer_search_depth", Int(0, 62, 1), Shown, "62"),
        var("optimizer_switch", Switches, Shown, SWITCHES),
        var("preload_buffer_size", Int(1024, 1 << 30, 1), Shown, "32768"),
        var("query_alloc_block_size", Int(1024, 4_294_966_272, 1024), Shown, "8192"),
        var("query_prealloc_size", Int(8192, MAX - 1023, 1024), Shown, "8192"),
        var("range_alloc_block_size", Int(4096, 4_294_966_272, 1024), Shown, "4096"),
        var("range_optimizer_max_mem_size", Int(0, MAX, 1), Shown, "8388608"),
        var("read_buffer_size", Int(8192, 2_147_479_552, 4096), Shown, "131072"),
        var("read_rnd_buffer_size", Int(1, 2_147_483_647, 1), Shown, "262144"),
        var("restrict_fk_on_non_standard_key", Bool, Fixed, "1"),
        var("sort_buffer_size", Int(32_768, MAX, 1), Shown, "262144"),
        var("sql_auto_is_null", Bool, Fixed, "0"),
        var("sql_big_selects", Bool, Fixed, "1"),
        var("sql_generate_invisible_primary_key", Bool, Fixed, "0"),
        var("sql_log_bin", Bool, Fixed, "1"),
        var("sql_mode", SqlMode, Sets, session::DEFAULT_SQL_MODE),
        var("sql_notes", Bool, Sets, "1"),
        var("sql_quote_show_create", Bool, Fixed, "1"),
        var("sql_require_primary_key", Bool, Fixed, "0"),
        var("sql_safe_updates", Bool, Fixed, "0"),
        var("sql_select_limit", Int(0, MAX, 1), Fixed, "18446744073709551615"),
        var("sql_warnings", Bool, Fixed, "0"),
        var("time_zone", TimeZone, Sets, "SYSTEM"),
        var("tmp_table_size", Int(1024, MAX, 1), Shown, "16777216"),
        var("transaction_alloc_block_size", Int(1024, 131_072, 1024), Shown, "8192"),
        var("transaction_isolation", Isolation, Sets, "REPEATABLE-READ"),
        var("transaction_prealloc_size", Int(1024, 131_072, 1024), Shown, "4096"),
        var("transaction_read_only", Bool, Sets, "0"),
        var("unique_checks", Bool, Shown, "1"),
        var("wait_timeout", Int(1, YEAR, 1), AtLeast, "28800"),
    ]
};

pub(crate) fn canonical(name: &str) -> &str {
    match name {
        "tx_isolation" => "transaction_isolation",
        "tx_read_only" => "transaction_read_only",
        name => name,
    }
}

fn var(name: &str) -> Option<&'static Var> {
    let name = canonical(name);
    let at = VARS.binary_search_by(|var| var.name.cmp(name)).ok()?;
    Some(&VARS[at])
}

impl Var {
    fn default(&self) -> Value {
        match self.kind {
            Kind::Bool | Kind::Int(..) => {
                integer(self.default.parse().expect("a number in the table"))
            }
            _ => Value::Text(self.default.into()),
        }
    }
}

fn integer(n: u64) -> Value {
    i64::try_from(n).map_or(Value::UInt(n), Value::Int)
}

/// The value `name` has before anything sets it; `None` for a variable that
/// is not one of [`VARS`].
pub(crate) fn default_value(name: &str) -> Option<Value> {
    var(name).map(Var::default)
}

/// The names of the variables `SET` takes.
pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    VARS.iter().map(|var| var.name)
}

/// `value`, of the variable `name`, as `SHOW VARIABLES` has it.
pub(crate) fn shown(name: &str, value: &Value) -> Option<String> {
    let var = var(name)?;
    Some(match (var.kind, value) {
        (Kind::Bool, Value::Int(0)) => "OFF".into(),
        (Kind::Bool, _) => "ON".into(),
        (_, value) => value.to_wire_string().unwrap_or_default(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Scope {
    Session,
    Global,
    /// `PERSIST` and `PERSIST_ONLY`.
    Persist,
}

/// One assignment of a `SET`.
#[derive(Debug, PartialEq)]
pub(crate) struct Assignment {
    /// The scope and the name, lower-case; `None` for a user variable.
    pub(crate) variable: Option<(Scope, String)>,
    /// The target as it is written.
    pub(crate) target: String,
    pub(crate) value: String,
}

/// The assignments of `SET a = 1, GLOBAL b = 2, @c = 3`. `None` for what is
/// none, and for the `SET`s that are statements of their own.
pub(crate) fn assignments(sql: &str) -> Option<Vec<Assignment>> {
    let body = sql.trim().trim_end_matches(';');
    if !sqllex::keyword_at(body, 0, "set") {
        return None;
    }
    let rest = body[3..].trim_start();
    for form in [
        "names",
        "character",
        "charset",
        "role",
        "default",
        "password",
        "transaction",
    ] {
        if sqllex::keyword_at(rest, 0, form) {
            return None;
        }
    }
    // A scope is that of the assignments after it, until the next.
    let mut scope = Scope::Session;
    sqllex::split_top_level(rest, ',')
        .into_iter()
        .map(|part| {
            let eq = sqllex::find_top_level(&part, |_, c| c.byte == b'=')?;
            // `@a := 1` is the same assignment.
            let target = part[..eq].trim().trim_end_matches(':').trim();
            let value = part[eq + 1..].trim();
            let variable = match target.starts_with('@') && !target.starts_with("@@") {
                true => None,
                false => Some(variable(target, &mut scope)?),
            };
            Some(Assignment {
                variable,
                target: target.to_string(),
                value: value.to_string(),
            })
        })
        .collect()
}

/// The scope and the name of a target: `GLOBAL x`, `@@GLOBAL.x`, `x`.
fn variable(target: &str, inherited: &mut Scope) -> Option<(Scope, String)> {
    let named = |word: &str| {
        Some(match word.to_ascii_lowercase().as_str() {
            "session" | "local" => Scope::Session,
            "global" => Scope::Global,
            "persist" | "persist_only" => Scope::Persist,
            _ => return None,
        })
    };
    let (at, target) = match target.strip_prefix("@@") {
        Some(rest) => (true, rest),
        None => (false, target),
    };
    let tokens = spanned_tokens(target);
    let mut words: Vec<&str> = Vec::new();
    let mut dots = 0;
    for (kind, range) in &tokens {
        match kind {
            SpanTok::Word | SpanTok::Quoted => words.push(&target[range.clone()]),
            SpanTok::Punct(b'.') => dots += 1,
            _ => return None,
        }
    }
    let first = named(words.first()?);
    let (scope, name) = match first {
        Some(scope) if at && words.len() == dots + 1 && dots > 0 => (Some(scope), &words[1..]),
        Some(scope) if !at && words.len() == dots + 2 => (Some(scope), &words[1..]),
        _ if words.len() == dots + 1 => (None, &words[..]),
        _ => return None,
    };
    // `@@x` is the session's, whatever was said before it.
    let scope = match (scope, at) {
        (Some(scope), true) => scope,
        (None, true) => Scope::Session,
        (Some(scope), false) => {
            *inherited = scope;
            scope
        }
        (None, false) => *inherited,
    };
    let name = name
        .iter()
        .map(|word| word.trim_matches('`').to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(".");
    Some((scope, name))
}

/// Whether there is a variable `name` that may be set at `scope`, in MySQL's
/// words where not.
pub(crate) fn check_target(scope: Scope, name: &str) -> Result<()> {
    use sysvars::Settable;
    let refuse = |code, text| Err(Error::Raised(code, text));
    match sysvars::settable(canonical(name)) {
        None => Err(sysvars::unknown(name)),
        Some(Settable::Not) => refuse(1238, format!("Variable '{name}' is a read only variable")),
        Some(Settable::Global) if scope == Scope::Session => refuse(
            1229,
            format!("Variable '{name}' is a GLOBAL variable and should be set with SET GLOBAL"),
        ),
        Some(Settable::Session) if scope != Scope::Session => refuse(
            1228,
            format!("Variable '{name}' is a SESSION variable and can't be used with SET GLOBAL"),
        ),
        Some(_) => Ok(()),
    }
}

/// A checked value of a variable.
#[derive(Debug, Clone)]
pub(crate) struct Setting {
    pub(crate) name: &'static str,
    pub(crate) value: Value,
    effect: Effect,
}

/// Check `SET NAMES charset [COLLATE collation]`: both exist, and the
/// collation is the character set's (1253).
pub(crate) fn check_names(charset: &str, collation: Option<&str>) -> Result<()> {
    let check = |name, value: &str| {
        check_value(Scope::Session, name, Value::Text(value.into()), Value::Null)
    };
    check("character_set_client", charset)?;
    let Some(collation) = collation else {
        return Ok(());
    };
    check("collation_connection", collation)?;
    let of = collation.split('_').next().unwrap_or_default();
    if !of.eq_ignore_ascii_case(charset) {
        return Err(Error::Raised(
            1253,
            format!("COLLATION '{collation}' is not valid for CHARACTER SET '{charset}'"),
        ));
    }
    Ok(())
}

/// `value` as the variable `name` takes it: 1231 or 1232 where it cannot be
/// one of its values, and 1235 where ElyraSQL does not do as it says. `now` is
/// what the variable is.
pub(crate) fn check_value(scope: Scope, name: &str, value: Value, now: Value) -> Result<Setting> {
    let Some(var) = var(name) else {
        let scope = match scope {
            Scope::Session => "session",
            _ => "global",
        };
        return Err(Error::Unsupported(format!(
            "{scope} variable is not supported: {name}"
        )));
    };
    let name = var.name;
    let written = || value.to_wire_string().unwrap_or_else(|| "NULL".into());
    let wrong = || {
        Error::Raised(
            1231,
            format!(
                "Variable '{name}' can't be set to the value of '{}'",
                written()
            ),
        )
    };
    let value = match var.kind {
        Kind::Bool => Value::Int(i64::from(boolean(&value).ok_or_else(wrong)?)),
        Kind::Int(least, greatest, block) => {
            let given = whole(&value).ok_or_else(|| {
                Error::Raised(
                    1232,
                    format!("Incorrect argument type to variable '{name}'"),
                )
            })?;
            let taken = given.clamp(i128::from(least), i128::from(greatest));
            let taken = taken - taken % i128::from(block);
            if taken != given {
                diag::warning(1292, || {
                    format!("Truncated incorrect {name} value: '{given}'")
                });
            }
            integer(taken as u64)
        }
        // `SET character_set_results = NULL`: no conversion.
        Kind::Charset if value.is_null() && name == "character_set_results" => value.clone(),
        _ if value.is_null() => return Err(wrong()),
        Kind::SqlMode => Value::Text(sql_mode(&value).map_err(|mode| {
            Error::Raised(
                1231,
                format!("Variable 'sql_mode' can't be set to the value of '{mode}'"),
            )
        })?),
        Kind::Isolation => {
            const LEVELS: [&str; 4] = [
                "READ-UNCOMMITTED",
                "READ-COMMITTED",
                "REPEATABLE-READ",
                "SERIALIZABLE",
            ];
            let text = written();
            let level = match whole(&value) {
                Some(n) => usize::try_from(n).ok().and_then(|n| LEVELS.get(n)),
                None => LEVELS.iter().find(|l| l.eq_ignore_ascii_case(&text)),
            };
            Value::Text((*level.ok_or_else(wrong)?).into())
        }
        Kind::Encryption => {
            let mode = match &value {
                Value::Int(_) | Value::UInt(_) | Value::Bool(_) => {
                    whole(&value).and_then(|n| usize::try_from(n).ok())
                }
                Value::Text(text) => crate::aes::MODES
                    .iter()
                    .position(|mode| mode.eq_ignore_ascii_case(text)),
                _ => {
                    return Err(Error::Raised(
                        1232,
                        format!("Incorrect argument type to variable '{name}'"),
                    ))
                }
            };
            let mode = mode.filter(|&n| n < crate::aes::MODES.len());
            let mode = mode.ok_or_else(wrong)?;
            if !crate::aes::is_supported(mode) {
                return Err(Error::Unsupported(format!(
                    "{name} = {}",
                    crate::aes::MODES[mode]
                )));
            }
            Value::Text(crate::aes::MODES[mode].into())
        }
        Kind::Charset => {
            let charset = written();
            if !crate::vartype::is_charset(&charset) {
                return Err(Error::Raised(
                    1115,
                    format!("Unknown character set: '{charset}'"),
                ));
            }
            Value::Text(charset.to_ascii_lowercase())
        }
        Kind::Collation => {
            let collation = written();
            let charset = collation.split('_').next().unwrap_or_default();
            if !crate::vartype::is_charset(charset) {
                return Err(Error::UnknownCollation(collation));
            }
            Value::Text(collation.to_ascii_lowercase())
        }
        Kind::Switches => {
            let now = now.to_wire_string().unwrap_or_default();
            Value::Text(switches(&now, var.default, &written()).ok_or_else(wrong)?)
        }
        Kind::TimeZone => {
            let zone = written();
            session::check_time_zone(&zone)?;
            Value::Text(zone)
        }
        Kind::Text => Value::Text(written()),
    };
    let has = var.default();
    let refused = |why: &str| {
        let value = value.to_wire_string().unwrap_or_else(|| "NULL".into());
        Err(Error::Unsupported(format!("{name} = {value}: {why}")))
    };
    match var.effect {
        Effect::Fixed if !same(&value, &has) => {
            let has = shown(name, &has).unwrap_or_default();
            refused(&format!("it is always {has} here"))
        }
        Effect::AtLeast if whole(&value) < whole(&has) => {
            refused("no connection is closed for being idle, so it cannot be shorter")
        }
        effect => Ok(Setting {
            name,
            value,
            effect,
        }),
    }
}

fn same(a: &Value, b: &Value) -> bool {
    match (a.to_wire_string(), b.to_wire_string()) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(&b),
        _ => false,
    }
}

fn boolean(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(on) => Some(*on),
        Value::Int(n @ (0 | 1)) => Some(*n == 1),
        Value::UInt(n @ (0 | 1)) => Some(*n == 1),
        Value::Text(text) | Value::Json(text) => match text.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "false" | "no" => Some(false),
            "1" | "on" | "true" | "yes" => Some(true),
            _ => None,
        },
        _ => None,
    }
}

/// A whole number. MySQL takes no text for one; its digits are taken here, as
/// they always were.
fn whole(value: &Value) -> Option<i128> {
    match value {
        Value::Bool(on) => Some(i128::from(*on)),
        Value::Int(n) => Some(i128::from(*n)),
        Value::UInt(n) => Some(i128::from(*n)),
        Value::Text(text) | Value::Json(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// The modes of `value`, or the first that is none. A number is a set of bits,
/// one for each in MySQL's order.
fn sql_mode(value: &Value) -> std::result::Result<String, String> {
    const MODES: [&str; 33] = [
        "REAL_AS_FLOAT",
        "PIPES_AS_CONCAT",
        "ANSI_QUOTES",
        "IGNORE_SPACE",
        "NOT_USED",
        "ONLY_FULL_GROUP_BY",
        "NO_UNSIGNED_SUBTRACTION",
        "NO_DIR_IN_CREATE",
        "NOT_USED_9",
        "NOT_USED_10",
        "NOT_USED_11",
        "NOT_USED_12",
        "NOT_USED_13",
        "NOT_USED_14",
        "NOT_USED_15",
        "NOT_USED_16",
        "NOT_USED_17",
        "NOT_USED_18",
        "ANSI",
        "NO_AUTO_VALUE_ON_ZERO",
        "NO_BACKSLASH_ESCAPES",
        "STRICT_TRANS_TABLES",
        "STRICT_ALL_TABLES",
        "NO_ZERO_IN_DATE",
        "NO_ZERO_DATE",
        "ALLOW_INVALID_DATES",
        "ERROR_FOR_DIVISION_BY_ZERO",
        "TRADITIONAL",
        "NOT_USED_29",
        "HIGH_NOT_PRECEDENCE",
        "NO_ENGINE_SUBSTITUTION",
        "PAD_CHAR_TO_FULL_LENGTH",
        "TIME_TRUNCATE_FRACTIONAL",
    ];
    let known = |mode: &str| {
        !mode.starts_with("NOT_USED") && MODES.iter().any(|m| m.eq_ignore_ascii_case(mode))
    };
    let text = value.to_wire_string().unwrap_or_default();
    if let Value::Int(_) | Value::UInt(_) = value {
        let bits = whole(value).unwrap_or(-1);
        if !(0..1 << MODES.len()).contains(&bits) {
            return Err(text);
        }
        let set = MODES.iter().enumerate().filter(|(i, _)| bits >> i & 1 == 1);
        let set: Vec<&str> = set.map(|(_, mode)| *mode).collect();
        return match set.iter().all(|mode| known(mode)) {
            true => Ok(set.join(",")),
            false => Err(text),
        };
    }
    // MySQL 8 has it no more (1231). Older frameworks set it as they connect,
    // and it asks for nothing: no GRANT creates an account here.
    const GONE: &str = "NO_AUTO_CREATE_USER";
    let modes = || text.split(',').filter(|m| !m.eq_ignore_ascii_case(GONE));
    if modes().count() < text.split(',').count() {
        diag::warning(3090, || {
            format!(
                "Changing sql mode '{GONE}' is deprecated. It will be removed in a future release."
            )
        });
    }
    match modes().find(|m| !m.is_empty() && !known(m)) {
        Some(mode) => Err(mode.to_string()),
        None => Ok(modes().collect::<Vec<_>>().join(",")),
    }
}

/// `optimizer_switch` after `SET optimizer_switch = 'a=off,b=default'`: what
/// is not named keeps its value.
fn switches(now: &str, default: &str, set: &str) -> Option<String> {
    let mut flags: Vec<(&str, &str)> = now.split(',').filter_map(|f| f.split_once('=')).collect();
    let initial = |name: &str| {
        let mut all = default.split(',').filter_map(|f| f.split_once('='));
        all.find(|(flag, _)| *flag == name).map(|(_, on)| on)
    };
    for part in set.split(',').filter(|part| !part.is_empty()) {
        if part.eq_ignore_ascii_case("default") {
            for flag in &mut flags {
                flag.1 = initial(flag.0)?;
            }
            continue;
        }
        let (name, value) = part.split_once('=')?;
        let flag = flags
            .iter_mut()
            .find(|(flag, _)| flag.eq_ignore_ascii_case(name.trim()))?;
        flag.1 = match value.trim().to_ascii_lowercase().as_str() {
            "on" => "on",
            "off" => "off",
            "default" => initial(flag.0)?,
            _ => return None,
        };
    }
    let flags: Vec<String> = flags.iter().map(|(f, on)| format!("{f}={on}")).collect();
    Some(flags.join(","))
}

impl Setting {
    /// A value that was checked when it was set.
    pub(crate) fn kept(name: &'static str, value: &Value) -> Self {
        Setting {
            name,
            value: value.clone(),
            effect: var(name).map_or(Effect::Shown, |var| var.effect),
        }
    }

    /// Whether the variable is to show the value from now on.
    pub(crate) fn is_kept(&self) -> bool {
        self.effect != Effect::Taken
    }

    /// Whether the session is to take it (see `Session::take_setting`).
    pub(crate) fn sets(&self) -> bool {
        self.effect == Effect::Sets
    }

    pub(crate) fn number(&self) -> usize {
        let number = whole(&self.value).unwrap_or_default();
        usize::try_from(number).unwrap_or(usize::MAX)
    }

    pub(crate) fn text(&self) -> String {
        self.value.to_wire_string().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_sorted_and_every_name_can_be_set() {
        assert!(VARS.windows(2).all(|w| w[0].name < w[1].name));
        for var in VARS {
            assert!(
                !matches!(
                    sysvars::settable(var.name),
                    None | Some(sysvars::Settable::Not)
                ),
                "{}",
                var.name
            );
        }
    }

    #[test]
    fn a_scope_holds_until_the_next() {
        let read = |sql| {
            assignments(sql).map(|list| list.into_iter().map(|a| a.variable).collect::<Vec<_>>())
        };
        let var = |scope, name: &str| Some((scope, name.to_string()));
        assert_eq!(
            read("SET GLOBAL a = 1, `B` = 2, @x := 3, @@c = 4, SESSION d = '=,', @@persist.e=5;"),
            Some(vec![
                var(Scope::Global, "a"),
                var(Scope::Global, "b"),
                None,
                var(Scope::Session, "c"),
                var(Scope::Session, "d"),
                var(Scope::Persist, "e"),
            ])
        );
        assert_eq!(
            read("SET global = 1"),
            Some(vec![var(Scope::Session, "global")])
        );
        assert_eq!(read("SET a.b = 1"), Some(vec![var(Scope::Session, "a.b")]));
        assert_eq!(read("SET GLOBAL @a = 1"), None);
        assert_eq!(read("SET NAMES utf8mb4"), None);
        assert_eq!(read("SET GLOBAL TRANSACTION READ ONLY"), None);
    }
}
