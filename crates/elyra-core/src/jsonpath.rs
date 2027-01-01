//! MySQL's JSON paths: `$`, `.key`, `."key"`, `[n]`, `[last]`, `[last-n]`,
//! and those that lead to several values, `.*`, `[*]`, `[n to m]` and `**`.
//!
//! [`Path::find`] is what the functions that read follow a path with. Those
//! that change a document take one place only, which [`Path::place`] finds.

use crate::json::{mysql_key_order, parse, push_key_step, Json};

/// One leg of a path.
#[derive(Debug, Clone, PartialEq)]
enum Leg {
    Key(String),
    AnyKey,
    Item(At),
    Items(At, At),
    AnyItem,
    /// `**`: the value and all in it.
    Within,
}

/// A place in an array.
#[derive(Debug, Clone, Copy, PartialEq)]
enum At {
    Start(usize),
    /// `last-n`.
    Last(usize),
}

impl At {
    fn index(self, len: usize) -> Option<usize> {
        match self {
            At::Start(n) => Some(n),
            At::Last(n) => len.checked_sub(n + 1),
        }
    }
}

/// A path, as MySQL reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct Path(Vec<Leg>);

/// A step to a member or an item a document has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// The place of a member among an object's.
    Member(usize),
    Item(usize),
}

/// Where a path to one place leads in a document (see [`Path::place`]).
#[derive(Debug, PartialEq)]
pub(crate) enum Place {
    /// To a value the document has.
    Found(Vec<Step>),
    /// To a member the object at these steps does not have.
    NewMember(Vec<Step>, String),
    /// To an item the value at these steps does not have: before its first,
    /// or after its last. A value that is no array is one of itself.
    NewItem(Vec<Step>, End),
    /// To nothing, in nothing.
    Nowhere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    First,
    Last,
}

/// What [`Path::walk`] makes of a value's own path and the step from it.
type Walked<'s, P> = &'s dyn Fn(&P, Result<&str, usize>) -> P;

impl Path {
    /// `text` as a path, `None` if it is none (MySQL's 3143).
    pub fn parse(text: &str) -> Option<Path> {
        let mut rest = text.trim().strip_prefix('$')?.trim_start();
        let mut legs = Vec::new();
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix("**") {
                legs.push(Leg::Within);
                rest = after;
            } else if let Some(after) = rest.strip_prefix('[') {
                let (inside, after) = after.split_once(']')?;
                legs.push(match inside.trim() {
                    "*" => Leg::AnyItem,
                    inside => match inside.split_once(" to ") {
                        Some((from, to)) => range(at(from)?, at(to)?)?,
                        None => Leg::Item(at(inside)?),
                    },
                });
                rest = after;
            } else {
                let after = rest.strip_prefix('.')?.trim_start();
                if let Some(after) = after.strip_prefix('*') {
                    legs.push(Leg::AnyKey);
                    rest = after;
                } else if after.starts_with('"') {
                    let bytes = after.as_bytes();
                    let mut end = 1;
                    while *bytes.get(end)? != b'"' {
                        end += if bytes[end] == b'\\' { 2 } else { 1 };
                    }
                    let Json::Str(key) = parse(&after[..=end])? else {
                        return None;
                    };
                    legs.push(Leg::Key(key));
                    rest = &after[end + 1..];
                } else {
                    let end = after
                        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                        .unwrap_or(after.len());
                    let key = &after[..end];
                    if key.is_empty() || key.starts_with(|c: char| c.is_numeric()) {
                        return None;
                    }
                    legs.push(Leg::Key(key.into()));
                    rest = &after[end..];
                }
            }
            rest = rest.trim_start();
        }
        // A path does not end in `**`.
        (legs.last() != Some(&Leg::Within)).then_some(Path(legs))
    }

    /// Whether the path leads to one place at most: it has no wildcard, no
    /// range and no `**`.
    pub fn is_single(&self) -> bool {
        self.0.iter().all(|leg| match leg {
            Leg::Key(_) | Leg::Item(_) => true,
            Leg::AnyKey | Leg::Items(..) | Leg::AnyItem | Leg::Within => false,
        })
    }

    /// Whether the path is `$`, the document itself.
    pub(crate) fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the path ends in a place in an array.
    pub(crate) fn ends_in_item(&self) -> bool {
        matches!(self.0.last(), Some(Leg::Item(_)))
    }

    /// What the path leads to in `doc`, each value once. A value that is no
    /// array is read as one of itself.
    pub fn find<'a>(&self, doc: &'a Json) -> Vec<&'a Json> {
        self.walk(doc, (), true, &|(), _| ())
            .into_iter()
            .map(|((), json)| json)
            .collect()
    }

    /// What the path leads to, each value with its own path. Only an array
    /// has items here, as in MySQL's `JSON_SEARCH`.
    pub(crate) fn find_places<'a>(&self, doc: &'a Json) -> Vec<(String, &'a Json)> {
        // A path to one place is told as it is written (`$[last]`).
        if self.is_single() {
            return self
                .walk(doc, (), false, &|(), _| ())
                .into_iter()
                .map(|((), json)| (self.to_string(), json))
                .collect();
        }
        self.walk(doc, String::from("$"), false, &|path: &String, step| {
            let mut path = path.clone();
            match step {
                Ok(key) => push_key_step(&mut path, key),
                Err(item) => path.push_str(&format!("[{item}]")),
            }
            path
        })
    }

    fn walk<'a, P: Clone>(
        &self,
        doc: &'a Json,
        start: P,
        wrap: bool,
        step: Walked<'_, P>,
    ) -> Vec<(P, &'a Json)> {
        let mut found = vec![(start, doc)];
        for leg in &self.0 {
            let mut next = Vec::new();
            for (at, json) in found {
                match (leg, json) {
                    (Leg::Key(key), Json::Obj(pairs)) => {
                        let member = pairs.iter().rev().find(|(k, _)| k == key);
                        next.extend(member.map(|(k, v)| (step(&at, Ok(k)), v)));
                    }
                    (Leg::AnyKey, Json::Obj(pairs)) => {
                        let members = mysql_key_order(pairs).into_iter();
                        next.extend(members.map(|(k, v)| (step(&at, Ok(k)), v)));
                    }
                    (Leg::AnyItem, Json::Arr(items)) => {
                        let items = items.iter().enumerate();
                        next.extend(items.map(|(i, v)| (step(&at, Err(i)), v)));
                    }
                    (Leg::Item(place), Json::Arr(items)) => {
                        let item = place.index(items.len());
                        let item = item.and_then(|i| Some((i, items.get(i)?)));
                        next.extend(item.map(|(i, v)| (step(&at, Err(i)), v)));
                    }
                    (Leg::Items(from, to), Json::Arr(items)) => {
                        // `last-9` of a shorter array starts at its first item.
                        let first = from.index(items.len()).unwrap_or(0);
                        if let Some(last) = to.index(items.len()) {
                            let items = items.iter().enumerate();
                            let items = items.take(last.saturating_add(1)).skip(first);
                            next.extend(items.map(|(i, v)| (step(&at, Err(i)), v)));
                        }
                    }
                    // Any other value is an array of itself.
                    (Leg::Item(place), json) if wrap && place.index(1) == Some(0) => {
                        next.push((at, json));
                    }
                    (Leg::Items(from, to), json)
                        if wrap && from.index(1).unwrap_or(0) == 0 && to.index(1).is_some() =>
                    {
                        next.push((at, json));
                    }
                    (Leg::Within, json) => within(at, json, step, &mut next),
                    _ => {}
                }
            }
            found = next;
            // Two values can lead to one only after a `**`.
            if self.0.contains(&Leg::Within) {
                let mut seen = std::collections::HashSet::new();
                found.retain(|(_, json)| seen.insert(std::ptr::from_ref::<Json>(json)));
            }
        }
        found
    }

    /// Where the path, which [is single](Path::is_single), leads in `doc`.
    /// A value that is no array is one of itself: `$.a[0]` of `{"a": 1}` is
    /// the 1, in its place in the object.
    pub(crate) fn place(&self, doc: &Json) -> Place {
        let mut steps = Vec::new();
        let mut json = doc;
        for (i, leg) in self.0.iter().enumerate() {
            let last = i + 1 == self.0.len();
            match (leg, json) {
                (Leg::Key(key), Json::Obj(pairs)) => {
                    match pairs.iter().rposition(|(k, _)| k == key) {
                        Some(at) => {
                            steps.push(Step::Member(at));
                            json = &pairs[at].1;
                        }
                        None if last => return Place::NewMember(steps, key.clone()),
                        None => return Place::Nowhere,
                    }
                }
                (Leg::Item(at), _) => {
                    let items = match json {
                        Json::Arr(items) => items.as_slice(),
                        _ => std::slice::from_ref(json),
                    };
                    match at.index(items.len()).filter(|i| *i < items.len()) {
                        Some(i) => {
                            if matches!(json, Json::Arr(_)) {
                                steps.push(Step::Item(i));
                            }
                            json = &items[i];
                        }
                        None if last => {
                            let end = match at {
                                At::Start(_) => End::Last,
                                At::Last(_) => End::First,
                            };
                            return Place::NewItem(steps, end);
                        }
                        None => return Place::Nowhere,
                    }
                }
                _ => return Place::Nowhere,
            }
        }
        Place::Found(steps)
    }

    /// Where `JSON_ARRAY_INSERT` puts an item: the array the path's last leg
    /// is in, and the place there. `None` if it is in none.
    pub(crate) fn insertion(&self, doc: &Json) -> Option<(Vec<Step>, usize)> {
        let (Leg::Item(at), parent) = self.0.split_last()? else {
            return None;
        };
        let parent = Path(parent.to_vec());
        let Place::Found(steps) = parent.place(doc) else {
            return None;
        };
        // Only an array has items here.
        let found = parent.walk(doc, (), false, &|(), _| ());
        let ((), Json::Arr(items)) = found.first()? else {
            return None;
        };
        let at = at.index(items.len()).unwrap_or(0).min(items.len());
        Some((steps, at))
    }
}

/// As MySQL writes a path: a key that is no identifier in quotes.
impl std::fmt::Display for Path {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let at = |at: &At| match at {
            At::Start(n) => n.to_string(),
            At::Last(0) => "last".into(),
            At::Last(n) => format!("last-{n}"),
        };
        let mut out = String::from("$");
        for leg in &self.0 {
            match leg {
                Leg::Key(key) => push_key_step(&mut out, key),
                Leg::AnyKey => out.push_str(".*"),
                Leg::Item(place) => out.push_str(&format!("[{}]", at(place))),
                Leg::Items(from, to) => out.push_str(&format!("[{} to {}]", at(from), at(to))),
                Leg::AnyItem => out.push_str("[*]"),
                Leg::Within => out.push_str("**"),
            }
        }
        f.write_str(&out)
    }
}

/// `json` and all in it. A document's depth is bounded by its parser.
fn within<'a, P: Clone>(at: P, json: &'a Json, step: Walked<'_, P>, out: &mut Vec<(P, &'a Json)>) {
    out.push((at.clone(), json));
    match json {
        Json::Arr(items) => {
            for (i, item) in items.iter().enumerate() {
                within(step(&at, Err(i)), item, step, out);
            }
        }
        Json::Obj(pairs) => {
            for (key, value) in mysql_key_order(pairs) {
                within(step(&at, Ok(key)), value, step, out);
            }
        }
        _ => {}
    }
}

/// `[from to to]`, unless it ends before it starts.
fn range(from: At, to: At) -> Option<Leg> {
    let backwards = match (from, to) {
        (At::Start(from), At::Start(to)) => from > to,
        (At::Last(from), At::Last(to)) => from < to,
        _ => false,
    };
    (!backwards).then_some(Leg::Items(from, to))
}

fn at(text: &str) -> Option<At> {
    let number = |text: &str| -> Option<usize> {
        let text = text.trim();
        let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        digits
            .then(|| text.parse::<u32>().ok())?
            .map(|n| n as usize)
    };
    match text.trim().strip_prefix("last") {
        Some("") => Some(At::Last(0)),
        Some(rest) => number(rest.trim_start().strip_prefix('-')?).map(At::Last),
        None => number(text).map(At::Start),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json;

    #[test]
    fn paths() {
        let found = |doc: &str, path: &str| -> Option<String> {
            let doc = json::parse(doc).unwrap();
            let path = Path::parse(path)?;
            let found = path.find(&doc);
            Some(
                found
                    .iter()
                    .map(|json| json.to_json_string())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        };
        let doc = r#"{"a": {"b": [1, 2, 3]}, "b c": 4, "é": 5}"#;
        for (path, want) in [
            ("$.a.b[0]", Some("1")),
            ("$ . a . b [ last - 1 ]", Some("2")),
            ("$.a.b[1 to last]", Some("2 3")),
            ("$.a.b[last-9 to 0]", Some("1")),
            ("$.a.b[last-9]", Some("")),
            ("$.a.b[2 to 1]", None),
            ("$.a.b[last to last-1]", None),
            ("$.a.b[last to 1]", Some("")),
            ("$.a.b[*]", Some("1 2 3")),
            ("$.a[*]", Some("")),
            ("$[0].a[last].b[1][0][0]", Some("2")),
            ("$[1]", Some("")),
            ("$.\"b c\"", Some("4")),
            ("$.é", Some("5")),
            ("$**.b", Some("[1, 2, 3]")),
            ("$**[0]", Some("{\"a\": {\"b\": [1, 2, 3]}, \"é\": 5, \"b c\": 4} {\"b\": [1, 2, 3]} 1 2 3 5 4")),
            ("", None),
            ("a", None),
            ("$.", None),
            ("$.1", None),
            ("$[", None),
            ("$[-1]", None),
            ("$[a]", None),
            ("$.\"a", None),
            ("$.\"a\\", None),
            ("$**", None),
        ] {
            assert_eq!(found(doc, path).as_deref(), want, "{path}");
        }
    }
}
