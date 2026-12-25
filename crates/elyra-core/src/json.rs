//! Minimal JSON model with path extraction, for the `JSON` type's `->`,
//! `->>`, and `JSON_EXTRACT` operators. Dependency-free.

/// A parsed JSON value. Numbers keep their original text to avoid precision
/// loss on round-trip.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

/// Maximum JSON nesting depth accepted by the parser. Bounds recursion (and the
/// resulting value's recursive `Drop`/serialisation) so a deeply-nested document
/// like `[[[[...]]]]` can't overflow the thread stack and abort the process.
/// Comfortably above MySQL's documented ~100-level limit; matches the on-write
/// validator in `value.rs`.
const MAX_JSON_DEPTH: usize = 200;

/// Parse a JSON document, its numbers kept as written. Returns `None` if it is
/// not valid JSON (including when it nests deeper than [`MAX_JSON_DEPTH`]).
///
/// For a JSON value: a JSON column's text or a JSON function's result, already
/// in MySQL's form, whose numbers may carry a DECIMAL's scale (`[1.50]` from
/// `JSON_ARRAY(1.50)`). JSON *text* -- a string literal, a parameter -- is read
/// with [`parse_text`].
pub fn parse(s: &str) -> Option<Json> {
    let b = s.as_bytes();
    let mut p = 0;
    skip_ws(b, &mut p);
    let v = parse_value(b, &mut p, 0)?;
    skip_ws(b, &mut p);
    if p == b.len() {
        Some(v)
    } else {
        None
    }
}

/// Parse JSON text as MySQL reads it: as [`parse`], a number then read as an
/// integer or a double and written the one way MySQL writes that (see
/// [`canonical_number`]), so `'[1.50, 1e2]'` is `[1.5, 100.0]`.
pub fn parse_text(s: &str) -> Option<Json> {
    let mut json = parse(s)?;
    json.canonicalize_numbers();
    Some(json)
}

/// `text` as MySQL stores and prints a JSON document, or `None` if it is not
/// valid JSON: no whitespace but `", "` and `": "`, an object's keys in MySQL's
/// order (shorter first, then by bytes) with the last of a duplicated key
/// kept, numbers and strings written the one way MySQL writes them (see
/// [`canonical_number`], `write_quoted`).
pub fn canonical(text: &str) -> Option<String> {
    parse_text(text).map(|json| json.to_json_string())
}

/// The type of a VARBINARY, and of a binary string that is no column's.
pub const VARCHAR: u8 = 15;
/// The type of a BIT.
pub const BIT: u8 = 16;
/// The type of a BLOB.
pub const BLOB: u8 = 252;
/// A MEDIUMBLOB.
pub const MEDIUM_BLOB: u8 = 250;
/// A LONGBLOB.
pub const LONG_BLOB: u8 = 251;

pub const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 in lines of 76 characters, as MySQL breaks them.
pub fn to_base64(bytes: &[u8]) -> String {
    const LINE: usize = 76;
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4 + bytes.len() / 57);
    for (i, part) in bytes.chunks(3).enumerate() {
        if i > 0 && i * 4 % LINE == 0 {
            out.push('\n');
        }
        let n = part
            .iter()
            .chain([0, 0].iter())
            .take(3)
            .fold(0u32, |n, b| n << 8 | u32::from(*b));
        for digit in 0..4 {
            match digit <= part.len() {
                true => out.push(BASE64[(n >> (18 - 6 * digit) & 63) as usize] as char),
                false => out.push('='),
            }
        }
    }
    out
}

impl Json {
    fn canonicalize_numbers(&mut self) {
        match self {
            Json::Num(n) => *n = canonical_number(n),
            Json::Arr(items) => items.iter_mut().for_each(Json::canonicalize_numbers),
            Json::Obj(pairs) => pairs.iter_mut().for_each(|(_, v)| v.canonicalize_numbers()),
            _ => {}
        }
    }

    /// The document as MySQL writes it (see [`canonical`]).
    pub fn to_json_string(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    /// Unquoted form: a scalar string is returned raw; composites are JSON.
    pub fn to_unquoted(&self) -> String {
        match self {
            Json::Str(s) => s.clone(),
            Json::Null => "null".into(),
            Json::Bool(b) => b.to_string(),
            Json::Num(n) => n.clone(),
            _ => self.to_json_string(),
        }
    }

    fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Num(n) => out.push_str(n),
            Json::Str(s) => write_quoted(s, out),
            Json::Arr(items) => {
                out.push('[');
                for (i, it) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    it.write(out);
                }
                out.push(']');
            }
            Json::Obj(pairs) => {
                out.push('{');
                for (i, (k, v)) in mysql_key_order(pairs).into_iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    write_quoted(k, out);
                    out.push_str(": ");
                    v.write(out);
                }
                out.push('}');
            }
        }
    }

    /// Navigate a MySQL-style path (`$`, `$.key`, `$[0]`, chained).
    pub fn extract(&self, path: &str) -> Option<Json> {
        let steps = parse_path(path)?;
        let mut cur = self;
        for step in steps {
            cur = match (cur, step) {
                (Json::Obj(pairs), Step::Key(k)) => &pairs.iter().find(|(kk, _)| *kk == k)?.1,
                (Json::Arr(items), Step::Index(i)) => items.get(i)?,
                // MySQL reads any other value as an array of itself:
                // `'{"a":1}'` at `$[0]` is the object.
                (other, Step::Index(0)) => other,
                _ => return None,
            };
        }
        Some(cur.clone())
    }

    /// MySQL `JSON_TYPE` name.
    pub fn type_name(&self) -> &'static str {
        match self {
            Json::Null => "NULL",
            Json::Bool(_) => "BOOLEAN",
            Json::Num(n) => {
                if n.contains('.') || n.contains('e') || n.contains('E') {
                    "DOUBLE"
                } else {
                    "INTEGER"
                }
            }
            Json::Str(_) => "STRING",
            Json::Arr(_) => "ARRAY",
            Json::Obj(_) => "OBJECT",
        }
    }

    /// `JSON_LENGTH`: element count for arrays/objects, else 1.
    pub fn length(&self) -> usize {
        match self {
            Json::Arr(a) => a.len(),
            Json::Obj(o) => o.len(),
            _ => 1,
        }
    }

    /// `JSON_KEYS`: object keys, or `None` for non-objects.
    pub fn keys(&self) -> Option<Vec<String>> {
        match self {
            Json::Obj(o) => Some(
                mysql_key_order(o)
                    .into_iter()
                    .map(|(k, _)| k.clone())
                    .collect(),
            ),
            _ => None,
        }
    }

    /// `JSON_CONTAINS`: does `self` contain `candidate` (MySQL semantics)?
    pub fn contains(&self, candidate: &Json) -> bool {
        match (self, candidate) {
            (Json::Obj(t), Json::Obj(c)) => c.iter().all(|(ck, cv)| {
                t.iter()
                    .find(|(tk, _)| tk == ck)
                    .is_some_and(|(_, tv)| tv.contains(cv))
            }),
            (Json::Arr(t), Json::Arr(c)) => c.iter().all(|ce| t.iter().any(|te| te.contains(ce))),
            (Json::Arr(t), c) => t.iter().any(|te| te.contains(c)),
            (t, c) => t.same_scalar(c),
        }
    }

    /// Equal as MySQL compares two JSON scalars: numbers by value, so `1.0`
    /// is `1` and `1.50` is `1.5`.
    fn same_scalar(&self, other: &Json) -> bool {
        match (self, other) {
            (Json::Num(a), Json::Num(b)) => same_number(a, b),
            _ => self == other,
        }
    }

    /// Build a JSON value from a SQL value (for `JSON_ARRAY`/`JSON_OBJECT`/...).
    pub fn from_value(v: &crate::value::Value) -> Json {
        use crate::value::Value;
        match v {
            Value::Null => Json::Null,
            Value::Bool(b) => Json::Bool(*b),
            Value::Int(i) => Json::Num(i.to_string()),
            Value::UInt(u) => Json::Num(u.to_string()),
            Value::Float(f) if f.is_finite() => Json::Num(format_double(*f)),
            // A DECIMAL is a number in JSON, with its scale, as in MySQL
            // (`JSON_ARRAY(1.50)` is `[1.50]`); it became the string "1.50".
            Value::Decimal(..) => match v.to_wire_string() {
                Some(text) => Json::Num(text),
                None => Json::Null,
            },
            Value::Text(s) => Json::Str(s.clone()),
            Value::Json(s) => parse(s).unwrap_or_else(|| Json::Str(s.clone())),
            // A DATETIME or TIME always with its six fractional digits, as in
            // MySQL: `JSON_ARRAY(NOW())` is `["2024-01-02 03:04:05.000000"]`.
            Value::DateTime(t) => Json::Str(with_micros(crate::datetime::format_datetime(*t))),
            Value::Time(t) => Json::Str(with_micros(crate::datetime::format_time(*t))),
            Value::Bytes(b) => Json::opaque(b, VARCHAR),
            other => Json::Str(other.to_wire_string().unwrap_or_default()),
        }
    }

    /// A binary string in a document, as MySQL shows it: its base64 after the
    /// type it is of ([`VARCHAR`], [`BIT`] or [`BLOB`]).
    pub fn opaque(bytes: &[u8], field_type: u8) -> Json {
        Json::Str(format!("base64:type{field_type}:{}", to_base64(bytes)))
    }

    /// `JSON_SET`/`JSON_INSERT`/`JSON_REPLACE` at `path`. Returns whether the
    /// document changed.
    pub fn set_path(&mut self, path: &str, val: Json, mode: SetMode) -> bool {
        let Some(steps) = parse_path(path) else {
            return false;
        };
        if steps.is_empty() {
            if mode != SetMode::Insert {
                *self = val;
                return true;
            }
            return false;
        }
        set_recurse(self, &steps, val, mode)
    }

    /// `JSON_REMOVE` at `path`. Returns whether the document changed.
    pub fn remove_path(&mut self, path: &str) -> bool {
        let Some(steps) = parse_path(path) else {
            return false;
        };
        if steps.is_empty() {
            return false;
        }
        remove_recurse(self, &steps)
    }

    /// `JSON_DEPTH`: 1 for a scalar or an empty array or object, else one more
    /// than its deepest member.
    pub fn depth(&self) -> usize {
        let members: Box<dyn Iterator<Item = &Json>> = match self {
            Json::Arr(items) => Box::new(items.iter()),
            Json::Obj(pairs) => Box::new(pairs.iter().map(|(_, v)| v)),
            _ => return 1,
        };
        1 + members.map(Json::depth).max().unwrap_or(0)
    }

    /// `JSON_PRETTY`: each member on its own line, indented two spaces a
    /// level; an empty array or object stays `[]` or `{}`.
    pub fn to_pretty_string(&self) -> String {
        let mut out = String::new();
        self.write_pretty(&mut out, 0);
        out
    }

    fn write_pretty(&self, out: &mut String, level: usize) {
        let indent = |out: &mut String, level: usize| {
            out.push('\n');
            out.extend(std::iter::repeat_n("  ", level));
        };
        match self {
            Json::Arr(items) if !items.is_empty() => {
                out.push('[');
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    indent(out, level + 1);
                    v.write_pretty(out, level + 1);
                }
                indent(out, level);
                out.push(']');
            }
            Json::Obj(pairs) if !pairs.is_empty() => {
                out.push('{');
                for (i, (k, v)) in mysql_key_order(pairs).into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    indent(out, level + 1);
                    write_quoted(k, out);
                    out.push_str(": ");
                    v.write_pretty(out, level + 1);
                }
                indent(out, level);
                out.push('}');
            }
            other => other.write(out),
        }
    }

    /// `JSON_MERGE_PATCH` of two documents (RFC 7396): an object patch merges
    /// into an object, member by member, a `null` member removing the key;
    /// any other patch replaces the document.
    pub fn merge_patch(self, patch: Json) -> Json {
        let Json::Obj(patch) = patch else {
            return patch;
        };
        let mut target = match self {
            Json::Obj(pairs) => into_member_map(pairs),
            _ => std::collections::BTreeMap::new(),
        };
        for (k, v) in into_member_map(patch) {
            if v == Json::Null {
                target.remove(&k);
            } else {
                let merged = target.remove(&k).unwrap_or(Json::Null).merge_patch(v);
                target.insert(k, merged);
            }
        }
        Json::Obj(target.into_iter().collect())
    }

    /// `JSON_MERGE_PRESERVE` of two documents: two objects merge, a key in
    /// both merging its two values; anything else becomes one array of both,
    /// a value that is not an array taken as an array of itself.
    pub fn merge_preserve(self, other: Json) -> Json {
        match (self, other) {
            (Json::Obj(a), Json::Obj(b)) => {
                let mut merged = into_member_map(a);
                for (k, v) in into_member_map(b) {
                    let value = match merged.remove(&k) {
                        Some(existing) => existing.merge_preserve(v),
                        None => v,
                    };
                    merged.insert(k, value);
                }
                Json::Obj(merged.into_iter().collect())
            }
            (a, b) => {
                let mut items = match a {
                    Json::Arr(items) => items,
                    other => vec![other],
                };
                match b {
                    Json::Arr(more) => items.extend(more),
                    other => items.push(other),
                }
                Json::Arr(items)
            }
        }
    }

    /// `JSON_ARRAY_APPEND` at `path`: append `val` to the array there, or make
    /// the value there an array of itself and `val`. A path to nothing changes
    /// nothing. `Err` if `path` is not a JSON path.
    pub fn array_append(&mut self, path: &str, val: Json) -> Result<(), PathError> {
        let steps = parse_path(path).ok_or(PathError::Invalid)?;
        if let Some(target) = at_path_mut(self, &steps) {
            match target {
                Json::Arr(items) => items.push(val),
                other => {
                    let old = std::mem::replace(other, Json::Null);
                    *other = Json::Arr(vec![old, val]);
                }
            }
        }
        Ok(())
    }

    /// `JSON_ARRAY_INSERT` at `path`, which must end in an array index:
    /// insert `val` there, or at the end when the index is past it. A path
    /// whose parent is not an array changes nothing.
    pub fn array_insert(&mut self, path: &str, val: Json) -> Result<(), PathError> {
        let mut steps = parse_path(path).ok_or(PathError::Invalid)?;
        let Some(Step::Index(at)) = steps.pop() else {
            return Err(PathError::NotArrayCell);
        };
        if let Some(Json::Arr(items)) = at_path_mut(self, &steps) {
            items.insert(at.min(items.len()), val);
        }
        Ok(())
    }

    /// `JSON_OVERLAPS`: two arrays share an element, two objects share a
    /// key with the same value, or two scalars are equal; a value that is not
    /// an array, beside an array, is taken as an array of itself.
    pub fn overlaps(&self, other: &Json) -> bool {
        match (self, other) {
            (Json::Arr(a), Json::Arr(b)) => a.iter().any(|x| b.iter().any(|y| x.same_value(y))),
            (Json::Arr(a), b) | (b, Json::Arr(a)) => a.iter().any(|x| x.same_value(b)),
            (Json::Obj(a), Json::Obj(b)) => {
                let b = mysql_key_order(b);
                mysql_key_order(a).into_iter().any(|(k, v)| {
                    b.binary_search_by(|(bk, _)| mysql_key_cmp(bk, k))
                        .is_ok_and(|i| b[i].1.same_value(v))
                })
            }
            (a, b) => a.same_value(b),
        }
    }

    /// Order two JSON values as MySQL compares them (`=`, `<`, `ORDER BY`,
    /// `MIN`/`MAX`). Values of different types order by type: null, number,
    /// string, object, array, boolean. Numbers compare by value, integers
    /// exactly; strings by their bytes (no collation: `"B"` < `"a"`); arrays
    /// element by element, a shorter prefix first; objects with fewer members
    /// first, then member by member in key order, key before value.
    pub fn compare(&self, other: &Json) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (Json::Null, Json::Null) => Ordering::Equal,
            (Json::Num(a), Json::Num(b)) => compare_numbers(a, b),
            (Json::Str(a), Json::Str(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Json::Bool(a), Json::Bool(b)) => a.cmp(b),
            (Json::Arr(a), Json::Arr(b)) => a
                .iter()
                .zip(b)
                .map(|(x, y)| x.compare(y))
                .find(|o| o.is_ne())
                .unwrap_or_else(|| a.len().cmp(&b.len())),
            (Json::Obj(a), Json::Obj(b)) => a.len().cmp(&b.len()).then_with(|| {
                mysql_key_order(a)
                    .iter()
                    .zip(mysql_key_order(b))
                    .map(|(x, y)| {
                        x.0.as_bytes()
                            .cmp(y.0.as_bytes())
                            .then_with(|| x.1.compare(&y.1))
                    })
                    .find(|o| o.is_ne())
                    .unwrap_or(Ordering::Equal)
            }),
            _ => self.type_rank().cmp(&other.type_rank()),
        }
    }

    /// Where a JSON type sorts among the others in [`Json::compare`].
    fn type_rank(&self) -> u8 {
        match self {
            Json::Null => 0,
            Json::Num(_) => 1,
            Json::Str(_) => 2,
            Json::Obj(_) => 3,
            Json::Arr(_) => 4,
            Json::Bool(_) => 5,
        }
    }

    /// Append a key that is the same for two values exactly when
    /// [`Json::compare`] finds them equal (`1`, `1.0` and `1e0` share one), for
    /// `GROUP BY`, `DISTINCT` and hash joins. Self-delimiting.
    pub fn push_key(&self, out: &mut Vec<u8>) {
        match self {
            Json::Null => out.push(0),
            Json::Num(n) => {
                out.push(1);
                match number_value(n) {
                    Number::Int(i) => {
                        out.push(0);
                        out.extend_from_slice(&i.to_le_bytes());
                    }
                    Number::Double(d) if d.fract() == 0.0 && d.abs() < 1.0e38 => {
                        out.push(0);
                        out.extend_from_slice(&(d as i128).to_le_bytes());
                    }
                    Number::Double(d) => {
                        out.push(1);
                        out.extend_from_slice(&crate::value::canonical_f64_bits(d).to_le_bytes());
                    }
                }
            }
            Json::Str(s) => {
                out.push(2);
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            Json::Obj(members) => {
                out.push(3);
                out.extend_from_slice(&(members.len() as u32).to_le_bytes());
                for (key, value) in mysql_key_order(members) {
                    out.extend_from_slice(&(key.len() as u32).to_le_bytes());
                    out.extend_from_slice(key.as_bytes());
                    value.push_key(out);
                }
            }
            Json::Arr(items) => {
                out.push(4);
                out.extend_from_slice(&(items.len() as u32).to_le_bytes());
                for item in items {
                    item.push_key(out);
                }
            }
            Json::Bool(b) => {
                out.push(5);
                out.push(u8::from(*b));
            }
        }
    }

    /// The value in a numeric context (`+ 0`, `IF`, `SUM`), as MySQL converts
    /// it: a number as itself, `true` as 1 and `false` as 0, a string by its
    /// leading number (`"12"` is 12); null, arrays and objects are 0.
    pub fn as_f64(&self) -> f64 {
        match self {
            Json::Num(n) => match number_value(n) {
                Number::Int(i) => i as f64,
                Number::Double(d) => d,
            },
            Json::Bool(b) => f64::from(u8::from(*b)),
            Json::Str(s) => crate::value::mysql_numeric_prefix(s),
            Json::Null | Json::Arr(_) | Json::Obj(_) => 0.0,
        }
    }

    /// Equal as MySQL compares two JSON values: numbers by value, arrays
    /// element by element, objects key by key.
    pub fn same_value(&self, other: &Json) -> bool {
        match (self, other) {
            (Json::Arr(a), Json::Arr(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.same_value(y))
            }
            (Json::Obj(a), Json::Obj(b)) => {
                let (a, b) = (mysql_key_order(a), mysql_key_order(b));
                a.len() == b.len()
                    && a.iter()
                        .zip(&b)
                        .all(|(x, y)| x.0 == y.0 && x.1.same_value(&y.1))
            }
            (a, b) => a.same_scalar(b),
        }
    }

    /// `JSON_SEARCH`: the paths to the strings in the document that match the
    /// `LIKE` pattern `pattern` (case-sensitive, `escape` its escape
    /// character), in document order; only the first with `all` false. With
    /// `within`, only below those paths. `Err` if one is not a JSON path.
    pub fn search(
        &self,
        all: bool,
        pattern: &str,
        escape: char,
        within: &[String],
    ) -> Result<Vec<String>, PathError> {
        let pattern: Vec<char> = pattern.chars().collect();
        let mut found = Vec::new();
        let roots: Vec<(String, &Json)> = if within.is_empty() {
            vec![("$".to_string(), self)]
        } else {
            let mut roots = Vec::new();
            for path in within {
                let steps = parse_path(path).ok_or(PathError::Invalid)?;
                if let Some(at) = at_path(self, &steps) {
                    roots.push((render_path(&steps), at));
                }
            }
            roots
        };
        for (path, at) in roots {
            search_into(at, &mut path.clone(), &pattern, escape, all, &mut found);
            if !all && !found.is_empty() {
                break;
            }
        }
        // Two overlapping `within` paths find a string once.
        let mut seen = std::collections::HashSet::new();
        found.retain(|p| seen.insert(p.clone()));
        Ok(found)
    }
}

/// Why a JSON path argument was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathError {
    /// Not a JSON path at all (MySQL's 3143).
    Invalid,
    /// `JSON_ARRAY_INSERT` needs a path ending in an array index (MySQL's 3165).
    NotArrayCell,
}

/// Whether `path` is a JSON path this module navigates (`$`, `.key`,
/// `."key"`, `[n]`).
pub fn is_path(path: &str) -> bool {
    parse_path(path).is_some()
}

/// An object's members by key, a duplicated key keeping its last value.
fn into_member_map(pairs: Vec<(String, Json)>) -> std::collections::BTreeMap<String, Json> {
    pairs.into_iter().collect()
}

fn at_path<'a>(mut cur: &'a Json, steps: &[Step]) -> Option<&'a Json> {
    for step in steps {
        cur = match (cur, step) {
            (Json::Obj(pairs), Step::Key(k)) => &pairs.iter().rev().find(|(kk, _)| kk == k)?.1,
            (Json::Arr(items), Step::Index(i)) => items.get(*i)?,
            (other, Step::Index(0)) => other,
            _ => return None,
        };
    }
    Some(cur)
}

fn at_path_mut<'a>(mut cur: &'a mut Json, steps: &[Step]) -> Option<&'a mut Json> {
    for step in steps {
        cur = match (cur, step) {
            (Json::Obj(pairs), Step::Key(k)) => {
                &mut pairs.iter_mut().rev().find(|(kk, _)| kk == k)?.1
            }
            (Json::Arr(items), Step::Index(i)) => items.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// A path as MySQL writes one: `$`, then `.key` (`."key"` when the key is
/// not an identifier) and `[n]`.
fn render_path(steps: &[Step]) -> String {
    let mut out = String::from("$");
    for step in steps {
        match step {
            Step::Key(k) => push_key_step(&mut out, k),
            Step::Index(i) => out.push_str(&format!("[{i}]")),
        }
    }
    out
}

fn push_key_step(out: &mut String, key: &str) {
    out.push('.');
    let mut chars = key.chars();
    let identifier = chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$');
    if identifier {
        out.push_str(key);
    } else {
        write_quoted(key, out);
    }
}

fn search_into(
    at: &Json,
    path: &mut String,
    pattern: &[char],
    escape: char,
    all: bool,
    found: &mut Vec<String>,
) {
    if !all && !found.is_empty() {
        return;
    }
    match at {
        Json::Str(s) => {
            if like(&s.chars().collect::<Vec<_>>(), pattern, escape) {
                found.push(path.clone());
            }
        }
        Json::Arr(items) => {
            for (i, v) in items.iter().enumerate() {
                let len = path.len();
                path.push_str(&format!("[{i}]"));
                search_into(v, path, pattern, escape, all, found);
                path.truncate(len);
            }
        }
        Json::Obj(pairs) => {
            for (k, v) in mysql_key_order(pairs) {
                let len = path.len();
                push_key_step(path, k);
                search_into(v, path, pattern, escape, all, found);
                path.truncate(len);
            }
        }
        _ => {}
    }
}

/// SQL `LIKE`, case-sensitive: `%` any run of characters, `_` one, `escape`
/// making the next character literal.
fn like(text: &[char], pattern: &[char], escape: char) -> bool {
    // Iterative, with one backtrack point for the last `%`: linear in the
    // common case, never exponential.
    let (mut t, mut p) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() {
            match pattern[p] {
                '%' => {
                    p += 1;
                    star = Some((p, t));
                    continue;
                }
                '_' => {
                    p += 1;
                    t += 1;
                    continue;
                }
                c => {
                    let (lit, width) = if c == escape && p + 1 < pattern.len() {
                        (pattern[p + 1], 2)
                    } else {
                        (c, 1)
                    };
                    if lit == text[t] {
                        p += width;
                        t += 1;
                        continue;
                    }
                }
            }
        }
        match star {
            Some((sp, st)) => {
                p = sp;
                t = st + 1;
                star = Some((sp, st + 1));
            }
            None => return false,
        }
    }
    pattern[p..].iter().all(|c| *c == '%')
}

/// Write `pairs` as a JSON object in the order given, not MySQL's key order
/// -- for a result whose order means something, as `FACET`'s counts.
pub fn object_in_order(pairs: &[(String, Json)]) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        write_quoted(k, &mut out);
        out.push_str(": ");
        v.write(&mut out);
    }
    out.push('}');
    out
}

fn with_micros(mut text: String) -> String {
    if !text.contains('.') {
        text.push_str(".000000");
    }
    text
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetMode {
    Set,
    Insert,
    Replace,
}

fn set_recurse(cur: &mut Json, steps: &[Step], val: Json, mode: SetMode) -> bool {
    if steps.len() == 1 {
        return match (cur, &steps[0]) {
            (Json::Obj(pairs), Step::Key(k)) => {
                if let Some(slot) = pairs.iter_mut().find(|p| &p.0 == k) {
                    if mode != SetMode::Insert {
                        slot.1 = val;
                        return true;
                    }
                    false
                } else if mode != SetMode::Replace {
                    pairs.push((k.clone(), val));
                    true
                } else {
                    false
                }
            }
            (Json::Arr(items), Step::Index(i)) => {
                if *i < items.len() {
                    if mode != SetMode::Insert {
                        items[*i] = val;
                        return true;
                    }
                    false
                } else if mode != SetMode::Replace {
                    items.push(val);
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
    }
    let next = match (cur, &steps[0]) {
        (Json::Obj(pairs), Step::Key(k)) => pairs.iter_mut().find(|p| &p.0 == k).map(|p| &mut p.1),
        (Json::Arr(items), Step::Index(i)) => items.get_mut(*i),
        _ => None,
    };
    match next {
        Some(n) => set_recurse(n, &steps[1..], val, mode),
        None => false,
    }
}

fn remove_recurse(cur: &mut Json, steps: &[Step]) -> bool {
    if steps.len() == 1 {
        return match (cur, &steps[0]) {
            (Json::Obj(pairs), Step::Key(k)) => {
                if let Some(pos) = pairs.iter().position(|p| &p.0 == k) {
                    pairs.remove(pos);
                    true
                } else {
                    false
                }
            }
            (Json::Arr(items), Step::Index(i)) if *i < items.len() => {
                items.remove(*i);
                true
            }
            _ => false,
        };
    }
    let next = match (cur, &steps[0]) {
        (Json::Obj(pairs), Step::Key(k)) => pairs.iter_mut().find(|p| &p.0 == k).map(|p| &mut p.1),
        (Json::Arr(items), Step::Index(i)) => items.get_mut(*i),
        _ => None,
    };
    match next {
        Some(n) => remove_recurse(n, &steps[1..]),
        None => false,
    }
}

enum Step {
    Key(String),
    Index(usize),
}

/// Parse `$`, `$.a`, `$."a b"`, `$[0]`, `$.a[1].b` into navigation steps.
fn parse_path(path: &str) -> Option<Vec<Step>> {
    let b = path.as_bytes();
    if b.first() != Some(&b'$') {
        return None;
    }
    let mut p = 1;
    let mut steps = Vec::new();
    while p < b.len() {
        match b[p] {
            b'.' => {
                p += 1;
                if p < b.len() && b[p] == b'"' {
                    p += 1;
                    let start = p;
                    while p < b.len() && b[p] != b'"' {
                        p += 1;
                    }
                    // An unclosed `$."abc` is no path (3143), as in MySQL.
                    if p == b.len() {
                        return None;
                    }
                    steps.push(Step::Key(
                        String::from_utf8_lossy(&b[start..p]).into_owned(),
                    ));
                    p += 1; // closing quote
                } else {
                    let start = p;
                    while p < b.len() && b[p] != b'.' && b[p] != b'[' {
                        p += 1;
                    }
                    let key = &b[start..p];
                    // `$.` names nothing, and `$.*` / `$**` are wildcards
                    // this module does not navigate: refused (3143) rather
                    // than read as a member named `*`.
                    if key.is_empty() || key.contains(&b'*') {
                        return None;
                    }
                    steps.push(Step::Key(String::from_utf8_lossy(key).into_owned()));
                }
            }
            b'[' => {
                p += 1;
                let start = p;
                while p < b.len() && b[p] != b']' {
                    p += 1;
                }
                // Nor is an unclosed `$[0`.
                if p == b.len() {
                    return None;
                }
                let idx: usize = String::from_utf8_lossy(&b[start..p]).trim().parse().ok()?;
                steps.push(Step::Index(idx));
                p += 1; // closing bracket
            }
            _ => return None,
        }
    }
    Some(steps)
}

fn skip_ws(b: &[u8], p: &mut usize) {
    while *p < b.len() && matches!(b[*p], b' ' | b'\t' | b'\n' | b'\r') {
        *p += 1;
    }
}

fn parse_value(b: &[u8], p: &mut usize, depth: usize) -> Option<Json> {
    skip_ws(b, p);
    match *b.get(*p)? {
        b'{' => parse_object(b, p, depth),
        b'[' => parse_array(b, p, depth),
        b'"' => Some(Json::Str(parse_string(b, p)?)),
        b't' => lit(b, p, "true", Json::Bool(true)),
        b'f' => lit(b, p, "false", Json::Bool(false)),
        b'n' => lit(b, p, "null", Json::Null),
        _ => parse_number(b, p),
    }
}

fn lit(b: &[u8], p: &mut usize, s: &str, v: Json) -> Option<Json> {
    if b[*p..].starts_with(s.as_bytes()) {
        *p += s.len();
        Some(v)
    } else {
        None
    }
}

fn parse_string(b: &[u8], p: &mut usize) -> Option<String> {
    if b.get(*p) != Some(&b'"') {
        return None;
    }
    *p += 1;
    let mut out = String::new();
    while *p < b.len() {
        match b[*p] {
            b'"' => {
                *p += 1;
                return Some(out);
            }
            b'\\' => {
                *p += 1;
                match *b.get(*p)? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'u' => {
                        let unit = hex4(b, *p + 1)?;
                        *p += 4;
                        let cp = match unit {
                            // A UTF-16 surrogate pair: `\ud83d\ude00` is one
                            // character, and was refused as two halves.
                            0xD800..=0xDBFF => {
                                if b.get(*p + 1..*p + 3) != Some(b"\\u".as_slice()) {
                                    return None;
                                }
                                let low = hex4(b, *p + 3)?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return None;
                                }
                                *p += 6;
                                0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00)
                            }
                            other => other,
                        };
                        out.push(char::from_u32(cp)?);
                    }
                    _ => return None,
                }
                *p += 1;
            }
            _ => {
                // Up to the next quote or backslash, as text. The bytes are a
                // `&str`'s, and those two are ASCII, so the run is whole UTF-8.
                // Copied one byte at a time, each byte of a character that is
                // not ASCII failed to decode on its own and was dropped:
                // "Blåbær" came out "Blbr", from JSON_EXTRACT and JSON_SET.
                let start = *p;
                while *p < b.len() && b[*p] != b'"' && b[*p] != b'\\' {
                    *p += 1;
                }
                out.push_str(std::str::from_utf8(&b[start..*p]).ok()?);
            }
        }
    }
    None
}

/// The four hex digits at `at` as a UTF-16 code unit.
fn hex4(b: &[u8], at: usize) -> Option<u32> {
    let hex = std::str::from_utf8(b.get(at..at + 4)?).ok()?;
    u32::from_str_radix(hex, 16).ok()
}

fn parse_number(b: &[u8], p: &mut usize) -> Option<Json> {
    let start = *p;
    *p = number_end(b, start)?;
    let s = std::str::from_utf8(&b[start..*p]).ok()?;
    Some(Json::Num(s.to_string()))
}

/// Where the JSON number starting at `start` ends, or `None` if none does.
///
/// JSON's grammar, as MySQL reads it: `-? (0 | [1-9][0-9]*) (.[0-9]+)?
/// ([eE][+-]?[0-9]+)?`, and the value must fit a double. Rust's `f64` parse
/// took `+1`, `.5`, `1.` and `1e500` (as infinity), and a run of digits took
/// `01`; MySQL refuses all of them (3141, or 0 from JSON_VALID). After a
/// leading zero the number ends, so `01` is a document with text after it.
pub(crate) fn number_end(b: &[u8], start: usize) -> Option<usize> {
    let digits = |p: usize| {
        let mut end = p;
        while b.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        (end > p).then_some(end)
    };
    let mut p = start;
    if b.get(p) == Some(&b'-') {
        p += 1;
    }
    p = match b.get(p)? {
        b'0' => p + 1,
        b'1'..=b'9' => digits(p)?,
        _ => return None,
    };
    if b.get(p) == Some(&b'.') {
        p = digits(p + 1)?;
    }
    if matches!(b.get(p), Some(b'e' | b'E')) {
        p += 1;
        if matches!(b.get(p), Some(b'+' | b'-')) {
            p += 1;
        }
        p = digits(p)?;
    }
    // ASCII by construction; only its magnitude is left to check.
    let text = std::str::from_utf8(&b[start..p]).ok()?;
    text.parse::<f64>().ok()?.is_finite().then_some(p)
}

fn parse_array(b: &[u8], p: &mut usize, depth: usize) -> Option<Json> {
    if depth >= MAX_JSON_DEPTH {
        return None;
    }
    *p += 1;
    let mut items = Vec::new();
    skip_ws(b, p);
    if b.get(*p) == Some(&b']') {
        *p += 1;
        return Some(Json::Arr(items));
    }
    loop {
        items.push(parse_value(b, p, depth + 1)?);
        skip_ws(b, p);
        match b.get(*p)? {
            b',' => {
                *p += 1;
            }
            b']' => {
                *p += 1;
                return Some(Json::Arr(items));
            }
            _ => return None,
        }
    }
}

fn parse_object(b: &[u8], p: &mut usize, depth: usize) -> Option<Json> {
    if depth >= MAX_JSON_DEPTH {
        return None;
    }
    *p += 1;
    let mut pairs = Vec::new();
    skip_ws(b, p);
    if b.get(*p) == Some(&b'}') {
        *p += 1;
        return Some(Json::Obj(pairs));
    }
    loop {
        skip_ws(b, p);
        let key = parse_string(b, p)?;
        skip_ws(b, p);
        if b.get(*p) != Some(&b':') {
            return None;
        }
        *p += 1;
        let val = parse_value(b, p, depth + 1)?;
        pairs.push((key, val));
        skip_ws(b, p);
        match b.get(*p)? {
            b',' => {
                *p += 1;
            }
            b'}' => {
                *p += 1;
                return Some(Json::Obj(into_mysql_key_order(pairs)));
            }
            _ => return None,
        }
    }
}

/// A string as MySQL quotes it in JSON: `"` and `\\` escaped, the control
/// characters with a short escape as that (`\\b \\f \\n \\r \\t`), the rest
/// below U+0020 as `\\u00XX`, and everything else -- `/`, non-ASCII -- as is.
fn write_quoted(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            _ => out.push(c),
        }
    }
    out.push('"');
}

/// MySQL's order of an object's keys: shorter (in bytes) first, then by bytes.
fn mysql_key_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.len()
        .cmp(&b.len())
        .then_with(|| a.as_bytes().cmp(b.as_bytes()))
}

/// An object's members in the order MySQL stores and prints them (see
/// [`mysql_key_cmp`]); a duplicated key keeps its last value.
pub fn mysql_key_order(pairs: &[(String, Json)]) -> Vec<&(String, Json)> {
    let mut order: Vec<&(String, Json)> = pairs.iter().collect();
    // Stable, so of a duplicated key the last one written comes last.
    order.sort_by(|(a, _), (b, _)| mysql_key_cmp(a, b));
    let mut out: Vec<&(String, Json)> = Vec::with_capacity(order.len());
    for pair in order {
        match out.last_mut() {
            Some(last) if last.0 == pair.0 => *last = pair,
            _ => out.push(pair),
        }
    }
    out
}

/// [`mysql_key_order`] of a parsed object's own members.
fn into_mysql_key_order(mut pairs: Vec<(String, Json)>) -> Vec<(String, Json)> {
    pairs.sort_by(|(a, _), (b, _)| mysql_key_cmp(a, b));
    // `dedup_by` drops the later of two equal keys; give the kept one its value.
    pairs.dedup_by(|later, kept| {
        let same = later.0 == kept.0;
        if same {
            std::mem::swap(&mut later.1, &mut kept.1);
        }
        same
    });
    pairs
}

/// A JSON number's value: an integer while its text is one (and fits), else
/// a double, as MySQL reads it.
enum Number {
    Int(i128),
    Double(f64),
}

fn number_value(text: &str) -> Number {
    if !text.contains(['.', 'e', 'E']) {
        if let Ok(i) = text.parse::<i128>() {
            return Number::Int(i);
        }
    }
    Number::Double(text.parse::<f64>().unwrap_or(0.0))
}

/// Order two JSON numbers by value. Integers compare exactly, also against a
/// double (`9007199254740993 > 9007199254740992.0`); two doubles as doubles,
/// so a decimal with more digits than a double holds compares as MySQL's does.
fn compare_numbers(a: &str, b: &str) -> std::cmp::Ordering {
    match (number_value(a), number_value(b)) {
        (Number::Int(x), Number::Int(y)) => x.cmp(&y),
        (Number::Int(x), Number::Double(y)) => compare_int_double(x, y),
        (Number::Double(x), Number::Int(y)) => compare_int_double(y, x).reverse(),
        // `partial_cmp`, not `total_cmp`: -0.0 equals 0.0.
        (Number::Double(x), Number::Double(y)) => {
            x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
        }
    }
}

/// An integer against a double, exactly.
fn compare_int_double(i: i128, d: f64) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    if d.is_nan() {
        return Ordering::Equal;
    }
    if d >= 1.0e38 {
        return Ordering::Less;
    }
    if d <= -1.0e38 {
        return Ordering::Greater;
    }
    let whole = d.trunc();
    i.cmp(&(whole as i128)).then_with(|| {
        if d > whole {
            Ordering::Less
        } else if d < whole {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    })
}

/// Two JSON numbers equal by value: as integers while both are, else as
/// doubles.
fn same_number(a: &str, b: &str) -> bool {
    let int = |s: &str| -> Option<i128> {
        if s.contains(['.', 'e', 'E']) {
            None
        } else {
            s.parse().ok()
        }
    };
    match (int(a), int(b)) {
        (Some(x), Some(y)) => x == y,
        _ => match (a.parse::<f64>(), b.parse::<f64>()) {
            (Ok(x), Ok(y)) => x == y,
            _ => a == b,
        },
    }
}

/// A JSON number as MySQL writes it. An integer that fits a signed or an
/// unsigned 64-bit one stays an integer (`-0` is `0`); anything else is a
/// double, written in the fewest digits that read back as it -- in fixed
/// notation while its decimal exponent is from -15 to 14 (or the digits run
/// past the point), with `.0` when it is whole, else as `1.5e16`. MySQL's
/// parser can land one unit in the last place away from the nearest double
/// on 16- and 17-digit input; this one does not.
pub fn canonical_number(text: &str) -> String {
    let integer = !text.contains(['.', 'e', 'E']);
    if integer {
        if let Ok(i) = text.parse::<i64>() {
            return i.to_string();
        }
        if let Ok(u) = text.parse::<u64>() {
            return u.to_string();
        }
    }
    match text.parse::<f64>() {
        Ok(d) if d.is_finite() => format_double(d),
        _ => text.to_string(),
    }
}

fn format_double(d: f64) -> String {
    // `{:e}` gives the shortest digits that round-trip: "1.25e-15", "-0e0".
    let sci = format!("{d:e}");
    let (mantissa, exp) = sci.split_once('e').expect("`{:e}` has an exponent");
    let exp: i32 = exp.parse().expect("`{:e}` exponent is an integer");
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(m) => ("-", m),
        None => ("", mantissa),
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let n = digits.len() as i32;
    // Where the decimal point falls, counted from the first digit.
    let point = exp + 1;
    let fixed = if point > 0 {
        point <= 15 || point < n
    } else {
        point >= -14
    };
    let mut out = String::from(sign);
    if !fixed {
        out.push_str(&digits[..1]);
        if n > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push_str(&format!("e{exp}"));
    } else if point <= 0 {
        out.push_str("0.");
        out.push_str(&"0".repeat((-point) as usize));
        out.push_str(&digits);
    } else if point < n {
        out.push_str(&digits[..point as usize]);
        out.push('.');
        out.push_str(&digits[point as usize..]);
    } else {
        out.push_str(&digits);
        out.push_str(&"0".repeat((point - n) as usize));
        out.push_str(".0");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_keep_text_that_is_not_ascii() {
        let doc =
            parse(r#"{"navn": "Blåbær", "ø": "æ\u00e5", "emoji": "😀 \ud83d\ude00"}"#).unwrap();
        assert_eq!(doc.extract("$.navn"), Some(Json::Str("Blåbær".into())));
        assert_eq!(doc.extract("$.ø"), Some(Json::Str("æå".into())));
        assert_eq!(doc.extract("$.emoji"), Some(Json::Str("😀 😀".into())));
        // MySQL orders keys by their length in bytes: "ø" is two.
        assert_eq!(doc.keys().unwrap(), vec!["ø", "navn", "emoji"]);
        assert!(doc.to_json_string().contains("\"Blåbær\""));
        // A surrogate half on its own is no character.
        assert!(parse(r#""\ud83d""#).is_none());
        assert!(parse(r#""\ud83d\u0041""#).is_none());
        assert!(parse(r#""\ude00""#).is_none());
    }

    #[test]
    fn canonical_is_mysqls_normal_form() {
        // Each checked against MySQL 8.4: the text stored into a JSON column
        // and read back.
        let cases = [
            (r#"{"b":1,"a":2}"#, r#"{"a": 2, "b": 1}"#),
            (
                r#"{"bb":1,"a":2,"c":3,"aa":4}"#,
                r#"{"a": 2, "c": 3, "aa": 4, "bb": 1}"#,
            ),
            (r#"{"a":1,"a":2}"#, r#"{"a": 2}"#),
            (
                r#"  { "x" : [ 1 , { "y" : null } ] }  "#,
                r#"{"x": [1, {"y": null}]}"#,
            ),
            (
                r#"{"Z":1,"a":2,"é":3,"B":4}"#,
                r#"{"B": 4, "Z": 1, "a": 2, "é": 3}"#,
            ),
            (
                "[1.0, 1.50, 1e2, 1E-2, -0, 0.1, 123456789012345678901234567890, \
                 18446744073709551615, 9223372036854775808, -9223372036854775809, \
                 3.0e0, 2.5e-7, 1e21]",
                "[1.0, 1.5, 100.0, 0.01, 0, 0.1, 1.2345678901234568e29, \
                 18446744073709551615, 9223372036854775808, -9.223372036854776e18, \
                 3.0, 0.00000025, 1e21]",
            ),
            (
                r#"["a\"b", "\u00e9", "\n", "\u0001", "\/", "\t", "\b", "\f", "\ud83d\ude00"]"#,
                r#"["a\"b", "é", "\n", "\u0001", "/", "\t", "\b", "\f", "😀"]"#,
            ),
            ("[[],{}]", "[[], {}]"),
            ("-1.25", "-1.25"),
            (r#""\\""#, r#""\\""#),
        ];
        for (text, mysql) in cases {
            assert_eq!(canonical(text).as_deref(), Some(mysql), "{text}");
            // The normal form is its own normal form.
            assert_eq!(canonical(mysql).as_deref(), Some(mysql), "{mysql}");
        }
        assert_eq!(canonical("[1,"), None);
    }

    #[test]
    fn a_json_value_keeps_its_numbers() {
        // A DECIMAL put in by a JSON function keeps its scale, as in MySQL,
        // when the value is read again; JSON text does not.
        let stored = Json::Arr(vec![Json::Num("1.50".into())]).to_json_string();
        assert_eq!(stored, "[1.50]");
        assert_eq!(parse(&stored).unwrap().to_json_string(), "[1.50]");
        assert_eq!(parse_text(&stored).unwrap().to_json_string(), "[1.5]");
    }

    #[test]
    fn duplicated_keys_keep_the_last_value_in_any_number() {
        let doc = parse(r#"{"b": 1, "a": 2, "b": 3, "a": 4, "b": 5}"#).unwrap();
        assert_eq!(doc.to_json_string(), r#"{"a": 4, "b": 5}"#);
        assert_eq!(doc.extract("$.b"), Some(Json::Num("5".into())));
        // Built, not parsed (`JSON_OBJECT('a', 1, 'a', 2)`): the same.
        let built = Json::Obj(vec![
            ("a".into(), Json::Num("1".into())),
            ("a".into(), Json::Num("2".into())),
        ]);
        assert_eq!(built.to_json_string(), r#"{"a": 2}"#);
        assert_eq!(built.keys().unwrap(), vec!["a"]);
        // Many keys, many duplicated, parse in time.
        let text = format!(
            "{{{}}}",
            (0..40_000)
                .map(|i| format!(r#""k{}": {i}"#, i % 20_000))
                .collect::<Vec<_>>()
                .join(",")
        );
        let doc = parse(&text).unwrap();
        assert_eq!(doc.length(), 20_000);
        assert_eq!(doc.extract("$.k7"), Some(Json::Num("20007".into())));
    }

    #[test]
    fn contains_compares_numbers_by_value() {
        let has = |t: &str, c: &str| parse(t).unwrap().contains(&parse(c).unwrap());
        assert!(has(r#"{"n": 1.0}"#, r#"{"n": 1}"#));
        assert!(has("[1.0, 2]", "1"));
        assert!(has("[1]", "1.0"));
        assert!(has("[1.50]", "1.5"));
        assert!(has("[18446744073709551615]", "18446744073709551615"));
        assert!(!has("[1]", "2"));
        assert!(!has("[1]", r#""1""#));
    }

    #[test]
    fn numbers_are_written_as_mysql_writes_a_double() {
        // From MySQL 8.4: `CAST('[1e15, ...]' AS JSON)`.
        for (text, mysql) in [
            ("1e14", "100000000000000.0"),
            ("9.99e14", "999000000000000.0"),
            ("1e15", "1e15"),
            ("1.25e15", "1.25e15"),
            ("1.5e16", "1.5e16"),
            ("123456789012345678.5", "1.2345678901234568e17"),
            ("123.456e3", "123456.0"),
            ("1e-5", "0.00001"),
            ("1e-14", "0.00000000000001"),
            ("1e-15", "0.000000000000001"),
            ("-2.5e-20", "-2.5e-20"),
            ("-0.0", "-0.0"),
            ("0e5", "0.0"),
        ] {
            assert_eq!(canonical_number(text), mysql, "{text}");
        }
    }

    // The expected values in the tests below are MySQL 8.4's.

    #[test]
    fn depth_and_pretty() {
        let depth = |t: &str| parse(t).unwrap().depth();
        assert_eq!(depth("[]"), 1);
        assert_eq!(depth("1"), 1);
        assert_eq!(depth("{}"), 1);
        assert_eq!(depth(r#"[1,[2,{"a":[]}]]"#), 4);
        assert_eq!(depth(r#"{"a":{"b":1}}"#), 3);
        let pretty = |t: &str| parse(t).unwrap().to_pretty_string();
        assert_eq!(
            pretty(r#"[1,{"a":2,"b":[]},{}]"#),
            "[\n  1,\n  {\n    \"a\": 2,\n    \"b\": []\n  },\n  {}\n]"
        );
        assert_eq!(
            pretty(r#"{"b":{"x":[1,2]},"a":"s"}"#),
            "{\n  \"a\": \"s\",\n  \"b\": {\n    \"x\": [\n      1,\n      2\n    ]\n  }\n}"
        );
        assert_eq!(pretty("1"), "1");
        assert_eq!(pretty("[]"), "[]");
    }

    #[test]
    fn merge_patch_and_preserve() {
        let patch = |a: &str, b: &str| {
            parse(a)
                .unwrap()
                .merge_patch(parse(b).unwrap())
                .to_json_string()
        };
        assert_eq!(
            patch(r#"{"a":1,"b":2}"#, r#"{"b":null,"c":[1]}"#),
            r#"{"a": 1, "c": [1]}"#
        );
        assert_eq!(patch("[1,2]", "[3]"), "[3]");
        assert_eq!(
            patch(r#"{"a":{"x":1}}"#, r#"{"a":{"y":2}}"#),
            r#"{"a": {"x": 1, "y": 2}}"#
        );
        assert_eq!(patch("1", r#"{"a":1}"#), r#"{"a": 1}"#);
        assert_eq!(patch(r#"{"a":1}"#, "2"), "2");
        assert_eq!(
            patch(r#"{"a":{"b":{"c":1}}}"#, r#"{"a":{"b":{"c":null,"d":[]}}}"#),
            r#"{"a": {"b": {"d": []}}}"#
        );
        let preserve = |a: &str, b: &str| {
            parse(a)
                .unwrap()
                .merge_preserve(parse(b).unwrap())
                .to_json_string()
        };
        assert_eq!(
            preserve(r#"{"a":1}"#, r#"{"a":2,"b":3}"#),
            r#"{"a": [1, 2], "b": 3}"#
        );
        assert_eq!(preserve("[1,2]", "[3]"), "[1, 2, 3]");
        assert_eq!(preserve("1", "2"), "[1, 2]");
        assert_eq!(preserve("[1]", r#"{"a":1}"#), r#"[1, {"a": 1}]"#);
        assert_eq!(preserve(r#"{"a":1}"#, "[1]"), r#"[{"a": 1}, 1]"#);
        assert_eq!(
            preserve(r#"{"a":[1]}"#, r#"{"a":{"b":1}}"#),
            r#"{"a": [1, {"b": 1}]}"#
        );
    }

    #[test]
    fn array_append_and_insert() {
        let append = |t: &str, path: &str, v: &str| {
            let mut doc = parse(t).unwrap();
            doc.array_append(path, parse(v).unwrap())
                .map(|()| doc.to_json_string())
        };
        assert_eq!(append("[1,[2]]", "$", "3").unwrap(), "[1, [2], 3]");
        assert_eq!(append("[1,[2]]", "$[1]", "3").unwrap(), "[1, [2, 3]]");
        assert_eq!(
            append(r#"{"a":1}"#, "$.a", "2").unwrap(),
            r#"{"a": [1, 2]}"#
        );
        assert_eq!(append(r#"{"a":1}"#, "$", "2").unwrap(), r#"[{"a": 1}, 2]"#);
        assert_eq!(append(r#"{"a":1}"#, "$.b", "2").unwrap(), r#"{"a": 1}"#);
        assert_eq!(append("[1]", "x", "2"), Err(PathError::Invalid));
        let insert = |t: &str, path: &str, v: &str| {
            let mut doc = parse(t).unwrap();
            doc.array_insert(path, parse(v).unwrap())
                .map(|()| doc.to_json_string())
        };
        assert_eq!(
            insert("[1,2,3]", "$[1]", r#""x""#).unwrap(),
            r#"[1, "x", 2, 3]"#
        );
        assert_eq!(
            insert("[1,2,3]", "$[9]", r#""x""#).unwrap(),
            r#"[1, 2, 3, "x"]"#
        );
        assert_eq!(
            insert("[1,[2,3]]", "$[1][0]", r#""x""#).unwrap(),
            r#"[1, ["x", 2, 3]]"#
        );
        assert_eq!(insert(r#"{"a":1}"#, "$.a[0]", "2").unwrap(), r#"{"a": 1}"#);
        assert_eq!(insert("[1]", "$", "2"), Err(PathError::NotArrayCell));
        assert_eq!(insert("[1]", "$.a", "2"), Err(PathError::NotArrayCell));
    }

    #[test]
    fn overlaps() {
        let o = |a: &str, b: &str| parse(a).unwrap().overlaps(&parse(b).unwrap());
        assert!(o("[1,3,5]", "[2,5]"));
        assert!(!o("[1,3]", "[2,4]"));
        assert!(o(r#"{"a":1,"b":2}"#, r#"{"b":2}"#));
        assert!(!o(r#"{"a":1}"#, r#"{"a":2}"#));
        assert!(o("5", "5"));
        assert!(o("[5]", "5"));
        assert!(!o("[[1]]", "[1]"));
        assert!(o("[1.0]", "1"));
        assert!(!o(r#"{"a":1}"#, "[1]"));
    }

    #[test]
    fn search() {
        let search = |t: &str, all: bool, pattern: &str, escape: char, within: &[&str]| {
            let within: Vec<String> = within.iter().map(|p| p.to_string()).collect();
            parse(t).unwrap().search(all, pattern, escape, &within)
        };
        let doc = r#"["abc",{"x":"abc"},"abd"]"#;
        assert_eq!(search(doc, false, "abc", '\\', &[]).unwrap(), ["$[0]"]);
        assert_eq!(
            search(doc, true, "abc", '\\', &[]).unwrap(),
            ["$[0]", "$[1].x"]
        );
        assert_eq!(
            search(doc, true, "ab%", '\\', &[]).unwrap(),
            ["$[0]", "$[1].x", "$[2]"]
        );
        assert_eq!(
            search(doc, true, "ab_", '\\', &[]).unwrap(),
            ["$[0]", "$[1].x", "$[2]"]
        );
        assert!(search(doc, true, "zz", '\\', &[]).unwrap().is_empty());
        assert_eq!(
            search(doc, true, "abc", '\\', &["$[1]"]).unwrap(),
            ["$[1].x"]
        );
        let doc = r#"{"a":"x%y","b":"xzy"}"#;
        assert_eq!(search(doc, true, r"x\%y", '\\', &[]).unwrap(), ["$.a"]);
        assert_eq!(search(doc, true, "x|%y", '|', &[]).unwrap(), ["$.a"]);
        // Case-sensitive; only strings; keys in MySQL's order.
        assert!(search(r#"{"a":"ABC"}"#, false, "abc", '\\', &[])
            .unwrap()
            .is_empty());
        assert_eq!(
            search(r#"[1,"1"]"#, true, "1", '\\', &[]).unwrap(),
            ["$[1]"]
        );
        assert_eq!(
            search(r#"{"b":"x","a":"x"}"#, true, "x", '\\', &[]).unwrap(),
            ["$.a", "$.b"]
        );
        // A key that is not an identifier is quoted.
        assert_eq!(
            search(
                r#"{"a b":"x","1":"x","_c":"x","$d":"x","é":"x"}"#,
                true,
                "x",
                '\\',
                &[]
            )
            .unwrap(),
            [r#"$."1""#, "$.$d", "$._c", "$.é", r#"$."a b""#]
        );
        // Overlapping paths find a string once.
        assert_eq!(
            search(r#"[["x"],["x"]]"#, true, "x", '\\', &["$[0]", "$[0]"]).unwrap(),
            ["$[0][0]"]
        );
        assert_eq!(
            search("[]", true, "x", '\\', &["x"]),
            Err(PathError::Invalid)
        );
    }

    #[test]
    fn like_matches_as_sql_like() {
        let m = |t: &str, p: &str| {
            like(
                &t.chars().collect::<Vec<_>>(),
                &p.chars().collect::<Vec<_>>(),
                '\\',
            )
        };
        assert!(m("abc", "%%c"));
        assert!(m("abc", "a%b%c%"));
        assert!(m("ac", "a%c"));
        assert!(!m("ac", "a_c"));
        assert!(m("", "%"));
        assert!(!m("", "_"));
        assert!(m("a%", r"a\%"));
        assert!(!m("ab", r"a\%"));
        assert!(m("æøå", "_ø_"));
        // Many `%`s over a long text stay quick (no exponential backtracking).
        let text = "a".repeat(10_000);
        assert!(!m(&text, &format!("{}b", "%a".repeat(50))));
    }

    #[test]
    fn dates_and_times_carry_six_fractional_digits() {
        use crate::value::Value;
        let dt = crate::datetime::parse_datetime("2024-01-02 03:04:05").unwrap();
        assert_eq!(
            Json::from_value(&Value::DateTime(dt)).to_json_string(),
            r#""2024-01-02 03:04:05.000000""#
        );
        assert_eq!(
            Json::from_value(&Value::DateTime(dt + 500_000)).to_json_string(),
            r#""2024-01-02 03:04:05.500000""#
        );
        assert_eq!(
            Json::from_value(&Value::Time(3_600_000_000)).to_json_string(),
            r#""01:00:00.000000""#
        );
    }

    #[test]
    fn compares_as_mysql_does() {
        use std::cmp::Ordering::{Equal, Greater, Less};
        // (a, b, a compared with b), each measured on MySQL 8.4.
        for (a, b, want) in [
            ("1", "1.0", Equal),
            ("[1, 2]", "[1, 2.0]", Equal),
            (r#"{"a": 1}"#, r#"{"a": 1.00}"#, Equal),
            ("9007199254740993", "9007199254740992", Greater),
            ("9007199254740993", "9007199254740992.0", Greater),
            ("18446744073709551615", "9223372036854775807", Greater),
            ("1.0000000000000000001", "1", Equal),
            (r#""ABC""#, r#""abc""#, Less),
            (r#""B""#, r#""a""#, Less),
            // Types: null < number < string < object < array < boolean.
            ("null", "-1e300", Less),
            ("99", r#""0""#, Less),
            (r#""z""#, "{}", Less),
            ("{}", "[]", Less),
            ("[]", "false", Less),
            ("false", "true", Less),
            // Arrays: element by element, then the shorter first.
            ("[]", "[0]", Less),
            ("[2]", "[1, 5]", Greater),
            ("[1, 2]", "[1, 2, 0]", Less),
            // Objects: fewer members first, then member by member in key
            // order (shorter key first), key before value.
            (r#"{"z": 1}"#, r#"{"a": 1, "b": 2}"#, Less),
            (r#"{"a": 2}"#, r#"{"b": 1}"#, Less),
            (r#"{"aa": 1}"#, r#"{"b": 1}"#, Less),
            (r#"{"b": 2, "aa": 1}"#, r#"{"b": 1, "aa": 2}"#, Greater),
            (r#"{"b": 1, "ab": 0}"#, r#"{"b": 1, "aa": 0}"#, Greater),
        ] {
            let (x, y) = (parse(a).unwrap(), parse(b).unwrap());
            assert_eq!(x.compare(&y), want, "{a} vs {b}");
            assert_eq!(y.compare(&x), want.reverse(), "{b} vs {a}");
        }
    }

    #[test]
    fn numeric_context_follows_mysql() {
        for (doc, want) in [
            ("true", 1.0),
            ("false", 0.0),
            (r#""12""#, 12.0),
            ("1.5", 1.5),
            ("[1]", 0.0),
            ("null", 0.0),
        ] {
            assert_eq!(parse(doc).unwrap().as_f64(), want, "{doc}");
        }
    }

    #[test]
    fn object_in_order_keeps_the_given_order() {
        let pairs = vec![
            ("web".to_string(), Json::Num("5".into())),
            ("db".to_string(), Json::Num("1".into())),
        ];
        assert_eq!(object_in_order(&pairs), r#"{"web": 5, "db": 1}"#);
    }

    #[test]
    fn rejects_pathologically_deep_nesting() {
        // A document nested far past the limit must be rejected (returns None),
        // not parsed recursively into a stack overflow. Uses an iterative build
        // + explicit checks so the test itself never recurses.
        let deep_arr = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(parse(&deep_arr).is_none());
        let deep_obj = format!("{}true{}", "{\"a\":".repeat(100_000), "}".repeat(100_000));
        assert!(parse(&deep_obj).is_none());
        // Nesting right at the boundary is fine.
        let ok = format!(
            "{}1{}",
            "[".repeat(super::MAX_JSON_DEPTH),
            "]".repeat(super::MAX_JSON_DEPTH)
        );
        assert!(parse(&ok).is_some());
        // One past the boundary is rejected.
        let over = format!(
            "{}1{}",
            "[".repeat(super::MAX_JSON_DEPTH + 1),
            "]".repeat(super::MAX_JSON_DEPTH + 1)
        );
        assert!(parse(&over).is_none());
    }

    #[test]
    fn extract_paths() {
        let j = parse(r#"{"a": {"b": [10, 20, 30]}, "name": "x"}"#).unwrap();
        assert_eq!(j.extract("$.name").unwrap(), Json::Str("x".into()));
        assert_eq!(j.extract("$.a.b[1]").unwrap(), Json::Num("20".into()));
        assert_eq!(j.extract("$.a.b").unwrap().to_json_string(), "[10, 20, 30]");
        assert!(j.extract("$.missing").is_none());
    }

    #[test]
    fn unquote() {
        assert_eq!(parse(r#""hi""#).unwrap().to_unquoted(), "hi");
        assert_eq!(parse("42").unwrap().to_unquoted(), "42");
    }
}
