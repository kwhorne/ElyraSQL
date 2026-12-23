//! `REGEXP`, `RLIKE` and the `REGEXP_*` functions.
//!
//! MySQL has its regular expressions from ICU. They are read here into what
//! the `regex` crate takes: the POSIX classes are Unicode ones, `$` also
//! matches before a line break that ends the string, `.` matches no carriage
//! return. What the crate cannot match -- a look-ahead or look-behind, a
//! back-reference, a possessive quantifier or an atomic group -- is refused,
//! and a pattern that is none gets MySQL's error.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

use elyra_core::{Collation, Error, Result, Value};
use regex::Regex;

use crate::strfn;

/// How a pattern matches: the collation, or the letters of `match_type`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Flags {
    ignore_case: bool,
    multi_line: bool,
    dot_all: bool,
    unix_lines: bool,
}

impl Flags {
    pub(crate) fn of(collation: Collation) -> Self {
        Flags {
            ignore_case: !collation.is_bin(),
            multi_line: false,
            dot_all: false,
            unix_lines: false,
        }
    }

    fn slot(self) -> usize {
        usize::from(self.ignore_case)
            | usize::from(self.multi_line) << 1
            | usize::from(self.dot_all) << 2
            | usize::from(self.unix_lines) << 3
    }
}

/// A compiled pattern.
pub(crate) struct Pattern {
    regex: Regex,
    /// It has a `$` that also matches before a line break at the end.
    dollar: bool,
    unix_lines: bool,
    /// Its program takes more than [`SMALL`].
    large: bool,
}

/// The longest pattern that is read, in bytes. MySQL refuses one by the size
/// of its program, which a pattern of some megabytes reaches.
const LONGEST: usize = 1 << 20;
/// The size of a program most patterns stay well below.
const SMALL: usize = 1 << 20;
/// The size of a program that is refused.
const LARGEST: usize = 10 << 20;

/// The pattern `text`, compiled once: it is the same for every row in most
/// statements, and compiling costs far more than matching. The cache is
/// bounded, so patterns made from a column cannot grow it without limit.
pub(crate) fn compiled(text: &str, flags: Flags) -> Result<Arc<Pattern>> {
    const MAX_PATTERNS: usize = 256;
    const MAX_LARGE: usize = 8;
    const SLOTS: usize = 16;
    type Cache = [HashMap<String, Arc<Pattern>>; SLOTS];
    static CACHE: OnceLock<RwLock<Cache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(std::array::from_fn(|_| HashMap::new())));
    let slot = flags.slot();
    // A shared lock, so parallel scan workers do not wait for one another.
    if let Some(found) = cache.read().unwrap_or_else(|e| e.into_inner())[slot].get(text) {
        return Ok(found.clone());
    }
    let pattern = Arc::new(compile(text, flags)?);
    let mut cache = cache.write().unwrap_or_else(|e| e.into_inner());
    if cache.iter().map(HashMap::len).sum::<usize>() >= MAX_PATTERNS {
        cache.iter_mut().for_each(HashMap::clear);
    }
    let large = cache.iter().flat_map(HashMap::values);
    if pattern.large && large.filter(|p| p.large).count() >= MAX_LARGE {
        let small = |_: &String, p: &mut Arc<Pattern>| !p.large;
        cache.iter_mut().for_each(|slot| slot.retain(small));
    }
    cache[slot].insert(text.to_string(), pattern.clone());
    Ok(pattern)
}

fn compile(text: &str, flags: Flags) -> Result<Pattern> {
    if text.len() > LONGEST {
        return Err(too_big());
    }
    let mut read = Reader::new(text);
    read.all()?;
    let build = |limit| {
        regex::RegexBuilder::new(&read.out)
            .case_insensitive(flags.ignore_case)
            .multi_line(flags.multi_line)
            .dot_matches_new_line(flags.dot_all)
            .crlf(!flags.unix_lines)
            .size_limit(limit)
            .build()
    };
    let (regex, large) = match build(SMALL) {
        Err(regex::Error::CompiledTooBig(_)) => (build(LARGEST), true),
        built => (built, false),
    };
    Ok(Pattern {
        regex: regex.map_err(|e| crate_error(&e))?,
        large,
        dollar: read.end || (read.dollar && !flags.multi_line),
        unix_lines: flags.unix_lines,
    })
}

/// MySQL's error for a pattern the crate refuses.
fn crate_error(e: &regex::Error) -> Error {
    let text = e.to_string();
    let has = |part: &str| text.contains(part);
    if matches!(e, regex::Error::CompiledTooBig(_)) {
        too_big()
    } else if has("character class range") {
        raised(
            3697,
            "The regular expression contains an [x-y] character range where x comes after y.",
        )
    } else if has("unclosed character class") {
        unclosed_class()
    } else {
        illegal()
    }
}

fn too_big() -> Error {
    raised(
        3700,
        "The regular expression pattern exceeds limits on size or complexity.",
    )
}

fn raised(code: u16, message: &str) -> Error {
    Error::Raised(code, message.into())
}

fn illegal() -> Error {
    raised(3685, "Illegal argument to a regular expression.")
}

fn unclosed_class() -> Error {
    raised(
        3696,
        "The regular expression contains an unclosed bracket expression.",
    )
}

fn parenthesis() -> Error {
    raised(3691, "Mismatched parenthesis in regular expression.")
}

fn bad_escape() -> Error {
    raised(3689, "Unrecognized escape sequence in regular expression.")
}

fn bad_interval() -> Error {
    raised(3692, "Incorrect description of a {min,max} interval.")
}

fn out_of_bounds() -> Error {
    raised(3686, "Index out of bounds in regular expression search.")
}

fn refused(what: &str) -> Error {
    Error::Unsupported(format!("{what} in a regular expression"))
}

/// What the part before a quantifier is.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    /// Nothing that can be repeated.
    Nothing,
    Atom,
    Quantifier,
    /// A quantifier with its `?`.
    Lazy,
}

/// Reads ICU's pattern and writes the crate's.
struct Reader {
    chars: Vec<char>,
    at: usize,
    out: String,
    before: Before,
    depth: usize,
    groups: usize,
    /// `$` is in it.
    dollar: bool,
    /// `\Z` is in it, which is no matter of lines.
    end: bool,
    extended: bool,
}

const WHITE: &str = r"\t\p{Zs}";
const BREAK: &str = r"(?:\r\n|[\n\x0B\x0C\r\x{85}\x{2028}\x{2029}])";

impl Reader {
    fn new(text: &str) -> Self {
        Reader {
            chars: text.chars().collect(),
            at: 0,
            out: String::with_capacity(text.len() + 8),
            before: Before::Nothing,
            depth: 0,
            groups: 0,
            dollar: false,
            end: false,
            extended: false,
        }
    }

    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    /// A syntax error at the character being read.
    fn syntax(&self) -> Error {
        let (mut line, mut column) = (1, 1);
        for c in &self.chars[..self.at.min(self.chars.len())] {
            match c {
                '\n' => (line, column) = (line + 1, 1),
                _ => column += 1,
            }
        }
        Error::Raised(
            3688,
            format!("Syntax error in regular expression on line {line}, character {column}."),
        )
    }

    fn all(&mut self) -> Result<()> {
        if self.chars.is_empty() {
            return Err(illegal());
        }
        while let Some(c) = self.peek(0) {
            match c {
                '\\' => self.escape(false)?,
                '[' => {
                    self.class()?;
                    self.before = Before::Atom;
                }
                '(' => self.group()?,
                ')' => {
                    self.depth = self.depth.checked_sub(1).ok_or_else(parenthesis)?;
                    self.push(c, Before::Atom);
                }
                '|' => self.push(c, Before::Nothing),
                '*' | '+' | '?' | '{' => self.quantifier(c)?,
                '}' => return Err(self.syntax()),
                '$' => {
                    self.dollar = true;
                    self.push(c, Before::Atom);
                }
                '#' if self.extended => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                c if self.extended && c.is_whitespace() => self.at += 1,
                c => self.push(c, Before::Atom),
            }
        }
        match self.depth {
            0 => Ok(()),
            _ => Err(parenthesis()),
        }
    }

    fn push(&mut self, c: char, before: Before) {
        self.out.push(c);
        self.at += 1;
        self.before = before;
    }

    fn quantifier(&mut self, c: char) -> Result<()> {
        match (self.before, c) {
            (Before::Atom, '{') => {
                let end = self.chars[self.at..]
                    .iter()
                    .position(|c| *c == '}')
                    .ok_or_else(bad_interval)?;
                let inner: String = self.chars[self.at + 1..self.at + end].iter().collect();
                let (least, most) = inner.split_once(',').unwrap_or((&inner, &inner));
                let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
                if least.is_empty() || !digits(least) || !digits(most) {
                    return Err(bad_interval());
                }
                let number = |s: &str| s.parse::<u32>().map_err(|_| bad_interval());
                if !most.is_empty() && number(least)? > number(most)? {
                    return Err(raised(
                        3693,
                        "The maximum is less than the minumum in a {min,max} interval.",
                    ));
                }
                self.out.push('{');
                self.out.push_str(&inner);
                self.out.push('}');
                self.at += end + 1;
                self.before = Before::Quantifier;
            }
            (Before::Atom, _) => self.push(c, Before::Quantifier),
            (Before::Quantifier, '?') => self.push(c, Before::Lazy),
            (Before::Quantifier, '+') => return Err(refused("a possessive quantifier")),
            _ => return Err(self.syntax()),
        }
        Ok(())
    }

    fn group(&mut self) -> Result<()> {
        self.depth += 1;
        if self.peek(1) != Some('?') {
            self.groups += 1;
            self.push('(', Before::Nothing);
            return Ok(());
        }
        match (self.peek(2), self.peek(3)) {
            (Some(':'), _) => {
                self.out.push_str("(?:");
                self.at += 3;
            }
            (Some('=' | '!'), _) => return Err(refused("a look-ahead")),
            (Some('<'), Some('=' | '!')) => return Err(refused("a look-behind")),
            (Some('>'), _) => return Err(refused("an atomic group")),
            (Some('#'), _) => {
                while self.peek(0).ok_or_else(parenthesis)? != ')' {
                    self.at += 1;
                }
                self.at += 1;
                self.depth -= 1;
                return Ok(());
            }
            (Some('<'), _) => {
                self.groups += 1;
                self.out.push_str("(?<");
                self.at += 3;
                loop {
                    let c = self.peek(0).ok_or_else(parenthesis)?;
                    self.out.push(c);
                    self.at += 1;
                    if c == '>' {
                        break;
                    }
                }
            }
            _ => {
                self.out.push_str("(?");
                self.at += 2;
                let mut on = true;
                loop {
                    let c = self.peek(0).ok_or_else(parenthesis)?;
                    match c {
                        '-' => on = false,
                        'x' => self.extended = on,
                        'i' | 'm' | 's' | ':' | ')' => {}
                        'd' | 'u' | 'w' => return Err(refused(&format!("the flag {c}"))),
                        _ => return Err(self.syntax()),
                    }
                    // The reader has already left out what `x` ignores.
                    if c != 'x' {
                        self.out.push(c);
                    }
                    self.at += 1;
                    match c {
                        ')' => {
                            self.depth -= 1;
                            break;
                        }
                        ':' => break,
                        _ => {}
                    }
                }
                for empty in ["(?-)", "(?)"] {
                    if let Some(rest) = self.out.strip_suffix(empty) {
                        self.out.truncate(rest.len());
                    }
                }
                if self.out.ends_with("(?-:") {
                    self.out.truncate(self.out.len() - 2);
                    self.out.push(':');
                }
            }
        }
        self.before = Before::Nothing;
        Ok(())
    }

    /// An escape, in a bracket expression or not.
    fn escape(&mut self, in_class: bool) -> Result<()> {
        let c = self.peek(1).ok_or_else(bad_escape)?;
        self.at += 2;
        self.before = Before::Atom;
        match c {
            'd' | 'D' | 's' | 'S' | 'w' | 'W' | 't' | 'n' | 'r' | 'f' => {
                self.out.extend(['\\', c]);
            }
            'v' => self.set(r"\n\x0B\x0C\r\x{85}\x{2028}\x{2029}", false, in_class),
            'V' => self.set(r"\n\x0B\x0C\r\x{85}\x{2028}\x{2029}", true, in_class),
            'h' => self.set(WHITE, false, in_class),
            'H' => self.set(WHITE, true, in_class),
            'a' => self.out.push_str(r"\x07"),
            'e' => self.out.push_str(r"\x1B"),
            'b' if in_class => self.out.push_str(r"\x08"),
            'b' | 'B' | 'A' | 'z' if !in_class => self.out.extend(['\\', c]),
            'Z' if !in_class => {
                self.end = true;
                self.out.push_str(r"\z");
            }
            'R' if !in_class => self.out.push_str(BREAK),
            'X' | 'G' if !in_class => return Err(refused(&format!("\\{c}"))),
            'N' => return Err(refused("a character by its name")),
            'k' if !in_class => return Err(refused("a back-reference")),
            '1'..='9' if !in_class => {
                let total = self
                    .chars
                    .iter()
                    .enumerate()
                    .filter(|(i, c)| {
                        **c == '('
                            && (*i == 0 || self.chars[i - 1] != '\\')
                            && self.chars.get(i + 1) != Some(&'?')
                    })
                    .count();
                if c as usize - '0' as usize > total.max(self.groups) {
                    return Err(raised(
                        3694,
                        "Invalid back-reference in regular expression.",
                    ));
                }
                return Err(refused("a back-reference"));
            }
            '0' => {
                let mut code = 0u32;
                let mut digits = 0;
                while let Some(d) = self.peek(0).and_then(|c| c.to_digit(8)) {
                    if digits == 3 || code * 8 + d > 0xFF {
                        break;
                    }
                    code = code * 8 + d;
                    digits += 1;
                    self.at += 1;
                }
                if digits == 0 {
                    return Err(bad_escape());
                }
                self.out.push_str(&format!("\\x{{{code:X}}}"));
            }
            'c' => {
                let c = self.peek(0).ok_or_else(bad_escape)?;
                self.at += 1;
                self.out.push_str(&format!("\\x{{{:X}}}", c as u32 & 0x1F));
            }
            'x' | 'u' | 'U' | 'p' | 'P' => self.out.extend(['\\', c]),
            'Q' => {
                while let Some(c) = self.peek(0) {
                    if c == '\\' && self.peek(1) == Some('E') {
                        self.at += 2;
                        break;
                    }
                    self.literal(c);
                    self.at += 1;
                }
            }
            // Any other is the character itself.
            c => self.literal(c),
        }
        // What follows a property is copied with its braces.
        if matches!(c, 'x' | 'p' | 'P') && self.peek(0) == Some('{') {
            loop {
                let c = self.peek(0).ok_or_else(bad_escape)?;
                self.out.push(c);
                self.at += 1;
                if c == '}' {
                    break;
                }
            }
        }
        Ok(())
    }

    fn literal(&mut self, c: char) {
        match c.is_ascii_punctuation() {
            true => self.out.push_str(&format!("\\x{:02X}", c as u32)),
            false => self.out.push(c),
        }
    }

    /// The characters `members` of a class, or all others, in brackets of
    /// their own.
    fn set(&mut self, members: &str, negated: bool, _in_class: bool) {
        self.out.push_str(if negated { "[^" } else { "[" });
        self.out.push_str(members);
        self.out.push(']');
    }

    /// A bracket expression, with those in it.
    fn class(&mut self) -> Result<()> {
        self.out.push('[');
        self.at += 1;
        if self.peek(0) == Some('^') {
            self.out.push('^');
            self.at += 1;
        }
        if self.peek(0) == Some(']') {
            self.out.push_str(r"\]");
            self.at += 1;
        }
        loop {
            match self.peek(0).ok_or_else(unclosed_class)? {
                ']' => {
                    self.out.push(']');
                    self.at += 1;
                    return Ok(());
                }
                '[' if self.peek(1) == Some(':') => self.posix()?,
                '[' => self.class()?,
                '\\' => self.escape(true)?,
                '~' => {
                    self.out.push_str(r"\~");
                    self.at += 1;
                }
                c if self.extended && c.is_whitespace() => self.at += 1,
                c => {
                    self.out.push(c);
                    self.at += 1;
                }
            }
        }
    }

    /// `[:alpha:]` and the like, which are Unicode's.
    fn posix(&mut self) -> Result<()> {
        let rest = &self.chars[self.at + 2..];
        let end = rest
            .windows(2)
            .position(|pair| pair == [':', ']'])
            .ok_or_else(unclosed_class)?;
        let name: String = rest[..end].iter().collect();
        let (negated, name) = match name.strip_prefix('^') {
            Some(name) => (true, name),
            None => (false, name.as_str()),
        };
        let members = match name.to_ascii_lowercase().as_str() {
            "alpha" => r"\p{Alphabetic}",
            "alnum" => r"\p{Alphabetic}\p{Nd}",
            "lower" => r"\p{Lowercase}",
            "upper" => r"\p{Uppercase}",
            "digit" => r"\p{Nd}",
            "xdigit" => r"\p{Nd}\p{Hex_Digit}",
            "space" => r"\s",
            "blank" => WHITE,
            "punct" => r"\p{P}",
            "cntrl" => r"\p{Cc}",
            "word" => r"\w",
            "ascii" => r"\x00-\x7F",
            "graph" => r"[^\s\p{Cc}\p{Cn}\p{Cs}]",
            "print" => r"[^\s\p{Cc}\p{Cn}\p{Cs}]\p{Zs}",
            _ => return Err(illegal()),
        };
        self.set(members, negated, true);
        self.at += end + 4;
        Ok(())
    }
}

impl Pattern {
    /// `s` without the line break at its end, where a `$` matches before it.
    fn before_break<'s>(&self, s: &'s str) -> Option<&'s str> {
        if !self.dollar {
            return None;
        }
        if self.unix_lines {
            return s.strip_suffix('\n');
        }
        s.strip_suffix("\r\n").or_else(|| {
            s.strip_suffix([
                '\n', '\u{B}', '\u{C}', '\r', '\u{85}', '\u{2028}', '\u{2029}',
            ])
        })
    }

    pub(crate) fn is_match(&self, s: &str) -> bool {
        self.regex.is_match(s)
            || self
                .before_break(s)
                .is_some_and(|short| self.regex.is_match(short))
    }

    /// The first match at the byte `at` or after, and the string it is in:
    /// `s`, or `s` without its last line break.
    fn find<'s>(&self, s: &'s str, at: usize) -> Option<(regex::Match<'s>, &'s str)> {
        let whole = self.regex.find_at(s, at);
        let short = self
            .before_break(s)
            .filter(|short| at <= short.len())
            .and_then(|short| Some((self.regex.find_at(short, at)?, short)));
        match (whole, short) {
            (Some(whole), Some((m, short))) if m.start() < whole.start() => Some((m, short)),
            (None, Some((m, short))) => Some((m, short)),
            (Some(whole), _) => Some((whole, s)),
            (None, None) => None,
        }
    }

    /// The matches from the byte `at` on, one after the other: after an empty
    /// one the search goes on a character later.
    fn matches<'p, 's: 'p>(
        &'p self,
        s: &'s str,
        at: usize,
    ) -> impl Iterator<Item = (regex::Match<'s>, &'s str)> + 'p {
        let mut next = Some(at);
        std::iter::from_fn(move || {
            let (found, within) = self.find(s, next?)?;
            next = match s[found.end()..].chars().next() {
                _ if !found.is_empty() => Some(found.end()),
                Some(c) => Some(found.end() + c.len_utf8()),
                None => None,
            };
            Some((found, within))
        })
    }
}

/// A binary string goes with no text (3995); a number, a date or a document
/// goes with either.
fn same_set(name: &str, text: &Value, other: &Value) -> Result<()> {
    let (a, b) = match (text, other) {
        (Value::Bytes(_), Value::Text(_)) => ("binary", "utf8mb4_0900_ai_ci"),
        (Value::Text(_), Value::Bytes(_)) => ("utf8mb4_0900_ai_ci", "binary"),
        _ => return Ok(()),
    };
    Err(Error::Raised(
        3995,
        format!("Character set '{a}' cannot be used in conjunction with '{b}' in call to {name}."),
    ))
}

/// `text [NOT] REGEXP pattern`.
pub(crate) fn like(text: &Value, pattern: &Value, collation: Collation) -> Result<Option<bool>> {
    same_set("regexp_like", text, pattern)?;
    let Some(pattern) = strfn::beside_text(pattern)? else {
        return Ok(None);
    };
    let pattern = compiled(&pattern, Flags::of(collation))?;
    let Some(text) = strfn::beside_text(text)? else {
        return Ok(None);
    };
    Ok(Some(pattern.is_match(&text)))
}

/// The `match_type` letters; the last of `c` and `i` counts.
fn match_type(name: &str, text: &str, mut flags: Flags) -> Result<Flags> {
    for c in text.chars() {
        match c {
            'c' => flags.ignore_case = false,
            'i' => flags.ignore_case = true,
            'm' => flags.multi_line = true,
            'n' => flags.dot_all = true,
            'u' => flags.unix_lines = true,
            _ => {
                return Err(Error::Raised(
                    1210,
                    format!("Incorrect arguments to {name}"),
                ))
            }
        }
    }
    Ok(flags)
}

/// `REGEXP_LIKE`, `REGEXP_INSTR`, `REGEXP_SUBSTR` and `REGEXP_REPLACE`.
pub(crate) fn eval(
    name: &str,
    a: &[Value],
    collation: &dyn Fn() -> Collation,
) -> Result<Option<Value>> {
    // Where the optional arguments are.
    let (position, occurrence, option, types) = match name {
        "regexp_like" => (None, None, None, 2),
        "regexp_instr" => (Some(2), Some(3), Some(4), 5),
        "regexp_substr" => (Some(2), Some(3), None, 4),
        "regexp_replace" => (Some(3), Some(4), None, 5),
        _ => return Ok(None),
    };
    same_set(name, &a[0], &a[1])?;
    if name == "regexp_replace" {
        same_set(name, &a[0], &a[2])?;
    }
    let string = |text: String| match (&a[0], &a[1]) {
        (Value::Bytes(_), _) | (_, Value::Bytes(_)) => Value::Bytes(text.into_bytes()),
        _ => Value::Text(text),
    };
    let mut flags = Flags::of(collation());
    if let Some(v) = a.get(types) {
        let Some(text) = strfn::beside_text(v)? else {
            return Ok(Some(Value::Null));
        };
        flags = match_type(name, &text, flags)?;
    }
    let Some(pattern) = strfn::beside_text(&a[1])? else {
        return Ok(Some(Value::Null));
    };
    let pattern = compiled(&pattern, flags)?;
    // The optional numbers; `None` for a NULL one.
    let number = |at: Option<usize>, default: i64| match at.and_then(|at| a.get(at)) {
        None => Some(default),
        Some(v) => {
            strfn::integer(v).map(|n| n.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
        }
    };
    let first = i64::from(name != "regexp_replace");
    let (Some(from), Some(which), Some(option)) = (
        number(position, 1),
        number(occurrence, first),
        number(option, 0),
    ) else {
        return Ok(Some(Value::Null));
    };
    if !(0..=1).contains(&option) {
        return Err(Error::Raised(
            1210,
            format!("Incorrect arguments to {name}: return_option must be 1 or 0."),
        ));
    }
    let Some(text) = strfn::beside_text(&a[0])? else {
        return Ok(Some(Value::Null));
    };
    if name == "regexp_like" {
        return Ok(Some(Value::Bool(pattern.is_match(&text))));
    }
    if from < 1 && name != "regexp_instr" {
        return Err(Error::Raised(
            1583,
            format!("Incorrect parameters in the call to native function '{name}'"),
        ));
    }
    let start = start_of(&text, from, name != "regexp_instr")?;
    let nth = usize::try_from(which.max(1) - 1).unwrap_or(usize::MAX);
    Ok(Some(match name {
        "regexp_instr" => match pattern.matches(&text, start).nth(nth) {
            Some((found, _)) => {
                let at = if option == 1 {
                    found.end()
                } else {
                    found.start()
                };
                Value::Int(text[..at].chars().count() as i64 + 1)
            }
            None => Value::Int(0),
        },
        "regexp_substr" => match pattern.matches(&text, start).nth(nth) {
            Some((found, _)) => string(found.as_str().to_string()),
            None => Value::Null,
        },
        _ => {
            let Some(with) = strfn::beside_text(&a[2])? else {
                return Ok(Some(Value::Null));
            };
            let only = (which != 0).then_some(nth);
            string(replaced(&pattern, &text, start, only, &with)?)
        }
    }))
}

/// The byte the character `from` (from 1) of `s` starts at. The position
/// after the last one is one to search from, for REGEXP_INSTR only in an
/// empty string.
fn start_of(s: &str, from: i64, past_end: bool) -> Result<usize> {
    if from == 1 {
        return Ok(0);
    }
    let from = usize::try_from(from.saturating_sub(1)).map_err(|_| out_of_bounds())?;
    let mut starts = s.char_indices().map(|(at, _)| at);
    match starts.nth(from) {
        Some(at) => Ok(at),
        None if past_end && s.chars().count() == from => Ok(s.len()),
        None => Err(out_of_bounds()),
    }
}

/// `s` with its matches from `start` on, or only the one numbered `only`,
/// replaced by `with`.
fn replaced(
    pattern: &Pattern,
    s: &str,
    start: usize,
    only: Option<usize>,
    with: &str,
) -> Result<String> {
    let mut out = String::with_capacity(s.len());
    let mut done = 0;
    let mut parts = None;
    for (i, (found, within)) in pattern.matches(s, start).enumerate() {
        if only.is_some_and(|only| i < only) {
            continue;
        }
        let parts = match &parts {
            Some(parts) => parts,
            None => parts.insert(replacement(with, &pattern.regex)?),
        };
        out.push_str(&s[done..found.start()]);
        match parts.as_slice() {
            [] => {}
            [Part::Text(text)] => out.push_str(text),
            parts => {
                let groups = pattern.regex.captures_at(within, found.start());
                for part in parts {
                    match part {
                        Part::Text(text) => out.push_str(text),
                        Part::Group(n) => {
                            let group = groups.as_ref().and_then(|g| g.get(*n));
                            out.push_str(group.map_or("", |m| m.as_str()));
                        }
                    }
                }
            }
        }
        done = found.end();
        if only.is_some() {
            break;
        }
    }
    out.push_str(&s[done..]);
    Ok(out)
}

enum Part {
    Text(String),
    Group(usize),
}

/// The replacement `with`: `$1` and `${name}` are groups, the number being as
/// many digits as make one there is, and a backslash makes what follows it
/// plain.
fn replacement(with: &str, regex: &Regex) -> Result<Vec<Part>> {
    let bad_name = || raised(3887, "A capture group has an invalid name.");
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut chars = with.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => text.extend(chars.next()),
            '$' => {
                let group = match chars.peek() {
                    Some('{') => {
                        chars.next();
                        let name: String = chars.by_ref().take_while(|c| *c != '}').collect();
                        regex
                            .capture_names()
                            .position(|n| n == Some(name.as_str()))
                            .ok_or_else(bad_name)?
                    }
                    Some(c) if c.is_ascii_digit() => {
                        let mut group = 0;
                        let mut first = true;
                        while let Some(d) = chars.peek().and_then(|c| c.to_digit(10)) {
                            let next = group * 10 + d as usize;
                            if next >= regex.captures_len() {
                                if first {
                                    return Err(out_of_bounds());
                                }
                                break;
                            }
                            (group, first) = (next, false);
                            chars.next();
                        }
                        group
                    }
                    _ => return Err(bad_name()),
                };
                if !text.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut text)));
                }
                parts.push(Part::Group(group));
            }
            c => text.push(c),
        }
    }
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
    Ok(parts)
}
