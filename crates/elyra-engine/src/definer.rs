//! MySQL's definer clauses on stored objects:
//!
//! ```sql
//! CREATE [OR REPLACE] [ALGORITHM = {UNDEFINED|MERGE|TEMPTABLE}]
//!     [DEFINER = account] [SQL SECURITY {DEFINER|INVOKER}] VIEW ...
//! ALTER [the same] VIEW ...
//! CREATE [DEFINER = account] {PROCEDURE|FUNCTION|TRIGGER|EVENT} ...
//! ```
//!
//! `mysqldump` writes them on every view and routine, and the parser accepts
//! none of them, so each such statement was refused. They are taken out of the
//! statement text before it is parsed. A view's definer and security type are
//! recorded beside it (`viewsec::<name>`) and decide whose privileges it runs
//! with and what `CURRENT_USER()` is inside it; beside them go its algorithm
//! and the `WITH CHECK OPTION` at its end. For routines and triggers the
//! clause is accepted and not recorded: they run as `root@%`, the definer
//! `information_schema` reports for them.

use serde::{Deserialize, Serialize};

/// What the clauses of one `CREATE` said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Clauses {
    /// `DEFINER = account`, as `user@host`; `None` when absent or
    /// `CURRENT_USER` (the creator, resolved when the view is stored).
    pub definer: Option<String>,
    /// `SQL SECURITY INVOKER` (`true`) or `DEFINER`.
    pub invoker: Option<bool>,
    pub algorithm: Option<Algorithm>,
    /// What `WITH CHECK OPTION` at its end says.
    pub check: CheckOption,
    /// It is an `ALTER VIEW`, run as a `CREATE OR REPLACE` of a view that
    /// must exist.
    pub alter: bool,
}

impl Clauses {
    /// What to record of a view. `before` is what an `ALTER VIEW` found,
    /// which it keeps where it says nothing, as in MySQL; the `CHECK OPTION`
    /// goes unless it is said again.
    pub(crate) fn security(
        self,
        before: Option<ViewSecurity>,
        creator: impl FnOnce() -> String,
    ) -> ViewSecurity {
        let (definer, invoker, algorithm) = match before {
            Some(before) => (Some(before.definer), before.invoker, before.algorithm),
            None => (None, false, Algorithm::Undefined),
        };
        ViewSecurity {
            definer: self.definer.or(definer).unwrap_or_else(creator),
            invoker: self.invoker.unwrap_or(invoker),
            algorithm: self.algorithm.unwrap_or(algorithm),
            check: self.check,
        }
    }
}

/// A view's `ALGORITHM`. It changes no plan here; a view made `TEMPTABLE`
/// cannot be written through.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Algorithm {
    #[default]
    Undefined,
    Merge,
    Temptable,
}

impl Algorithm {
    pub fn name(self) -> &'static str {
        match self {
            Algorithm::Undefined => "UNDEFINED",
            Algorithm::Merge => "MERGE",
            Algorithm::Temptable => "TEMPTABLE",
        }
    }
}

/// A view's `WITH [CASCADED | LOCAL] CHECK OPTION`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CheckOption {
    #[default]
    None,
    Local,
    Cascaded,
}

impl CheckOption {
    /// As `information_schema.VIEWS` has it.
    pub fn name(self) -> &'static str {
        match self {
            CheckOption::None => "NONE",
            CheckOption::Local => "LOCAL",
            CheckOption::Cascaded => "CASCADED",
        }
    }

    /// As `SHOW CREATE VIEW` ends with it.
    pub fn clause(self) -> &'static str {
        match self {
            CheckOption::None => "",
            CheckOption::Local => " WITH LOCAL CHECK OPTION",
            CheckOption::Cascaded => " WITH CASCADED CHECK OPTION",
        }
    }
}

/// A view's recorded definer and security type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewSecurity {
    /// The account the view runs as, `user@host`.
    pub definer: String,
    /// `SQL SECURITY INVOKER`: it runs with the privileges of whoever queries
    /// it, who must be able to read the tables it reads.
    pub invoker: bool,
    #[serde(skip)]
    pub algorithm: Algorithm,
    #[serde(skip)]
    pub check: CheckOption,
}

impl ViewSecurity {
    /// A view created before definers were recorded: it has always run as an
    /// administrator, the `root@%` that `information_schema` reported.
    pub fn legacy() -> Self {
        ViewSecurity {
            definer: crate::sessfn::DEFINER.into(),
            invoker: false,
            algorithm: Algorithm::Undefined,
            check: CheckOption::None,
        }
    }
}

/// `viewsec::<name>`.
pub fn view_security_key(name: &str) -> Vec<u8> {
    format!("viewsec::{name}").into_bytes()
}

/// The algorithm and the check option follow the rest as a byte each: an
/// entry from before they were kept ends there, and an older version reads
/// this one without them.
pub fn encode(security: &ViewSecurity) -> Vec<u8> {
    let mut bytes = bincode::serialize(security).unwrap_or_default();
    bytes.push(security.algorithm as u8);
    bytes.push(security.check as u8);
    bytes
}

pub fn decode(mut bytes: &[u8]) -> ViewSecurity {
    let Ok(mut security) = bincode::deserialize_from::<_, ViewSecurity>(&mut bytes) else {
        return ViewSecurity::legacy();
    };
    security.algorithm = match bytes.first() {
        Some(1) => Algorithm::Merge,
        Some(2) => Algorithm::Temptable,
        _ => Algorithm::Undefined,
    };
    security.check = match bytes.get(1) {
        Some(1) => CheckOption::Local,
        Some(2) => CheckOption::Cascaded,
        _ => CheckOption::None,
    };
    security
}

/// Take a `WITH [CASCADED | LOCAL] CHECK OPTION` off the end of `sql`, a
/// `CREATE VIEW`.
fn strip_check_option(sql: &str) -> (&str, CheckOption) {
    let none = (sql, CheckOption::None);
    let mut tokens = crate::spanned_tokens(sql);
    while tokens
        .last()
        .is_some_and(|(token, _)| *token == crate::SpanTok::Punct(b';'))
    {
        tokens.pop();
    }
    let mut last = |word: &str| {
        let found = tokens.last().is_some_and(|(token, at)| {
            *token == crate::SpanTok::Word && sql[at.clone()].eq_ignore_ascii_case(word)
        });
        found
            .then(|| tokens.pop().map(|(_, at)| at.start))
            .flatten()
    };
    if last("option").is_none() || last("check").is_none() {
        return none;
    }
    let option = match last("local") {
        Some(_) => CheckOption::Local,
        None => {
            last("cascaded");
            CheckOption::Cascaded
        }
    };
    match last("with") {
        Some(at) => (sql[..at].trim_end(), option),
        None => none,
    }
}

/// Take the definer clauses out of a `CREATE` statement, or `None` when it has
/// none (or is not a `CREATE` of a view, routine, trigger or event).
///
/// Returns the statement without them, and what they said. A clause the object
/// cannot carry (`SQL SECURITY` or `ALGORITHM` before `PROCEDURE`) is left in
/// place, so the parser refuses it as before.
pub fn strip(sql: &str) -> Option<(String, Clauses)> {
    let mut s = Scanner::new(sql);
    s.skip_space();
    let alter = s.word("alter");
    if !alter && !s.word("create") {
        return None;
    }
    let mut kept = String::from(if alter { "CREATE OR REPLACE" } else { "CREATE" });
    s.skip_space();
    let after_create = s.pos;
    if !alter && s.word("or") {
        s.skip_space();
        if !s.word("replace") {
            return None;
        }
        kept.push_str(" OR REPLACE");
        s.skip_space();
    } else {
        s.pos = after_create;
    }
    let mut clauses = Clauses {
        alter,
        ..Clauses::default()
    };
    let mut view_only = alter;
    let mut any = false;
    loop {
        s.skip_space();
        let at = s.pos;
        if s.word("algorithm") {
            s.skip_space();
            if !s.symbol('=') {
                return None;
            }
            s.skip_space();
            let alg = s.ident()?.to_ascii_lowercase();
            clauses.algorithm = Some(match alg.as_str() {
                "undefined" => Algorithm::Undefined,
                "merge" => Algorithm::Merge,
                "temptable" => Algorithm::Temptable,
                _ => return None,
            });
            view_only = true;
            any = true;
            continue;
        }
        s.pos = at;
        if s.word("definer") {
            s.skip_space();
            if !s.symbol('=') {
                return None;
            }
            s.skip_space();
            clauses.definer = s.account()?;
            any = true;
            continue;
        }
        s.pos = at;
        if s.word("sql") {
            s.skip_space();
            if !s.word("security") {
                return None;
            }
            s.skip_space();
            let kind = s.ident()?.to_ascii_lowercase();
            clauses.invoker = match kind.as_str() {
                "definer" => Some(false),
                "invoker" => Some(true),
                _ => return None,
            };
            view_only = true;
            any = true;
            continue;
        }
        s.pos = at;
        break;
    }
    let object_at = s.pos;
    let object = s.ident()?.to_ascii_lowercase();
    let mut rest = &sql[object_at..];
    if object == "view" {
        (rest, clauses.check) = strip_check_option(rest);
    }
    if !any && !alter && clauses.check == CheckOption::None {
        return None;
    }
    let fits = match object.as_str() {
        "view" => true,
        "procedure" | "function" | "trigger" | "event" => !view_only,
        _ => false,
    };
    if !fits {
        return None;
    }
    Some((format!("{kept} {rest}"), clauses))
}

struct Scanner<'a> {
    sql: &'a str,
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn new(sql: &'a str) -> Self {
        Scanner { sql, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.sql[self.pos..]
    }

    fn skip_space(&mut self) {
        let trimmed = self.rest().trim_start();
        self.pos = self.sql.len() - trimmed.len();
    }

    /// The keyword `kw`, case-insensitively, as a whole word.
    fn word(&mut self, kw: &str) -> bool {
        let rest = self.rest();
        let Some(head) = rest.get(..kw.len()) else {
            return false;
        };
        let boundary = rest[kw.len()..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '$'));
        if head.eq_ignore_ascii_case(kw) && boundary {
            self.pos += kw.len();
            true
        } else {
            false
        }
    }

    fn symbol(&mut self, c: char) -> bool {
        if self.rest().starts_with(c) {
            self.pos += c.len_utf8();
            true
        } else {
            false
        }
    }

    /// An unquoted identifier.
    fn ident(&mut self) -> Option<&'a str> {
        let rest = self.rest();
        let len = rest
            .char_indices()
            .find(|&(_, c)| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .map_or(rest.len(), |(i, _)| i);
        if len == 0 {
            return None;
        }
        self.pos += len;
        Some(&rest[..len])
    }

    /// A name, unquoted or in `` ` ``, `'` or `"` quotes (a doubled quote is
    /// one quote character).
    fn name(&mut self) -> Option<String> {
        let rest = self.rest();
        let Some(q) = rest
            .chars()
            .next()
            .filter(|c| matches!(c, '`' | '\'' | '"'))
        else {
            return self.ident().map(str::to_string);
        };
        let mut out = String::new();
        let mut chars = rest[1..].char_indices();
        while let Some((i, c)) = chars.next() {
            if c == q {
                if rest[1 + i + 1..].starts_with(q) {
                    out.push(q);
                    chars.next();
                    continue;
                }
                self.pos += 1 + i + 1;
                return Some(out);
            }
            out.push(c);
        }
        None
    }

    /// `user[@host]` in any quoting, or `CURRENT_USER[()]`, which is `None`:
    /// the creator, known only when the statement runs.
    fn account(&mut self) -> Option<Option<String>> {
        let at = self.pos;
        if self.word("current_user") {
            let after = self.pos;
            self.skip_space();
            if !(self.symbol('(') && {
                self.skip_space();
                self.symbol(')')
            }) {
                self.pos = after;
            }
            return Some(None);
        }
        self.pos = at;
        let user = self.name()?;
        // Lower-cased, as MySQL stores an account's host.
        let host = if self.symbol('@') {
            self.name()?.to_lowercase()
        } else {
            "%".into()
        };
        Some(Some(format!("{user}@{host}")))
    }
}

#[cfg(test)]
mod tests {
    use super::{decode, encode, strip, Algorithm, CheckOption, Clauses, ViewSecurity};

    fn clauses(definer: Option<&str>, invoker: Option<bool>) -> Clauses {
        Clauses {
            definer: definer.map(str::to_string),
            invoker,
            ..Clauses::default()
        }
    }

    /// `ALTER VIEW`, and the option at the end of a view.
    #[test]
    fn a_view_keeps_its_algorithm_and_check_option() {
        for (sql, algorithm, check, alter, rest) in [
            (
                "ALTER ALGORITHM=MERGE VIEW v (a) AS SELECT 1 WITH CHECK OPTION;",
                Some(Algorithm::Merge),
                CheckOption::Cascaded,
                true,
                "CREATE OR REPLACE VIEW v (a) AS SELECT 1",
            ),
            (
                "create view v as select 1 with /* x */ Local check\noption",
                None,
                CheckOption::Local,
                false,
                "CREATE view v as select 1",
            ),
            (
                "CREATE VIEW v AS SELECT 'WITH CHECK OPTION' WITH CASCADED CHECK OPTION",
                None,
                CheckOption::Cascaded,
                false,
                "CREATE VIEW v AS SELECT 'WITH CHECK OPTION'",
            ),
            (
                "ALTER VIEW v AS SELECT 1",
                None,
                CheckOption::None,
                true,
                "CREATE OR REPLACE VIEW v AS SELECT 1",
            ),
        ] {
            let (out, got) = strip(sql).unwrap_or_else(|| panic!("{sql}"));
            let want = Clauses {
                algorithm,
                check,
                alter,
                ..Clauses::default()
            };
            assert_eq!(got, want, "{sql}");
            assert_eq!(out, rest, "{sql}");
        }
    }

    /// An entry from before the algorithm and the option were kept is read as
    /// it was, not as an administrator's.
    #[test]
    fn recorded_security_is_read_in_both_forms() {
        let security = ViewSecurity {
            definer: "app@%".into(),
            invoker: true,
            algorithm: Algorithm::Temptable,
            check: CheckOption::Local,
        };
        let bytes = encode(&security);
        assert_eq!(decode(&bytes), security);
        let old = decode(&bytes[..bytes.len() - 2]);
        assert_eq!(
            old,
            ViewSecurity {
                algorithm: Algorithm::Undefined,
                check: CheckOption::None,
                ..security
            }
        );
    }

    /// The forms `mysqldump` writes, and the ones people type.
    #[test]
    fn view_clauses_are_taken_out() {
        for (sql, want, rest) in [
            (
                "CREATE ALGORITHM=UNDEFINED DEFINER=`root`@`%` SQL SECURITY DEFINER VIEW `v` AS SELECT 1",
                Clauses {
                    algorithm: Some(Algorithm::Undefined),
                    ..clauses(Some("root@%"), Some(false))
                },
                "CREATE VIEW `v` AS SELECT 1",
            ),
            (
                "create or replace sql security invoker view v as select 1",
                clauses(None, Some(true)),
                "CREATE OR REPLACE view v as select 1",
            ),
            (
                "CREATE DEFINER = 'app'@'10.0.0.%' VIEW v AS SELECT 1",
                clauses(Some("app@10.0.0.%"), None),
                "CREATE VIEW v AS SELECT 1",
            ),
            (
                "CREATE DEFINER=CURRENT_USER() SQL SECURITY INVOKER VIEW v AS SELECT 1",
                clauses(None, Some(true)),
                "CREATE VIEW v AS SELECT 1",
            ),
            (
                "CREATE DEFINER=app VIEW v AS SELECT 1",
                clauses(Some("app@%"), None),
                "CREATE VIEW v AS SELECT 1",
            ),
        ] {
            let (out, got) = strip(sql).unwrap_or_else(|| panic!("{sql}"));
            assert_eq!(got, want, "{sql}");
            assert_eq!(out, rest, "{sql}");
        }
    }

    #[test]
    fn a_routine_takes_only_a_definer() {
        let (out, got) =
            strip("CREATE DEFINER=`root`@`%` PROCEDURE p() BEGIN SELECT 1; END").unwrap();
        assert_eq!(got, clauses(Some("root@%"), None));
        assert_eq!(out, "CREATE PROCEDURE p() BEGIN SELECT 1; END");
        assert!(strip("CREATE SQL SECURITY INVOKER PROCEDURE p() BEGIN END").is_none());
        assert!(strip(
            "CREATE ALGORITHM=MERGE TRIGGER t BEFORE INSERT ON x FOR EACH ROW SET NEW.a = 1"
        )
        .is_none());
    }

    #[test]
    fn statements_without_clauses_are_left_alone() {
        for sql in [
            "CREATE VIEW v AS SELECT 1",
            "CREATE TABLE definer (id INT)",
            "SELECT 'DEFINER=x'",
            "ALTER TABLE t ADD COLUMN view INT",
            "CREATE VIEW v AS SELECT 'WITH CHECK OPTION'",
            "CREATE ALGORITHM=FAST VIEW v AS SELECT 1",
        ] {
            assert!(strip(sql).is_none(), "{sql}");
        }
    }
}
