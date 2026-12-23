//! A session's user variables: `@name`, each a value and, when it is a string
//! of another collation than the default, the collation it was given with.
//! `SET @u = 'A' COLLATE utf8mb4_bin` keeps `@u = 'a'` false.

use std::collections::HashMap;

use elyra_core::Value;

/// The variables, by lowercased name.
#[derive(Debug, Clone, Default)]
pub(crate) struct UserVars {
    vars: HashMap<String, (Value, Option<String>)>,
}

impl UserVars {
    pub(crate) fn set(&mut self, name: &str, value: Value, collation: Option<String>) {
        // A document is its text, which compares as JSON's does.
        let collation = match value {
            Value::Text(_) => collation,
            Value::Json(_) => Some("utf8mb4_bin".into()),
            _ => None,
        };
        self.vars
            .insert(name.to_ascii_lowercase(), (value, collation));
    }

    pub(crate) fn remove(&mut self, name: &str) {
        self.vars.remove(&name.to_ascii_lowercase());
    }

    /// The value of `name`, NULL when it has none.
    pub(crate) fn value(&self, name: &str) -> Value {
        self.vars
            .get(&name.to_ascii_lowercase())
            .map_or(Value::Null, |(value, _)| value.clone())
    }

    /// `name` as a literal for a statement's text: `quoted` writes the value,
    /// and one whose collation is not a literal's is marked with it. `asked`
    /// is where the collation or coercibility itself is read.
    pub(crate) fn literal(
        &self,
        name: &str,
        quoted: impl Fn(&Value) -> String,
        asked: Asked,
    ) -> String {
        let (value, collation) = match self.vars.get(&name.to_ascii_lowercase()) {
            Some((value, collation)) => (value, collation.as_deref()),
            None => (&Value::Null, None),
        };
        let collation = match (value, collation) {
            (_, _) if asked == Asked::Plain => None,
            (Value::Bytes(_), _) => Some("binary"),
            (_, Some(collation)) => Some(collation),
            (Value::Text(_), None) if asked != Asked::No => Some("utf8mb4_0900_ai_ci"),
            _ if asked == Asked::Directly => Some("binary"),
            _ => None,
        };
        let literal = quoted(value);
        match collation {
            Some(collation) => crate::predicate::read_as(&literal, collation),
            None => literal,
        }
    }

    /// What `sql`, whose text before a variable is `before`, needs of it.
    pub(crate) fn asked(before: &str, names_collations: bool) -> Asked {
        let before = before.trim_end();
        let ends = |word: &str| {
            before
                .len()
                .checked_sub(word.len())
                .and_then(|at| before.get(at..))
                .is_some_and(|end| end.eq_ignore_ascii_case(word))
        };
        // The grammar has a literal there.
        if ends("escape") {
            return Asked::Plain;
        }
        if let Some(outside) = before.strip_suffix('(') {
            let outside = outside.trim_end();
            let called = outside
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap_or_default();
            if called.eq_ignore_ascii_case("against") {
                return Asked::Plain;
            }
            if names_collations && crate::collationfn::is_name(called) {
                return Asked::Directly;
            }
        }
        match names_collations {
            true => Asked::Within,
            false => Asked::No,
        }
    }
}

/// Whether a statement reads the collation of a variable it has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Asked {
    /// Only a literal can stand there.
    Plain,
    No,
    /// `COLLATION(CONCAT(@v, 'x'))`: some expression with it.
    Within,
    /// `COLLATION(@v)`: `binary` for a number.
    Directly,
}

impl From<HashMap<String, Value>> for UserVars {
    fn from(values: HashMap<String, Value>) -> Self {
        let mut vars = Self::default();
        for (name, value) in values {
            vars.set(&name, value, None);
        }
        vars
    }
}
