//! The text of the account statements (`CREATE USER`, `GRANT`, `SHOW GRANTS
//! FOR` ...), read whole before any of it is carried out: whatever follows a
//! complete statement is MySQL's 1064. `DROP USER u x` used to drop `u`.

use elyra_core::users::priv_bits;
use elyra_core::{Error, Result};

use crate::sqllex::{dash_comment_at, string_literal_text, Tok};
use crate::users::{
    parse_account, parse_account_options, parse_identified, syntax_near, Credential,
};

/// MySQL 8.4's reserved words (`information_schema.KEYWORDS`), which name no
/// account unless quoted. `CURRENT_USER` is one, and stands for one.
const RESERVED: &str = " accessible add all alter analyze and as asc asensitive before between \
bigint binary blob both by call cascade case change char character check collate column condition \
constraint continue convert create cross cume_dist current_date current_time \
current_timestamp current_user cursor database databases day_hour day_microsecond day_minute \
day_second dec decimal declare default delayed delete dense_rank desc describe deterministic \
distinct distinctrow div double drop dual each else elseif empty enclosed escaped except exists \
exit explain false fetch first_value float float4 float8 for force foreign from fulltext function \
generated get grant group grouping groups having high_priority hour_microsecond hour_minute \
hour_second if ignore in index infile inner inout insensitive insert int int1 int2 int3 int4 int8 \
integer intersect interval into io_after_gtids io_before_gtids is iterate join json_table key keys \
kill lag last_value lateral lead leading leave left like limit linear lines load localtime \
localtimestamp lock long longblob longtext loop low_priority match maxvalue mediumblob mediumint \
mediumtext middleint minute_microsecond minute_second mod modifies natural no_write_to_binlog not \
nth_value ntile null numeric of on optimize optimizer_costs option optionally or order out outer \
outfile over partition percent_rank precision primary procedure purge range rank read read_write \
reads real recursive references regexp release rename repeat replace require resignal restrict \
return revoke right rlike row row_number rows schema schemas second_microsecond select sensitive \
separator set show signal smallint spatial specific sql sql_big_result sql_calc_found_rows \
sql_small_result sqlexception sqlstate sqlwarning ssl starting stored straight_join system table \
terminated then tinyblob tinyint tinytext to trailing trigger true undo union unique unlock \
unsigned update usage use using utc_date utc_time utc_timestamp values varbinary varchar \
varcharacter varying virtual when where while window with write xor year_month zerofill ";

fn word_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$' | b'.') || !c.is_ascii()
}

/// The tokens of an account statement, without the `;` that ends it. As
/// MySQL reads it: comments are space, a literal's backslash escapes and
/// doubled quotes are read, a host follows its `@` at once (`'a'@` alone has
/// the empty host, [`Tok::Str`]`("")`), and any other character is a token.
pub(crate) fn tokens(sql: &str) -> Result<Vec<Tok>> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&c) = bytes.get(i) {
        let after_at = matches!(out.last(), Some(Tok::Sym('@'))) && bytes[i - 1] == b'@';
        let start = i;
        if matches!(c, b'\'' | b'"' | b'`') {
            i += 1;
            loop {
                match bytes.get(i) {
                    None => return Err(Error::Parse(format!("near '{}'", &sql[start..]))),
                    Some(b'\\') if c != b'`' => i += 2,
                    Some(&q) if q == c && bytes.get(i + 1) == Some(&c) => i += 2,
                    Some(&q) if q == c => break,
                    Some(_) => i += 1,
                }
            }
            i += 1;
            let literal = &sql[start..i];
            out.push(Tok::Str(if c == b'`' {
                literal[1..literal.len() - 1].replace("``", "`")
            } else {
                string_literal_text(literal)
            }));
        } else if word_char(c) {
            while bytes.get(i).is_some_and(|&c| word_char(c)) {
                i += 1;
            }
            out.push(Tok::Word(sql[start..i].to_string()));
        } else {
            if after_at {
                out.push(Tok::Str(String::new()));
            }
            if c.is_ascii_whitespace() || c == 0x0b {
                i += 1;
            } else if c == b'#' || dash_comment_at(bytes, i) {
                while bytes.get(i).is_some_and(|&c| c != b'\n') {
                    i += 1;
                }
            } else if c == b'/' && bytes.get(i + 1) == Some(&b'*') {
                i = sql[i + 2..]
                    .find("*/")
                    .map_or(sql.len(), |at| i + 2 + at + 2);
            } else {
                out.push(Tok::Sym(char::from(c)));
                i += 1;
            }
        }
    }
    if matches!(out.last(), Some(Tok::Sym('@'))) {
        out.push(Tok::Str(String::new()));
    }
    while matches!(out.last(), Some(Tok::Sym(';'))) {
        out.pop();
    }
    Ok(out)
}

/// Whether an unquoted `word` can name an account: an identifier, which a
/// number, a name with a `.` in it or a reserved word is not.
pub(crate) fn names_account(word: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let lower = word.to_ascii_lowercase();
    let number = digits(word)
        || lower
            .split_once('e')
            .is_some_and(|(mantissa, exponent)| digits(mantissa) && digits(exponent))
        || word
            .strip_prefix("0x")
            .is_some_and(|hex| !hex.is_empty() && hex.bytes().all(|c| c.is_ascii_hexdigit()))
        || word
            .strip_prefix("0b")
            .is_some_and(|bits| !bits.is_empty() && bits.bytes().all(|c| matches!(c, b'0' | b'1')));
    !number && !word.contains('.') && !RESERVED.contains(&format!(" {lower} "))
}

/// An account as it is written: its name and its host.
pub(crate) type Account = (String, String);

/// `account [, account ...]` at `i`, and the index after them.
fn accounts(toks: &[Tok], mut i: usize) -> Result<(Vec<Account>, usize)> {
    let mut found = Vec::new();
    loop {
        let (name, host, next) = parse_account(toks, i).ok_or_else(|| syntax_near(toks, i))?;
        found.push((name, host));
        i = next;
        if !matches!(toks.get(i), Some(Tok::Sym(','))) {
            return Ok((found, i));
        }
        i += 1;
    }
}

/// An account of `CREATE USER` or `ALTER USER`, and the password it sets.
pub(crate) struct Spec {
    pub account: Account,
    pub credential: Option<Credential>,
}

/// One privilege of a `GRANT` or `REVOKE`, and the columns it is for.
struct Named {
    /// In upper case, its words one space apart: `CREATE TEMPORARY TABLES`.
    name: String,
    columns: Vec<String>,
}

pub(crate) enum Stmt {
    CreateRole {
        if_not_exists: bool,
        accounts: Vec<Account>,
    },
    /// `DROP USER` or `DROP ROLE`.
    Drop {
        op: &'static str,
        if_exists: bool,
        accounts: Vec<Account>,
    },
    CreateUser {
        if_not_exists: bool,
        specs: Vec<Spec>,
        /// `ACCOUNT LOCK` or `UNLOCK`.
        lock: Option<bool>,
    },
    AlterUser {
        if_exists: bool,
        specs: Vec<Spec>,
        lock: Option<bool>,
    },
    SetPassword {
        account: Account,
        password: String,
    },
    /// `GRANT` or `REVOKE` of privileges.
    Privileges(Privileges),
    /// `GRANT` or `REVOKE` of roles.
    Roles {
        /// `REVOKE IF EXISTS`.
        if_exists: bool,
        roles: Vec<Account>,
        accounts: Vec<Account>,
        ignore_unknown: bool,
    },
}

pub(crate) struct Privileges {
    /// The set they are ([`elyra_core::users::privset_from_actions`]).
    pub bits: u32,
    /// The columns of `SELECT (a, b)`.
    pub columns: Vec<String>,
    /// Whether one of them is none a table has.
    illegal_on_table: bool,
    pub accounts: Vec<Account>,
    /// `REVOKE ... IGNORE UNKNOWN USER`.
    pub ignore_unknown: bool,
}

/// The privileges MySQL has, by how many words name them. `true`: one a table
/// has.
const PRIVILEGES: &[(&str, bool)] = &[
    ("CREATE TEMPORARY TABLES", false),
    ("ALL PRIVILEGES", true),
    ("ALTER ROUTINE", false),
    ("CREATE ROLE", false),
    ("CREATE ROUTINE", false),
    ("CREATE TABLESPACE", false),
    ("CREATE USER", false),
    ("CREATE VIEW", true),
    ("DROP ROLE", false),
    ("GRANT OPTION", true),
    ("LOCK TABLES", false),
    ("REPLICATION CLIENT", false),
    ("REPLICATION SLAVE", false),
    ("SHOW DATABASES", false),
    ("SHOW VIEW", true),
    ("ALL", true),
    ("ALTER", true),
    ("CREATE", true),
    ("DELETE", true),
    ("DROP", true),
    ("EVENT", false),
    ("EXECUTE", false),
    ("FILE", false),
    ("INDEX", true),
    ("INSERT", true),
    ("PROCESS", false),
    ("REFERENCES", true),
    ("RELOAD", false),
    ("SELECT", true),
    ("SHUTDOWN", false),
    ("SUPER", false),
    ("TRIGGER", true),
    ("UPDATE", true),
    ("USAGE", true),
    // ElyraSQL's own.
    ("ADMIN", true),
    ("CONNECT", true),
    ("TRUNCATE", true),
    ("WRITE", true),
];

/// MySQL's dynamic privileges, which ElyraSQL does not have: they are
/// accepted, as `CREATE VIEW` is, and give nothing.
fn dynamic_privilege(word: &str) -> bool {
    let name = word.to_ascii_uppercase();
    name.ends_with("_ADMIN")
        || [
            "ALLOW_NONEXISTENT_DEFINER",
            "AUDIT_ABORT_EXEMPT",
            "FIREWALL_EXEMPT",
            "FLUSH_OPTIMIZER_COSTS",
            "FLUSH_PRIVILEGES",
            "FLUSH_STATUS",
            "FLUSH_TABLES",
            "FLUSH_USER_RESOURCES",
            "GROUP_REPLICATION_STREAM",
            "INNODB_REDO_LOG_ARCHIVE",
            "INNODB_REDO_LOG_ENABLE",
            "NDB_STORED_USER",
            "OPTIMIZE_LOCAL_TABLE",
            "REPLICATION_APPLIER",
            "RESOURCE_GROUP_USER",
            "SENSITIVE_VARIABLES_OBSERVER",
            "SET_ANY_DEFINER",
            "SHOW_ROUTINE",
            "SYSTEM_USER",
            "TRANSACTION_GTID_TAG",
        ]
        .contains(&name.as_str())
}

/// `privilege [(column, ...)] [, privilege ...]` at `i`, up to `ON`.
fn privileges(toks: &[Tok], mut i: usize) -> Result<(Vec<Named>, usize)> {
    let mut found = Vec::new();
    loop {
        let start = i;
        let words = |name: &str| {
            name.split(' ')
                .enumerate()
                .all(|(k, word)| toks.get(start + k).is_some_and(|t| t.is_word(word)))
        };
        let name = match PRIVILEGES.iter().find(|(name, _)| words(name)) {
            Some((name, _)) => {
                i += name.split(' ').count();
                name.to_string()
            }
            // One MySQL would look for among its dynamic privileges.
            None => match toks.get(i) {
                Some(Tok::Word(word)) if dynamic_privilege(word) => {
                    i += 1;
                    word.to_ascii_uppercase()
                }
                Some(Tok::Word(word)) if names_account(word) => {
                    return Err(Error::Raised(
                        1149,
                        format!(
                            "You have an error in your SQL syntax; check the manual that \
                             corresponds to your MySQL server version for the right syntax to \
                             use: there is no privilege {word}"
                        ),
                    ))
                }
                _ => return Err(syntax_near(toks, i)),
            },
        };
        let mut columns = Vec::new();
        if matches!(toks.get(i), Some(Tok::Sym('('))) {
            if !["SELECT", "INSERT", "UPDATE", "REFERENCES"].contains(&name.as_str()) {
                return Err(syntax_near(toks, i));
            }
            loop {
                match toks.get(i + 1) {
                    Some(Tok::Str(column)) => columns.push(column.clone()),
                    Some(Tok::Word(column)) if names_account(column) => {
                        columns.push(column.clone())
                    }
                    _ => return Err(syntax_near(toks, i + 1)),
                }
                i += 2;
                match toks.get(i) {
                    Some(Tok::Sym(',')) => {}
                    Some(Tok::Sym(')')) => break,
                    _ => return Err(syntax_near(toks, i)),
                }
            }
            i += 1;
        }
        found.push(Named { name, columns });
        // ALL stands alone.
        let all = found
            .iter()
            .any(|p| p.name == "ALL" || p.name == "ALL PRIVILEGES");
        match toks.get(i) {
            Some(t) if t.is_word("on") => return Ok((found, i)),
            Some(Tok::Sym(',')) if !all => i += 1,
            _ => return Err(syntax_near(toks, i)),
        }
    }
}

/// `IGNORE UNKNOWN USER` at `i`, the end of a `REVOKE`, and the index after.
fn ignores_unknown(toks: &[Tok], i: usize) -> (bool, usize) {
    let there = ["ignore", "unknown", "user"]
        .iter()
        .enumerate()
        .all(|(at, word)| toks.get(i + at).is_some_and(|t| t.is_word(word)));
    (there, if there { i + 3 } else { i })
}

/// Read an account statement: any but those for one routine, `RENAME USER`,
/// `REVOKE ALL PRIVILEGES, GRANT OPTION` and the SHOWs, which are read where
/// they are carried out.
pub(crate) fn parse(toks: &[Tok]) -> Result<Stmt> {
    let word = |i: usize, kw: &str| toks.get(i).is_some_and(|t| t.is_word(kw));
    let ended = |i: usize| match toks.get(i) {
        None => Ok(()),
        Some(_) => Err(syntax_near(toks, i)),
    };
    // `IF [NOT] EXISTS` at `i`, and the index after it.
    let if_exists = |i: usize, not: bool| {
        if !word(i, "if") {
            return Ok((false, i));
        }
        let at = if not { i + 2 } else { i + 1 };
        if not && !word(i + 1, "not") {
            return Err(syntax_near(toks, i + 1));
        }
        if !word(at, "exists") {
            return Err(syntax_near(toks, at));
        }
        Ok((true, at + 1))
    };
    let specs = |mut i: usize| -> Result<(Vec<Spec>, Option<bool>)> {
        let mut found = Vec::new();
        loop {
            let (name, host, next) = parse_account(toks, i).ok_or_else(|| syntax_near(toks, i))?;
            let (credential, next) = parse_identified(toks, next)?;
            found.push(Spec {
                account: (name, host),
                credential,
            });
            i = next;
            if !matches!(toks.get(i), Some(Tok::Sym(','))) {
                return Ok((found, parse_account_options(toks, i)?));
            }
            i += 1;
        }
    };

    if (word(0, "create") || word(0, "drop")) && word(1, "role") {
        let create = word(0, "create");
        let (exists, i) = if_exists(2, create)?;
        let (accounts, end) = accounts(toks, i)?;
        ended(end)?;
        return Ok(if create {
            Stmt::CreateRole {
                if_not_exists: exists,
                accounts,
            }
        } else {
            Stmt::Drop {
                op: "DROP ROLE",
                if_exists: exists,
                accounts,
            }
        });
    }
    if word(0, "create") {
        let (if_not_exists, i) = if_exists(2, true)?;
        let (specs, lock) = specs(i)?;
        return Ok(Stmt::CreateUser {
            if_not_exists,
            specs,
            lock,
        });
    }
    if word(0, "drop") {
        let (if_exists, i) = if_exists(2, false)?;
        let (accounts, end) = accounts(toks, i)?;
        ended(end)?;
        return Ok(Stmt::Drop {
            op: "DROP USER",
            if_exists,
            accounts,
        });
    }
    if word(0, "alter") {
        let (if_exists, i) = if_exists(2, false)?;
        let (specs, lock) = specs(i)?;
        return Ok(Stmt::AlterUser {
            if_exists,
            specs,
            lock,
        });
    }
    if word(0, "set") {
        return set_password(toks);
    }
    let grant = word(0, "grant");
    if !grant && !word(0, "revoke") {
        return Err(Error::Parse("unsupported user-management statement".into()));
    }
    let sep = if grant { "to" } else { "from" };
    let (if_exists, start) = if grant {
        (false, 1)
    } else {
        if_exists(1, false)?
    };
    if !toks.iter().any(|t| t.is_word("on")) {
        let (roles, end) = accounts(toks, start)?;
        if !word(end, sep) {
            return Err(syntax_near(toks, end));
        }
        let (accounts, mut end) = accounts(toks, end + 1)?;
        let mut ignore_unknown = false;
        if grant && word(end, "with") {
            if !word(end + 1, "admin") {
                return Err(syntax_near(toks, end + 1));
            }
            if !word(end + 2, "option") {
                return Err(syntax_near(toks, end + 2));
            }
            ended(end + 3)?;
            return Err(Error::Unsupported("WITH ADMIN OPTION".into()));
        }
        if !grant {
            (ignore_unknown, end) = ignores_unknown(toks, end);
        }
        ended(end)?;
        return Ok(Stmt::Roles {
            if_exists,
            roles,
            accounts,
            ignore_unknown,
        });
    }

    let (named, on) = privileges(toks, start)?;
    // What it is on is read by `mysql_grant_scope`.
    let to = (on + 1..toks.len())
        .rfind(|&i| toks[i].is_word(sep))
        .ok_or_else(|| syntax_near(toks, toks.len()))?;
    if to == on + 1 {
        return Err(syntax_near(toks, to));
    }
    let (accounts, mut end) = accounts(toks, to + 1)?;
    let bits = elyra_core::users::privset_from_actions(
        named
            .iter()
            .filter(|p| p.columns.is_empty())
            .map(|p| &p.name),
    );
    let mut ignore_unknown = false;
    if grant {
        if word(end, "with") {
            if !word(end + 1, "grant") {
                return Err(syntax_near(toks, end + 1));
            }
            if !word(end + 2, "option") {
                return Err(syntax_near(toks, end + 2));
            }
            end += 3;
            // ALL has it. Without ALL, GRANT OPTION on `*.*` is all of ADMIN
            // here, far more than what was asked for, and on a table it lets
            // the account grant nothing.
            if bits & priv_bits::GRANT_OPTION == 0 && !word(end, "as") {
                ended(end)?;
                return Err(Error::Unsupported(
                    "WITH GRANT OPTION for less than ALL PRIVILEGES".into(),
                ));
            }
        }
        if word(end, "as") {
            return Err(Error::Unsupported("GRANT ... AS user".into()));
        }
    } else {
        (ignore_unknown, end) = ignores_unknown(toks, end);
    }
    ended(end)?;
    let illegal_on_table = named.iter().any(|p| {
        !PRIVILEGES
            .iter()
            .any(|(name, on_table)| *on_table && *name == p.name)
    });
    // ElyraSQL has SELECT on a column alone. `INSERT (a)` used to give it.
    if let Some(other) = named
        .iter()
        .find(|p| !p.columns.is_empty() && p.name != "SELECT")
    {
        return Err(Error::Unsupported(format!(
            "{} on single columns",
            other.name
        )));
    }
    Ok(Stmt::Privileges(Privileges {
        bits,
        columns: named.into_iter().flat_map(|p| p.columns).collect(),
        illegal_on_table,
        accounts,
        ignore_unknown,
    }))
}

impl Privileges {
    /// MySQL's 1144: a privilege no table has on a table, or columns on more
    /// than a table.
    pub(crate) fn illegal_on(&self, table: Option<&String>) -> bool {
        match table {
            Some(_) => self.illegal_on_table,
            None => !self.columns.is_empty(),
        }
    }
}

/// `SET PASSWORD FOR account = 'pw'`. `TO RANDOM`, `REPLACE` and `RETAIN
/// CURRENT PASSWORD` are refused (1235); MySQL 5.7's `= PASSWORD('pw')` is
/// a syntax error, as in MySQL 8.4. They used to set the empty password, or
/// the first string anywhere after `=`.
fn set_password(toks: &[Tok]) -> Result<Stmt> {
    let word = |i: usize, kw: &str| toks.get(i).is_some_and(|t| t.is_word(kw));
    let not_supported = |what: &str| Error::Unsupported(format!("{what} is not supported"));
    let (account, i) = if word(2, "for") {
        let (name, host, i) = parse_account(toks, 3).ok_or_else(|| syntax_near(toks, 3))?;
        (Some((name, host)), i)
    } else {
        (None, 2)
    };
    if word(i, "to") && word(i + 1, "random") {
        return Err(not_supported("SET PASSWORD ... TO RANDOM"));
    }
    if !matches!(toks.get(i), Some(Tok::Sym('='))) {
        return Err(syntax_near(toks, i));
    }
    let Some(Tok::Str(password)) = toks.get(i + 1) else {
        return Err(syntax_near(toks, i + 1));
    };
    if word(i + 2, "replace") || word(i + 2, "retain") {
        return Err(not_supported("REPLACE or RETAIN CURRENT PASSWORD"));
    }
    if toks.len() > i + 2 {
        return Err(syntax_near(toks, i + 2));
    }
    let Some(account) = account else {
        return Err(Error::Query(
            "SET PASSWORD without FOR is not supported (specify FOR '<user>')".into(),
        ));
    };
    Ok(Stmt::SetPassword {
        account,
        password: password.clone(),
    })
}

/// What a `SHOW GRANTS` or `SHOW CREATE USER` asks about.
pub(crate) enum Shown {
    /// No account named: whoever asks.
    Unnamed,
    /// `CURRENT_USER[()]`.
    Current,
    Named(Account),
}

/// Read `SHOW GRANTS [FOR account [USING role, ...]]` or `SHOW CREATE USER
/// account`.
pub(crate) fn parse_show(toks: &[Tok]) -> Result<Shown> {
    let word = |i: usize, kw: &str| toks.get(i).is_some_and(|t| t.is_word(kw));
    let grants = word(1, "grants");
    if grants {
        match toks.get(2) {
            None => return Ok(Shown::Unnamed),
            Some(t) if t.is_word("for") => {}
            Some(_) => return Err(syntax_near(toks, 2)),
        }
    }
    let (shown, end) = match crate::users::current_user_at(toks, 3) {
        Some(end) => (Shown::Current, end),
        None => {
            let (name, host, end) = parse_account(toks, 3).ok_or_else(|| syntax_near(toks, 3))?;
            (Shown::Named((name, host)), end)
        }
    };
    if grants && word(end, "using") {
        let (_, end) = accounts(toks, end + 1)?;
        if end < toks.len() {
            return Err(syntax_near(toks, end));
        }
        return Err(Error::Unsupported("SHOW GRANTS ... USING role".into()));
    }
    if end < toks.len() {
        return Err(syntax_near(toks, end));
    }
    Ok(shown)
}

/// `CURRENT_USER[()]` in `toks` as the account it stands for, `name`@`host`.
pub(crate) fn name_current_user(toks: Vec<Tok>, name: &str, host: &str) -> Vec<Tok> {
    let mut out = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        match crate::users::current_user_at(&toks, i) {
            Some(end) => {
                out.extend([Tok::Str(name.into()), Tok::Sym('@'), Tok::Str(host.into())]);
                i = end;
            }
            None => {
                out.push(toks[i].clone());
                i += 1;
            }
        }
    }
    out
}
