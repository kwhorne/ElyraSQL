//! The `WINDOW` clause and `OVER (...)` as MySQL reads them, before any row is
//! read: what a named window inherits, what a frame may say, and where a
//! window function may stand. The windows themselves are computed in
//! `exec::windows`.

use elyra_core::{Error, Result};
use sqlparser::ast::{
    DuplicateTreatment, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentClause,
    FunctionArguments, GroupByExpr, Ident, NamedWindowDefinition, NamedWindowExpr, NullTreatment,
    OrderByExpr, Query, Select, SelectItem, Statement, Value as SqlValue, Visit, VisitMut, Visitor,
    VisitorMut, WindowFrame, WindowFrameBound, WindowFrameUnits, WindowSpec, WindowType,
};
use std::ops::ControlFlow;

/// What MySQL calls a window written in `OVER (...)`.
pub(crate) const UNNAMED: &str = "<unnamed window>";

/// The lower-cased name of `f`, without a schema.
pub(crate) fn function_name(f: &Function) -> String {
    f.name
        .0
        .last()
        .map(|name| name.value.to_ascii_lowercase())
        .unwrap_or_default()
}

/// MySQL 3593: a window function where none may stand.
pub(crate) fn misplaced(name: &str) -> Error {
    Error::Raised(
        3593,
        format!("You cannot use the window function '{name}' in this context.'"),
    )
}

/// MySQL 1235, its text.
fn not_yet(what: &str) -> Error {
    Error::Raised(
        1235,
        format!("This version of MySQL doesn't yet support '{what}'"),
    )
}

/// MySQL 1210 for a window function's argument that is no count.
pub(crate) fn incorrect_arguments(function: &str) -> Error {
    Error::Raised(1210, format!("Incorrect arguments to {function}"))
}

/// MySQL 3586: a frame's bound that is no distance.
pub(crate) fn frame_bound_error(window: &str) -> Error {
    Error::Raised(
        3586,
        format!("Window '{window}': frame start or end is negative, NULL or of non-integral type"),
    )
}

/// MySQL 3587: a `RANGE` distance without one number or time to measure from.
pub(crate) fn range_order_error(window: &str) -> Error {
    Error::Raised(
        3587,
        format!(
            "Window '{window}' with RANGE N PRECEDING/FOLLOWING frame requires exactly one \
             ORDER BY expression, of numeric or temporal type"
        ),
    )
}

/// MySQL 3588: a number as the distance between two dates.
pub(crate) fn range_temporal_error(window: &str) -> Error {
    Error::Raised(
        3588,
        format!(
            "Window '{window}' with RANGE frame has ORDER BY expression of datetime type. \
             Only INTERVAL bound value allowed."
        ),
    )
}

/// MySQL 3589: an interval as the distance between two numbers.
pub(crate) fn range_numeric_error(window: &str) -> Error {
    Error::Raised(
        3589,
        format!(
            "Window '{window}' with RANGE frame has ORDER BY expression of numeric type, \
             INTERVAL bound value not allowed."
        ),
    )
}

/// Whether `expr` is a window function's call.
pub(crate) fn is_window(expr: &Expr) -> bool {
    matches!(expr, Expr::Function(f) if f.over.is_some())
}

/// The window function calls of `expr`, outside its subqueries, outermost
/// only (MySQL takes none inside another).
pub(crate) fn for_each_window(expr: &Expr, with: &mut dyn FnMut(&Expr, &Function)) {
    struct Walk<'a> {
        with: &'a mut dyn FnMut(&Expr, &Function),
        queries: usize,
        windows: usize,
    }
    impl Visitor for Walk<'_> {
        type Break = ();

        fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.queries += 1;
            ControlFlow::Continue(())
        }

        fn post_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.queries -= 1;
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if self.queries > 0 {
                return ControlFlow::Continue(());
            }
            if let Expr::Function(f) = expr {
                if f.over.is_some() {
                    if self.windows == 0 {
                        (self.with)(expr, f);
                    }
                    self.windows += 1;
                }
            }
            ControlFlow::Continue(())
        }

        fn post_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if self.queries == 0 && is_window(expr) {
                self.windows -= 1;
            }
            ControlFlow::Continue(())
        }
    }
    let _ = Visit::visit(
        expr,
        &mut Walk {
            with,
            queries: 0,
            windows: 0,
        },
    );
}

/// Whether `expr` has a window function outside its subqueries.
pub(crate) fn has_window(expr: &Expr) -> bool {
    let mut found = false;
    for_each_window(expr, &mut |_, _| found = true);
    found
}

/// The name of the first window function of `expr` outside its subqueries.
fn first_window(expr: &Expr) -> Option<String> {
    let mut found = None;
    for_each_window(expr, &mut |_, f| {
        found.get_or_insert_with(|| function_name(f));
    });
    found
}

/// The windows a `WINDOW` clause defines, in its order.
struct NamedWindows<'a>(&'a [NamedWindowDefinition]);

impl<'a> NamedWindows<'a> {
    fn find(&self, name: &Ident) -> Result<&'a NamedWindowDefinition> {
        self.0
            .iter()
            .find(|NamedWindowDefinition(defined, _)| {
                defined.value.eq_ignore_ascii_case(&name.value)
            })
            .ok_or_else(|| {
                Error::Raised(
                    3579,
                    format!("Window name '{}' is not defined.", name.value),
                )
            })
    }

    /// The window `name` defines, what it inherits put in.
    fn named(&self, name: &Ident, depth: usize) -> Result<WindowSpec> {
        let NamedWindowDefinition(own, window) = self.find(name)?;
        // A chain longer than the clause names a window twice.
        if depth >= self.0.len() {
            return Err(Error::Raised(
                3580,
                "There is a circularity in the window dependency graph.".into(),
            ));
        }
        match window {
            NamedWindowExpr::WindowSpec(spec) => self.inherit(spec, &own.value, depth + 1),
            NamedWindowExpr::NamedWindow(other) => self.named(other, depth + 1),
        }
    }

    /// `spec`, the window called `own`, with the partitioning and order of
    /// the window it names put in. The frame is its own.
    fn inherit(&self, spec: &WindowSpec, own: &str, depth: usize) -> Result<WindowSpec> {
        let Some(base_name) = &spec.window_name else {
            return Ok(spec.clone());
        };
        let base = self.named(base_name, depth)?;
        if base.window_frame.is_some() {
            return Err(Error::Raised(
                3582,
                format!(
                    "Window '{}' has a frame definition, so cannot be referenced by another \
                     window.",
                    base_name.value
                ),
            ));
        }
        if !spec.partition_by.is_empty() {
            return Err(Error::Raised(
                3581,
                "A window which depends on another cannot define partitioning.".into(),
            ));
        }
        if !spec.order_by.is_empty() && !base.order_by.is_empty() {
            return Err(Error::Raised(
                3583,
                format!(
                    "Window '{own}' cannot inherit '{}' since both contain an ORDER BY clause.",
                    base_name.value
                ),
            ));
        }
        Ok(WindowSpec {
            window_name: None,
            partition_by: base.partition_by,
            order_by: if spec.order_by.is_empty() {
                base.order_by
            } else {
                spec.order_by.clone()
            },
            window_frame: spec.window_frame.clone(),
        })
    }

    /// The window `over` is. A named one keeps its name in `window_name`:
    /// it is what MySQL's errors call it, and its place in the clause is
    /// when MySQL sorts for it.
    fn over(&self, over: &WindowType) -> Result<WindowSpec> {
        match over {
            WindowType::NamedWindow(name) => Ok(WindowSpec {
                window_name: Some(self.find(name)?.0.clone()),
                ..self.named(name, 0)?
            }),
            WindowType::WindowSpec(spec) => self.inherit(spec, UNNAMED, 0),
        }
    }
}

/// `expr` with every window of it a specification of its own (see
/// [`NamedWindows::over`]).
fn inline_windows(expr: &mut Expr, named: &NamedWindows<'_>) -> Result<()> {
    struct Inline<'a, 'b> {
        named: &'a NamedWindows<'b>,
        queries: usize,
        error: Option<Error>,
    }
    impl VisitorMut for Inline<'_, '_> {
        type Break = ();

        fn pre_visit_query(&mut self, _: &mut Query) -> ControlFlow<()> {
            self.queries += 1;
            ControlFlow::Continue(())
        }

        fn post_visit_query(&mut self, _: &mut Query) -> ControlFlow<()> {
            self.queries -= 1;
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if self.queries > 0 {
                return ControlFlow::Continue(());
            }
            if let Expr::Function(Function {
                over: Some(over), ..
            }) = expr
            {
                match self.named.over(over) {
                    Ok(spec) => *over = WindowType::WindowSpec(spec),
                    Err(error) => {
                        self.error = Some(error);
                        return ControlFlow::Break(());
                    }
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut inline = Inline {
        named,
        queries: 0,
        error: None,
    };
    let _ = VisitMut::visit(expr, &mut inline);
    inline.error.map_or(Ok(()), Err)
}

/// `select` and the expressions of its `ORDER BY` with every window of them
/// a specification of its own. An item without an alias keeps the name it is
/// written with (`SUM(v) OVER w`). To be done once: `window_name` then says
/// what the window is called, not what it inherits.
pub(crate) fn inline_named_windows<'e>(
    select: &Select,
    order: impl IntoIterator<Item = &'e mut Expr>,
) -> Result<Select> {
    let named = NamedWindows(&select.named_window);
    let mut out = select.clone();
    for item in &mut out.projection {
        match item {
            SelectItem::UnnamedExpr(expr) if has_window(expr) => {
                let alias = Ident::new(expr.to_string());
                inline_windows(expr, &named)?;
                *item = SelectItem::ExprWithAlias {
                    expr: expr.clone(),
                    alias,
                };
            }
            SelectItem::ExprWithAlias { expr, .. } => inline_windows(expr, &named)?,
            _ => {}
        }
    }
    for expr in order {
        inline_windows(expr, &named)?;
    }
    Ok(out)
}

/// A frame's two bounds, the end as written or the current row.
pub(crate) fn frame_bounds(frame: &WindowFrame) -> (&WindowFrameBound, &WindowFrameBound) {
    (
        &frame.start_bound,
        frame
            .end_bound
            .as_ref()
            .unwrap_or(&WindowFrameBound::CurrentRow),
    )
}

/// The distance a frame's bound is written with.
pub(crate) fn bound_distance(bound: &WindowFrameBound) -> Option<&Expr> {
    match bound {
        WindowFrameBound::Preceding(Some(expr)) | WindowFrameBound::Following(Some(expr)) => {
            Some(expr)
        }
        _ => None,
    }
}

/// What a window's frame may not say whatever the rows are.
fn check_frame(spec: &WindowSpec, window: &str) -> Result<()> {
    use WindowFrameBound::{CurrentRow, Following, Preceding};
    let Some(frame) = &spec.window_frame else {
        return Ok(());
    };
    let (start, end) = frame_bounds(frame);
    if matches!(start, Following(None)) {
        return Err(Error::Raised(
            3584,
            format!("Window '{window}': frame start cannot be UNBOUNDED FOLLOWING."),
        ));
    }
    if matches!(end, Preceding(None)) {
        return Err(Error::Raised(
            3585,
            format!("Window '{window}': frame end cannot be UNBOUNDED PRECEDING."),
        ));
    }
    // A frame that ends on the other side of the current row than it starts.
    let backwards = matches!(
        (start, end),
        (CurrentRow | Following(Some(_)), Preceding(Some(_))) | (Following(Some(_)), CurrentRow)
    );
    if backwards {
        return Err(frame_bound_error(window));
    }
    let mut distances = [start, end].into_iter().filter_map(bound_distance);
    // `GROUPS`, which MySQL refuses (1235), counts as `ROWS` does.
    if !matches!(frame.units, WindowFrameUnits::Range) {
        if distances.any(|distance| matches!(distance, Expr::Interval(_))) {
            return Err(Error::Raised(
                3596,
                format!("Window '{window}': INTERVAL can only be used with RANGE frames."),
            ));
        }
    } else if distances.next().is_some() && spec.order_by.len() != 1 {
        return Err(range_order_error(window));
    }
    Ok(())
}

/// What a window may not be: its frame, and a window function inside its
/// `PARTITION BY` or `ORDER BY` (MySQL 3595).
fn check_spec(spec: &WindowSpec, window: &str) -> Result<()> {
    let nested = spec
        .partition_by
        .iter()
        .chain(spec.order_by.iter().map(|order| &order.expr))
        .any(has_window);
    if nested {
        return Err(Error::Raised(
            3595,
            format!("You cannot nest a window function in the specification of window '{window}'."),
        ));
    }
    check_frame(spec, window)
}

/// A function's arguments that are expressions.
pub(crate) fn arguments(f: &Function) -> Vec<&Expr> {
    match &f.args {
        FunctionArguments::List(list) => list
            .args
            .iter()
            .filter_map(|arg| match arg {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(expr))
                | FunctionArg::Named {
                    arg: FunctionArgExpr::Expr(expr),
                    ..
                } => Some(expr),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// How a call of a window function treats NULL rows, inside its parentheses
/// or after them.
fn null_treatment(f: &Function) -> Option<NullTreatment> {
    if f.null_treatment.is_some() {
        return f.null_treatment;
    }
    let FunctionArguments::List(list) = &f.args else {
        return None;
    };
    list.clauses.iter().find_map(|clause| match clause {
        FunctionArgumentClause::IgnoreOrRespectNulls(treatment) => Some(*treatment),
        _ => None,
    })
}

/// Whether `f`, called over a window, is asked for `DISTINCT` values.
fn is_distinct(f: &Function) -> bool {
    matches!(&f.args, FunctionArguments::List(list)
        if matches!(list.duplicate_treatment, Some(DuplicateTreatment::Distinct)))
}

/// One call over a window: what MySQL has no such function for.
pub(crate) fn check_call(f: &Function) -> Result<()> {
    let name = function_name(f);
    // `MIN` and `MAX` are the same over the distinct values.
    if is_distinct(f) && !matches!(name.as_str(), "min" | "max") {
        return Err(not_yet("<window function>(DISTINCT ..)"));
    }
    if name == "group_concat" {
        return Err(not_yet("group_concat as window function"));
    }
    if matches!(null_treatment(f), Some(NullTreatment::IgnoreNulls)) {
        return Err(not_yet("IGNORE NULLS"));
    }
    for argument in arguments(f) {
        refuse(argument)?;
    }
    Ok(())
}

/// The windows of one SELECT and of its query's `ORDER BY`: the `WINDOW`
/// clause, used or not, every `OVER`, and the clauses that take none.
pub(crate) fn check_select(select: &Select, order_by: &[OrderByExpr]) -> Result<()> {
    let named = NamedWindows(&select.named_window);
    for (at, NamedWindowDefinition(name, _)) in select.named_window.iter().enumerate() {
        if select.named_window[..at]
            .iter()
            .any(|NamedWindowDefinition(other, _)| other.value.eq_ignore_ascii_case(&name.value))
        {
            return Err(Error::Raised(
                3591,
                format!("Window '{}' is defined twice.", name.value),
            ));
        }
    }
    let mut failure = None;
    let mut check = |expr: &Expr| {
        for_each_window(expr, &mut |_, f| {
            if failure.is_some() {
                return;
            }
            let checked = check_call(f).and_then(|()| match &f.over {
                Some(over @ WindowType::WindowSpec(_)) => check_spec(&named.over(over)?, UNNAMED),
                Some(over) => named.over(over).map(|_| ()),
                None => Ok(()),
            });
            failure = checked.err();
        });
    };
    // The select list's names for window functions, which HAVING has not.
    let mut aliases: Vec<&str> = Vec::new();
    for item in &select.projection {
        match item {
            SelectItem::UnnamedExpr(expr) => check(expr),
            SelectItem::ExprWithAlias { expr, alias } => {
                check(expr);
                if select.having.is_some() && has_window(expr) {
                    aliases.push(&alias.value);
                }
            }
            _ => {}
        }
    }
    for order in order_by {
        check(&order.expr);
    }
    if let Some(error) = failure {
        return Err(error);
    }
    for NamedWindowDefinition(name, _) in &select.named_window {
        check_spec(&named.named(name, 0)?, &name.value)?;
    }
    if let Some(selection) = &select.selection {
        refuse(selection)?;
    }
    if let GroupByExpr::Expressions(exprs, _) = &select.group_by {
        exprs.iter().try_for_each(refuse)?;
    }
    if let Some(having) = &select.having {
        refuse(having)?;
        if !aliases.is_empty() {
            check_having_aliases(having, &aliases)?;
        }
    }
    Ok(())
}

/// `HAVING` runs before the windows: one of `aliases`, the select list's
/// names for window functions, is MySQL 3594 there.
fn check_having_aliases(having: &Expr, aliases: &[&str]) -> Result<()> {
    struct Find<'a> {
        aliases: &'a [&'a str],
        queries: usize,
        found: Option<String>,
    }
    impl Visitor for Find<'_> {
        type Break = ();

        fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.queries += 1;
            ControlFlow::Continue(())
        }

        fn post_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.queries -= 1;
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if let (0, Expr::Identifier(ident)) = (self.queries, expr) {
                if self
                    .aliases
                    .iter()
                    .any(|alias| alias.eq_ignore_ascii_case(&ident.value))
                {
                    self.found = Some(ident.value.clone());
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut find = Find {
        aliases,
        queries: 0,
        found: None,
    };
    let _ = Visit::visit(having, &mut find);
    match find.found {
        Some(alias) => Err(Error::Raised(
            3594,
            format!(
                "You cannot use the alias '{alias}' of an expression containing a window \
                 function in this context.'"
            ),
        )),
        None => Ok(()),
    }
}

/// `expr` stands where no window function may (`ON`, an `UPDATE`'s `SET`, an
/// aggregate's argument): MySQL 3593.
pub(crate) fn refuse(expr: &Expr) -> Result<()> {
    first_window(expr).map_or(Ok(()), |name| Err(misplaced(&name)))
}

/// What an argument that counts rows is to MySQL's grammar, which takes an
/// unsigned integer or a parameter. A user variable is one too; its value is
/// in the text by now.
enum Count {
    Taken,
    Value,
    Other,
}

fn count_of(expr: &Expr) -> Count {
    match expr {
        Expr::Value(SqlValue::Number(n, _))
            if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) =>
        {
            Count::Taken
        }
        Expr::Value(SqlValue::Placeholder(_)) => Count::Taken,
        Expr::Value(_) | Expr::UnaryOp { .. } => Count::Value,
        _ => Count::Other,
    }
}

fn near(what: &dyn std::fmt::Display) -> Error {
    Error::Parse(format!("near '{what}'"))
}

/// The grammar of a window function's arguments and of a frame's distances:
/// a syntax error in MySQL, which the parser takes. `pasted`: a parameter's
/// or a user variable's value may stand in the text, which is a value that
/// the function refuses (1210), not a word the grammar does.
pub(crate) fn check_grammar(statements: &[Statement], pasted: bool) -> Result<()> {
    struct Grammar {
        pasted: bool,
        error: Option<Error>,
    }
    impl Grammar {
        fn call(&self, f: &Function) -> Result<()> {
            let name = function_name(f);
            let written = match &f.args {
                FunctionArguments::List(list) => list.args.len(),
                _ => 0,
            };
            let arity = match name.as_str() {
                "row_number" | "rank" | "dense_rank" | "percent_rank" | "cume_dist" => 0..=0,
                "ntile" | "first_value" | "last_value" => 1..=1,
                "nth_value" => 2..=2,
                "lag" | "lead" => 1..=3,
                _ => return Ok(()),
            };
            if f.over.is_none() || !arity.contains(&written) {
                return Err(near(f));
            }
            let args = arguments(f);
            let count = match name.as_str() {
                "ntile" => args.first(),
                "lag" | "lead" => args.get(1),
                _ => None,
            };
            let Some(count) = count else {
                return Ok(());
            };
            match (count_of(count), count) {
                (Count::Taken, _) => Ok(()),
                (Count::Value, _) if self.pasted => Ok(()),
                (_, Expr::Identifier(name)) => Err(Error::UndeclaredVariable(name.value.clone())),
                _ => Err(near(count)),
            }
        }

        fn window(&self, spec: &WindowSpec) -> Result<()> {
            let Some(frame) = &spec.window_frame else {
                return Ok(());
            };
            let (start, end) = frame_bounds(frame);
            for distance in [start, end].into_iter().filter_map(bound_distance) {
                let taken = match distance {
                    // Any number, for `RANGE 0.5 PRECEDING`: `ROWS` refuses
                    // a fraction itself (3586).
                    Expr::Interval(_)
                    | Expr::Value(SqlValue::Number(..) | SqlValue::Placeholder(_)) => true,
                    Expr::Value(_) | Expr::UnaryOp { .. } => self.pasted,
                    _ => false,
                };
                if !taken {
                    return Err(near(distance));
                }
            }
            Ok(())
        }

        fn keep(&mut self, checked: Result<()>) -> ControlFlow<()> {
            match checked {
                Ok(()) => ControlFlow::Continue(()),
                Err(error) => {
                    self.error = Some(error);
                    ControlFlow::Break(())
                }
            }
        }
    }
    impl Visitor for Grammar {
        type Break = ();

        fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
            let sqlparser::ast::SetExpr::Select(select) = query.body.as_ref() else {
                return ControlFlow::Continue(());
            };
            for NamedWindowDefinition(_, window) in &select.named_window {
                let checked = match window {
                    NamedWindowExpr::WindowSpec(spec) => self.window(spec),
                    // `WINDOW a AS b` is another database's.
                    NamedWindowExpr::NamedWindow(name) => Err(near(name)),
                };
                self.keep(checked)?;
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            let Expr::Function(f) = expr else {
                return ControlFlow::Continue(());
            };
            let checked = self.call(f).and_then(|()| match &f.over {
                Some(WindowType::WindowSpec(spec)) => self.window(spec),
                _ => Ok(()),
            });
            self.keep(checked)
        }
    }
    let mut grammar = Grammar {
        pasted,
        error: None,
    };
    for statement in statements {
        if Visit::visit(statement, &mut grammar).is_break() {
            break;
        }
    }
    grammar.error.map_or(Ok(()), Err)
}
