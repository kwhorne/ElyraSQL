//! MySQL's typed temporal literals: `DATE 'str'`, `TIME 'str'` and
//! `TIMESTAMP 'str'`.
//!
//! sqlparser reads them as [`Expr::TypedString`], which the evaluator did not
//! know (1235). MySQL checks the string strictly when it parses the statement
//! -- `DATE '2024-02-30'` is 1525 even under `WHERE FALSE` -- and accepts more
//! than `CAST` does here: any punctuation between the parts (`2024/01/15`),
//! two-digit years (`24-01-15`), the digits-only forms (`20240115`,
//! `103000`), `TIME`'s day prefix (`'1 10:30'`), and a fraction rounded to
//! microseconds.
//!
//! [`rewrite`] runs on every parse and turns each valid literal into a `CAST`
//! of its normal form (`CAST('2024-01-15' AS DATE)`), so everything that knows
//! `CAST` -- comparisons with columns, key lookups, result types -- knows the
//! literal too. An invalid one is left as it is, and [`check`] reports it as
//! MySQL does before the statement runs; the evaluator reports one that
//! reaches it some other way through [`error`].

//!
//! ODBC writes the same values `{d 'str'}`, `{t 'str'}` and `{ts 'str'}`, and
//! a function call `{fn NOW()}`. In MySQL `{name x}` is `x`, whatever the name;
//! only a string after `d`, `t` or `ts` -- in lower case -- is a temporal
//! literal, and one that is no value of its type is the string, not an error.
//! [`parse_odbc`] reads it, and [`rewrite`] turns it into what it is.

use elyra_core::datetime::{civil_from_days, days_from_civil};
use elyra_core::{Error, Result};
use sqlparser::ast::{
    CastKind, DataType, DictionaryField, Expr, Ident, Query, SelectItem, SetExpr, Statement,
    TimezoneInfo, Value as SqlValue, Visit, VisitMut, Visitor, VisitorMut,
};
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::Token;
use std::ops::ControlFlow;

/// Which literal: MySQL names the value `DATE`, `TIME` or `DATETIME` in its
/// error text (a `TIMESTAMP` literal is a DATETIME).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Date,
    Time,
    DateTime,
}

impl Kind {
    fn of(data_type: &DataType) -> Option<Kind> {
        match data_type {
            DataType::Date => Some(Kind::Date),
            DataType::Time(None, TimezoneInfo::None) => Some(Kind::Time),
            DataType::Timestamp(None, TimezoneInfo::None) => Some(Kind::DateTime),
            _ => None,
        }
    }

    /// The type of an ODBC escape's string, by the escape's name.
    fn of_odbc(name: &str) -> Option<Kind> {
        match name {
            "d" => Some(Kind::Date),
            "t" => Some(Kind::Time),
            "ts" => Some(Kind::DateTime),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Date => "DATE",
            Kind::Time => "TIME",
            Kind::DateTime => "DATETIME",
        }
    }
}

/// Why a literal's string was not taken.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    /// Not a value of the type: MySQL's 1525.
    Invalid,
    /// A `TIMESTAMP` with a time zone offset (`'… 10:30:00+01:00'`). MySQL
    /// converts it to the session's time zone; that is not known when the
    /// statement is parsed, so it is refused rather than read wrongly.
    Offset,
}

/// The literal's normal form, as `CAST` reads it, and its fractional digits.
fn normalize(kind: Kind, text: &str) -> std::result::Result<(String, u8), Refusal> {
    let text = text.trim_matches(|c: char| c.is_ascii_whitespace());
    match kind {
        Kind::Date => {
            let (y, m, d) = date(text).ok_or(Refusal::Invalid)?;
            Ok((format!("{y:04}-{m:02}-{d:02}"), 0))
        }
        Kind::Time => {
            let (micros, digits) = time(text).ok_or(Refusal::Invalid)?;
            Ok((format_time(micros, digits), digits))
        }
        Kind::DateTime => {
            let (micros, digits) = datetime(text)?;
            Ok((format_datetime(micros, digits), digits))
        }
    }
}

/// `true` for MySQL's delimiters between a date's or a datetime's parts.
fn is_delimiter(c: char) -> bool {
    c.is_ascii_punctuation()
}

/// A year as written: two digits are 1970-2069, as in MySQL; other widths
/// are the year itself.
fn year(digits: &str) -> Option<i64> {
    let y: i64 = digits.parse().ok()?;
    Some(if digits.len() == 2 {
        if y < 70 {
            2000 + y
        } else {
            1900 + y
        }
    } else {
        y
    })
}

/// A real calendar day: no zero month or day, nothing past the month's end.
fn valid_date(y: i64, m: u32, d: u32) -> Option<(i64, u32, u32)> {
    if !(0..=9999).contains(&y) || !(1..=12).contains(&m) || d == 0 {
        return None;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    (d <= days[(m - 1) as usize]).then_some((y, m, d))
}

/// `YYYY-MM-DD` with any punctuation between the parts, or `YYYYMMDD` /
/// `YYMMDD`.
fn date(text: &str) -> Option<(i64, u32, u32)> {
    if text.is_empty() {
        return None;
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        let (y, rest) = match text.len() {
            8 => text.split_at(4),
            6 => text.split_at(2),
            _ => return None,
        };
        return valid_date(year(y)?, rest[..2].parse().ok()?, rest[2..].parse().ok()?);
    }
    if !text.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let parts: Vec<&str> = text.split(is_delimiter).filter(|p| !p.is_empty()).collect();
    if parts.len() != 3
        || parts.iter().any(|p| !p.bytes().all(|b| b.is_ascii_digit()))
        || text.ends_with(is_delimiter)
    {
        return None;
    }
    valid_date(
        year(parts[0])?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    )
}

/// A fraction's digits as microseconds, rounded half up past the sixth, as
/// MySQL does; `None` unless all digits. Also its digit count, at most 6.
fn fraction(digits: &str) -> Option<(i64, u8)> {
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut micros: i64 = 0;
    for (i, b) in digits.bytes().take(6).enumerate() {
        micros += i64::from(b - b'0') * 10i64.pow(5 - i as u32);
    }
    if digits.as_bytes().get(6).is_some_and(|b| *b >= b'5') {
        micros += 1;
    }
    Some((micros, digits.len().min(6) as u8))
}

const MAX_TIME_MICROS: i64 = (838 * 3600 + 59 * 60 + 59) * 1_000_000;

/// `[-][D ]H[:M[:S]][.frac]` with colons, or `[-]HHHMMSS[.frac]` digits
/// read from the right (`1030` is 00:10:30), as microseconds and the
/// fraction's digits.
fn time(text: &str) -> Option<(i64, u8)> {
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (
            true,
            rest.trim_start_matches(|c: char| c.is_ascii_whitespace()),
        ),
        None => (false, text),
    };
    let (whole, frac) = match text.split_once('.') {
        Some((w, f)) => (w, f),
        None => (text, ""),
    };
    let (frac, digits) = fraction(frac)?;
    let seconds = if whole.contains(':') || whole.contains(' ') {
        let (days, clock) = match whole.split_once(' ') {
            Some((d, c)) => (d.parse::<i64>().ok().filter(|_| is_digits(d))?, c),
            None => (0, whole),
        };
        let parts: Vec<&str> = clock.split(':').collect();
        if parts.len() > 3 || parts.iter().any(|p| !is_digits(p)) {
            return None;
        }
        let num = |i: usize| parts.get(i).map_or(Some(0), |p| p.parse::<i64>().ok());
        let (h, m, s) = (num(0)?, num(1)?, num(2)?);
        if m > 59 || s > 59 {
            return None;
        }
        days.checked_mul(24)?.checked_add(h)? * 3600 + m * 60 + s
    } else {
        if !is_digits(whole) || whole.len() > 7 {
            return None;
        }
        let n: i64 = whole.parse().ok()?;
        let (h, m, s) = (n / 10_000, n / 100 % 100, n % 100);
        if m > 59 || s > 59 {
            return None;
        }
        h * 3600 + m * 60 + s
    };
    let micros = seconds.checked_mul(1_000_000)?.checked_add(frac)?;
    if micros > MAX_TIME_MICROS {
        return None;
    }
    Some((if negative { -micros } else { micros }, digits))
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// A date, then a space (or several) or `T`, then `H[:M[:S]][.frac]` with
/// any punctuation between the clock's parts; or `YYYYMMDDHHMMSS[.frac]` /
/// `YYMMDDHHMMSS[.frac]`. A time of day is required.
fn datetime(text: &str) -> std::result::Result<(i64, u8), Refusal> {
    const INVALID: Refusal = Refusal::Invalid;
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let (whole, frac) = match text.split_once('.') {
        Some((w, f)) if all_digits(w) => (w, f),
        _ => (text, ""),
    };
    if !whole.is_empty() && all_digits(whole) {
        let date_len = match whole.len() {
            14 => 8,
            12 => 6,
            _ => return Err(INVALID),
        };
        let (d, clock) = whole.split_at(date_len);
        let (y, m, day) = date(d).ok_or(INVALID)?;
        let n = |i: usize| clock[i..i + 2].parse::<i64>().map_err(|_| INVALID);
        let (frac, digits) = fraction(frac).ok_or(INVALID)?;
        return instant(y, m, day, n(0)?, n(2)?, n(4)?, frac, digits);
    }
    let split = text.find([' ', 'T']).ok_or(INVALID)?;
    let (y, m, d) = date(&text[..split]).ok_or(INVALID)?;
    let clock = text[split + 1..].trim_start_matches(' ');
    // `+01:00` / `-05:00` at the end is an offset, not part of the clock.
    if clock.len() > 6 {
        let tail = &clock[clock.len() - 6..];
        let b = tail.as_bytes();
        if (b[0] == b'+' || b[0] == b'-')
            && b[3] == b':'
            && is_digits(&tail[1..3])
            && is_digits(&tail[4..])
        {
            return Err(Refusal::Offset);
        }
    }
    // H, M and S, split on any punctuation; a fourth part after `.` is the
    // fraction.
    let mut parts: Vec<&str> = Vec::new();
    let mut delims: Vec<char> = Vec::new();
    let mut start = 0;
    for (i, c) in clock.char_indices() {
        if is_delimiter(c) {
            parts.push(&clock[start..i]);
            delims.push(c);
            start = i + c.len_utf8();
        }
    }
    parts.push(&clock[start..]);
    let (frac, digits) = if parts.len() == 4 && delims[2] == '.' {
        let f = parts.pop().unwrap_or_default();
        fraction(f).ok_or(INVALID)?
    } else {
        (0, 0)
    };
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| !is_digits(p)) {
        return Err(INVALID);
    }
    let num = |i: usize| {
        parts
            .get(i)
            .map_or(Ok(0), |p| p.parse::<i64>().map_err(|_| INVALID))
    };
    instant(y, m, d, num(0)?, num(1)?, num(2)?, frac, digits)
}

#[allow(clippy::too_many_arguments)]
fn instant(
    y: i64,
    m: u32,
    d: u32,
    h: i64,
    mi: i64,
    s: i64,
    frac: i64,
    digits: u8,
) -> std::result::Result<(i64, u8), Refusal> {
    let (y, m, d) = valid_date(y, m, d).ok_or(Refusal::Invalid)?;
    if h > 23 || mi > 59 || s > 59 {
        return Err(Refusal::Invalid);
    }
    let day = days_from_civil(y, m, d);
    let micros = ((day * 86_400 + h * 3600 + mi * 60 + s) * 1_000_000) + frac;
    // Rounding the fraction can carry past the last representable instant.
    let (last_y, ..) = civil_from_days(micros.div_euclid(86_400_000_000));
    if last_y > 9999 {
        return Err(Refusal::Invalid);
    }
    Ok((micros, digits))
}

/// `[-]HH:MM:SS[.f…]`, the fraction at the literal's own digits.
fn format_time(micros: i64, digits: u8) -> String {
    let sign = if micros < 0 { "-" } else { "" };
    let micros = micros.unsigned_abs();
    let secs = micros / 1_000_000;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    format!(
        "{sign}{h:02}:{m:02}:{s:02}{}",
        fraction_text(micros % 1_000_000, digits)
    )
}

fn format_datetime(micros: i64, digits: u8) -> String {
    let secs = micros.div_euclid(1_000_000);
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let tod = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}{}",
        tod / 3600,
        tod / 60 % 60,
        tod % 60,
        fraction_text(micros.rem_euclid(1_000_000).unsigned_abs(), digits)
    )
}

fn fraction_text(micros: u64, digits: u8) -> String {
    if digits == 0 {
        // A fraction rounded up into the next second leaves no digits.
        return String::new();
    }
    let all = format!("{micros:06}");
    format!(".{}", &all[..usize::from(digits)])
}

/// `{name x}`, kept as a dictionary of one entry -- which no MySQL statement
/// has -- until [`rewrite`].
pub(crate) fn parse_odbc(parser: &mut Parser) -> Option<std::result::Result<Expr, ParserError>> {
    if parser.peek_token().token != Token::LBrace
        || !matches!(parser.peek_nth_token(1).token, Token::Word(_))
        || parser.peek_nth_token(2).token == Token::Colon
    {
        return None;
    }
    parser.next_token();
    Some((|| {
        let key = parser.parse_identifier(false)?;
        let value = Box::new(parser.parse_expr()?);
        parser.expect_token(&Token::RBrace)?;
        Ok(Expr::Dictionary(vec![DictionaryField { key, value }]))
    })())
}

/// The name and the value of an ODBC escape [`parse_odbc`] read.
fn odbc(expr: &Expr) -> Option<(&Ident, &Expr)> {
    match expr {
        Expr::Dictionary(fields) => match fields.as_slice() {
            [field] => Some((&field.key, &field.value)),
            _ => None,
        },
        _ => None,
    }
}

/// The `CAST` an ODBC escape's valid literal is, or why it is none.
fn odbc_literal(expr: &Expr) -> Option<std::result::Result<Expr, Refusal>> {
    let (name, value) = odbc(expr)?;
    let kind = Kind::of_odbc(&name.value)?;
    let (Expr::Value(SqlValue::SingleQuotedString(text))
    | Expr::Value(SqlValue::DoubleQuotedString(text))) = value
    else {
        return None;
    };
    Some(normalize(kind, text).map(|(normal, digits)| cast(kind, normal, digits)))
}

/// `expr`'s text as a column's name: an ODBC escape as it was written.
fn item_name(expr: &Expr) -> String {
    let mut named = crate::uservar::written(expr).unwrap_or_else(|| expr.clone());
    let _ = sqlparser::ast::visit_expressions_mut(&mut named, |e| {
        if let Some((name, value)) = odbc(e) {
            let written = format!("{{{name} {value}}}");
            *e = Expr::Identifier(Ident::new(written));
        }
        ControlFlow::<()>::Continue(())
    });
    named.to_string()
}

/// The `CAST` a valid literal becomes.
fn cast(kind: Kind, normal: String, digits: u8) -> Expr {
    let precision = (digits > 0).then_some(u64::from(digits));
    Expr::Cast {
        kind: CastKind::Cast,
        expr: Box::new(Expr::Value(SqlValue::SingleQuotedString(normal))),
        data_type: match kind {
            Kind::Date => DataType::Date,
            Kind::Time => DataType::Time(precision, TimezoneInfo::None),
            Kind::DateTime => DataType::Datetime(precision),
        },
        format: None,
    }
}

/// Turn each valid temporal literal in `statements` into a `CAST` of its
/// normal form. Invalid ones stay, for [`check`] to report. A select-list
/// item holding one keeps the name it was written with, as in MySQL
/// (`TIME '10:30:00.25'`, not `CAST('10:30:00.25' AS TIME(2))`).
pub(crate) fn rewrite(statements: &mut [Statement]) {
    struct Rewrite;
    impl VisitorMut for Rewrite {
        type Break = ();
        fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
            name_items(&mut query.body);
            ControlFlow::Continue(())
        }
        fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if let Expr::TypedString { data_type, value } = expr {
                if let Some(kind) = Kind::of(data_type) {
                    if let Ok((normal, digits)) = normalize(kind, value) {
                        *expr = cast(kind, normal, digits);
                    }
                }
                return ControlFlow::Continue(());
            }
            match odbc_literal(expr) {
                Some(Ok(literal)) => *expr = literal,
                // Its value depends on the session's time zone: left for
                // [`check`] to refuse, as the `TIMESTAMP` it is.
                Some(Err(Refusal::Offset)) => {
                    if let Some((
                        _,
                        Expr::Value(
                            SqlValue::SingleQuotedString(text) | SqlValue::DoubleQuotedString(text),
                        ),
                    )) = odbc(expr)
                    {
                        let value = text.clone();
                        *expr = Expr::TypedString {
                            data_type: DataType::Timestamp(None, TimezoneInfo::None),
                            value,
                        };
                    }
                }
                Some(Err(Refusal::Invalid)) | None => {
                    if let Expr::Dictionary(fields) = expr {
                        if fields.len() == 1 {
                            if let Some(field) = fields.pop() {
                                *expr = *field.value;
                            }
                        }
                    }
                }
            }
            ControlFlow::Continue(())
        }
    }
    for statement in statements {
        let _ = statement.visit(&mut Rewrite);
    }
}

/// Give each unnamed select-list item that holds a valid temporal literal, or
/// a comparison of rows ([`crate::rowcmp`]), its written text as its name,
/// before the literal or the comparison is rewritten.
fn name_items(body: &mut SetExpr) {
    match body {
        SetExpr::Select(select) => {
            for item in &mut select.projection {
                if let SelectItem::UnnamedExpr(expr) = item {
                    if has_literal(expr) {
                        let name = item_name(expr);
                        record_item_names(std::slice::from_ref(&name));
                        let expr = std::mem::replace(expr, Expr::Value(SqlValue::Null));
                        *item = SelectItem::ExprWithAlias {
                            expr,
                            alias: Ident::with_quote('`', name),
                        };
                    }
                }
            }
        }
        SetExpr::SetOperation { left, right, .. } => {
            name_items(left);
            name_items(right);
        }
        _ => {}
    }
}

/// Put the values of a planned statement into the names [`name_items`] gave
/// its select items. A statement planned from a shape (`SELECT DATE
/// '2024-01-01' + INTERVAL ?1 DAY`, see `plancache`) was named with its
/// placeholders, so the column was `DATE '2024-01-01' + INTERVAL ?1 DAY`;
/// `value(k)` is the text that `?k` stands for: the value as the query wrote
/// it, or `?` for a prepared statement's parameter, as MySQL names it. A
/// `?k` in a quoted part of the name, or after a letter or digit, is left.
/// Only the names `generated` lists are bound -- those [`name_items`] gave
/// while the plan was parsed (see [`recording_item_names`]) -- so an alias
/// the query wrote (`` AS `x ?1` ``) keeps its text.
pub(crate) fn bind_item_names(
    statements: &mut [Statement],
    generated: &[String],
    value: &dyn Fn(usize) -> Option<String>,
) {
    struct Bind<'a> {
        generated: &'a [String],
        value: &'a dyn Fn(usize) -> Option<String>,
    }
    impl VisitorMut for Bind<'_> {
        type Break = ();
        fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
            self.body(&mut query.body);
            ControlFlow::Continue(())
        }
    }
    impl Bind<'_> {
        fn body(&self, body: &mut SetExpr) {
            match body {
                SetExpr::Select(select) => {
                    for item in &mut select.projection {
                        if let SelectItem::ExprWithAlias { alias, .. } = item {
                            if alias.quote_style == Some('`')
                                && self.generated.contains(&alias.value)
                            {
                                let name = bind_name(&alias.value, self.value);
                                alias.value = crate::itemname::cut(&name).to_string();
                            }
                        }
                    }
                }
                SetExpr::SetOperation { left, right, .. } => {
                    self.body(left);
                    self.body(right);
                }
                _ => {}
            }
        }
    }
    if generated.is_empty() {
        return;
    }
    let mut bind = Bind { generated, value };
    for statement in statements {
        let _ = statement.visit(&mut bind);
    }
}

/// Put each parameter an interval moves (`? + INTERVAL 1 DAY`) in
/// parentheses, before a prepared statement's parameters are bound (see
/// [`crate::predicate::parenthesize_interval_parameter`]). A select item
/// that holds one is named as MySQL names it, with `?` for the parameter:
/// its text would show the parentheses and the bound value.
pub(crate) fn parenthesize_interval_parameters(statements: &mut [Statement]) {
    struct Name;
    impl VisitorMut for Name {
        type Break = ();
        fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
            name_parameter_items(&mut query.body);
            ControlFlow::Continue(())
        }
    }
    fn name_parameter_items(body: &mut SetExpr) {
        match body {
            SetExpr::Select(select) => {
                for item in &mut select.projection {
                    let SelectItem::UnnamedExpr(expr) = item else {
                        continue;
                    };
                    let mut wrapped = expr.clone();
                    let mut any = false;
                    let _ = sqlparser::ast::visit_expressions_mut(&mut wrapped, |e| {
                        any |= crate::predicate::parenthesize_interval_parameter(e);
                        ControlFlow::<()>::Continue(())
                    });
                    if any {
                        let name = bind_name(&expr.to_string(), &|_| Some("?".into()));
                        *item = SelectItem::ExprWithAlias {
                            expr: wrapped,
                            alias: Ident::with_quote('`', name),
                        };
                    }
                }
            }
            SetExpr::SetOperation { left, right, .. } => {
                name_parameter_items(left);
                name_parameter_items(right);
            }
            _ => {}
        }
    }
    for statement in statements.iter_mut() {
        let _ = statement.visit(&mut Name);
        let _ = sqlparser::ast::visit_expressions_mut(statement, |e| {
            crate::predicate::parenthesize_interval_parameter(e);
            ControlFlow::<()>::Continue(())
        });
    }
}

std::thread_local! {
    /// The names [`name_items`] gives while [`recording_item_names`] runs.
    static RECORDED: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Add `names`, given to select items, to what [`recording_item_names`]
/// returns, if they hold a placeholder.
pub(crate) fn record_item_names(names: &[String]) {
    RECORDED.with(|r| {
        if let Some(recorded) = r.borrow_mut().as_mut() {
            recorded.extend(names.iter().filter(|name| name.contains('?')).cloned());
        }
    });
}

/// Run `parse`, and return the names [`name_items`] gave select items
/// meanwhile that hold a placeholder: the ones [`bind_item_names`] binds.
pub(crate) fn recording_item_names<T>(parse: impl FnOnce() -> T) -> (T, Vec<String>) {
    let previous = RECORDED.with(|r| r.replace(Some(Vec::new())));
    let out = parse();
    let names = RECORDED.with(|r| r.replace(previous)).unwrap_or_default();
    (out, names)
}

/// `name` with each placeholder `?k` outside quotes replaced by `value(k)`.
pub(crate) fn bind_name(name: &str, value: &dyn Fn(usize) -> Option<String>) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len());
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) => {
                if c == '\\' && q != '`' && i + 1 < chars.len() {
                    out.push(c);
                    out.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                if c == q {
                    quote = None;
                }
            }
            None if matches!(c, '\'' | '"' | '`') => quote = Some(c),
            None if c == '?'
                && !(i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_')) =>
            {
                let digits: String = chars[i + 1..]
                    .iter()
                    .take_while(|d| d.is_ascii_digit())
                    .collect();
                if let Some(text) = digits.parse::<usize>().ok().and_then(value) {
                    out.push_str(&text);
                    i += 1 + digits.len();
                    continue;
                }
            }
            None => {}
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Whether `expr` holds a temporal literal [`rewrite`] will turn into a cast,
/// or a comparison of rows.
fn has_literal(expr: &Expr) -> bool {
    // `{d 'x'}` is `'x'`, and `{d ?}` is `?`, in name too.
    if let Some((_, Expr::Value(_))) = odbc(expr) {
        return matches!(odbc_literal(expr), Some(Ok(_)));
    }
    struct Find(bool);
    impl Visitor for Find {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if let Expr::TypedString { data_type, value } = expr {
                if Kind::of(data_type).is_some_and(|kind| normalize(kind, value).is_ok()) {
                    self.0 = true;
                    return ControlFlow::Break(());
                }
            }
            if odbc(expr).is_some() || crate::rowcmp::renames(expr) {
                self.0 = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut find = Find(false);
    let _ = expr.visit(&mut find);
    find.0
}

/// The error for a temporal literal [`rewrite`] left: 1525 for a string that
/// is not a value of its type, as MySQL reports it, or 1235 for a
/// `TIMESTAMP` with a time zone offset. `None` for any other typed string.
pub(crate) fn error(data_type: &DataType, value: &str) -> Option<Error> {
    let kind = Kind::of(data_type)?;
    Some(match normalize(kind, value) {
        Err(Refusal::Offset) => Error::Unsupported(
            "a TIMESTAMP literal with a time zone offset; convert it with CONVERT_TZ".into(),
        ),
        _ => Error::WrongValue(format!("Incorrect {} value: '{value}'", kind.name())),
    })
}

/// Report the first temporal literal [`rewrite`] left in `statements`. The
/// walk also finds whether there is anything for [`crate::rowcmp::lower`] to
/// do, which it answers: a large `INSERT` is not walked once more for it.
pub(crate) fn check(statements: &[Statement]) -> Result<bool> {
    struct Check(Option<Error>, bool);
    impl Visitor for Check {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if let Expr::TypedString { data_type, value } = expr {
                if let Some(e) = error(data_type, value) {
                    self.0 = Some(e);
                    return ControlFlow::Break(());
                }
            }
            self.1 |= crate::rowcmp::concerns(expr);
            ControlFlow::Continue(())
        }
    }
    let mut check = Check(None, false);
    for statement in statements {
        let _ = statement.visit(&mut check);
        if let Some(e) = check.0.take() {
            return Err(e);
        }
    }
    Ok(check.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(kind: Kind, s: &str) -> Option<String> {
        normalize(kind, s).ok().map(|(v, _)| v)
    }

    #[test]
    fn dates_as_mysql_reads_them() {
        for (s, want) in [
            ("2024-01-15", Some("2024-01-15")),
            ("2024-1-5", Some("2024-01-05")),
            ("20240115", Some("2024-01-15")),
            ("240115", Some("2024-01-15")),
            ("2024/01/15", Some("2024-01-15")),
            ("2024^01^15", Some("2024-01-15")),
            ("2024--01-15", Some("2024-01-15")),
            ("01:02:03", Some("2001-02-03")),
            ("99-01-15", Some("1999-01-15")),
            ("69-01-01", Some("2069-01-01")),
            ("999-01-01", Some("0999-01-01")),
            (" \t2024-01-15 ", Some("2024-01-15")),
            ("2024-02-29", Some("2024-02-29")),
            ("2023-02-29", None),
            ("2024-02-30", None),
            ("0000-00-00", None),
            ("2024-00-10", None),
            ("2024-01", None),
            ("2024-01-15-01", None),
            ("2024-01-15 10:00:00", None),
            ("2024-01-15.5", None),
            ("+2024-01-15", None),
            ("2024011", None),
            ("x", None),
            ("", None),
        ] {
            assert_eq!(n(Kind::Date, s).as_deref(), want, "{s}");
        }
    }

    #[test]
    fn times_as_mysql_reads_them() {
        for (s, want) in [
            ("10:30:00", Some("10:30:00")),
            ("10:30:00.25", Some("10:30:00.25")),
            ("25:00:00", Some("25:00:00")),
            ("838:59:59", Some("838:59:59")),
            ("-10:30:00", Some("-10:30:00")),
            ("-0:30:00", Some("-00:30:00")),
            ("- 10:30:00", Some("-10:30:00")),
            ("10:30", Some("10:30:00")),
            ("1:2", Some("01:02:00")),
            ("1030", Some("00:10:30")),
            ("103000", Some("10:30:00")),
            ("8385959", Some("838:59:59")),
            ("12", Some("00:00:12")),
            ("0.5", Some("00:00:00.5")),
            ("1 10", Some("34:00:00")),
            ("1 10:30", Some("34:30:00")),
            ("34 22:59:59", Some("838:59:59")),
            ("10:30:00.9999995", Some("10:30:01.000000")),
            ("10:30:00.", Some("10:30:00")),
            ("839:00:00", None),
            ("35 00:00:00", None),
            ("838:59:59.5", None),
            ("8395959", None),
            ("123456789", None),
            ("10:30:60", None),
            ("10:60:00", None),
            ("10-30-00", None),
            ("10.30.00", None),
            ("10:30:00x", None),
            ("2024-01-15 10:30:00", None),
            ("", None),
            ("x", None),
        ] {
            assert_eq!(n(Kind::Time, s).as_deref(), want, "{s}");
        }
    }

    #[test]
    fn timestamps_as_mysql_reads_them() {
        for (s, want) in [
            ("2024-01-15 10:30:00", Some("2024-01-15 10:30:00")),
            ("2024-01-15 10:30:00.5", Some("2024-01-15 10:30:00.5")),
            ("2024-01-15T10:30:00", Some("2024-01-15 10:30:00")),
            ("2024-01-15T10", Some("2024-01-15 10:00:00")),
            ("2024-01-15 10:30", Some("2024-01-15 10:30:00")),
            ("2024-01-15 10.30", Some("2024-01-15 10:30:00")),
            ("2024-01-15  10:30:00", Some("2024-01-15 10:30:00")),
            ("2024/01/15 10.30.00", Some("2024-01-15 10:30:00")),
            ("2024-01-15 1:2:3", Some("2024-01-15 01:02:03")),
            ("24-01-15 10:30", Some("2024-01-15 10:30:00")),
            ("20240115103000", Some("2024-01-15 10:30:00")),
            ("240115103000", Some("2024-01-15 10:30:00")),
            ("20240115103000.5", Some("2024-01-15 10:30:00.5")),
            ("2024-01-15 10:30:00.", Some("2024-01-15 10:30:00")),
            (
                "2024-01-15 10:30:00.1234567",
                Some("2024-01-15 10:30:00.123457"),
            ),
            (
                "2024-12-31 23:59:59.9999995",
                Some("2025-01-01 00:00:00.000000"),
            ),
            ("2024-01-15", None),
            ("2024-01-15 24:00:00", None),
            ("2024-02-30 10:00:00", None),
            ("2024-01-15 10:30:00:00", None),
            ("2024-01-15x10:30:00", None),
            ("2024-01-15 10:30:00Z", None),
            ("0000-00-00 00:00:00", None),
            ("x", None),
        ] {
            assert_eq!(n(Kind::DateTime, s).as_deref(), want, "{s}");
        }
        assert_eq!(
            normalize(Kind::DateTime, "2024-01-15 10:30:00+01:00"),
            Err(Refusal::Offset)
        );
    }
}
