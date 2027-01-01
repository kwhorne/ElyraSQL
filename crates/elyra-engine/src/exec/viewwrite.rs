//! INSERT, REPLACE, UPDATE and DELETE through a view, as in MySQL.
//!
//! The statement is rewritten into one on the base table under the view: the
//! view's columns become what they stand for, and its `WHERE` is added to the
//! statement's. The constraints, triggers, counts and messages are then those
//! of any write to that table. What the rewritten statement cannot say -- the
//! view's `CHECK OPTION`, that REPLACE deletes no row outside the view, that a
//! column without a default is missing from the view -- is a [`Rule`] the
//! write looks at.
//!
//! In the rewritten statement the base table goes by [`WRITTEN`], a name no
//! statement gives a table, so that nothing else in it is taken for one of
//! its columns. A column the view does not have is refused here: after the
//! rewrite it would be found.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use super::*;
use crate::definer::{Algorithm, CheckOption, ViewSecurity};
use crate::users;
use crate::{Engine, UpdateModifiers};
use elyra_core::Privilege;
use sqlparser::ast::{Query, SelectItem, Statement};

/// What the base table is called in a statement rewritten to write to it.
const WRITTEN: &str = "__elyra_written";

/// As many views inside each other as reading one allows.
const MAX_DEPTH: usize = 32;

/// A column of a view, or of the table under it.
#[derive(Clone)]
struct Column {
    name: String,
    /// What it stands for, in columns of [`WRITTEN`].
    expr: Expr,
}

impl Column {
    /// The base table's column it is, if it is one.
    fn plain(&self) -> Option<&Ident> {
        plain(&self.expr)
    }
}

fn plain(expr: &Expr) -> Option<&Ident> {
    match expr {
        Expr::Nested(inner) => plain(inner),
        Expr::Collate { expr, .. } => plain(expr),
        Expr::CompoundIdentifier(parts) => match parts.as_slice() {
            [table, column] if table.value == WRITTEN => Some(column),
            _ => None,
        },
        _ => None,
    }
}

/// One view on the way from the statement to the base table.
struct Layer {
    /// What the view reads: a table, or the next view.
    under: String,
    /// As whom; `None` for a view from before definers were recorded.
    security: Option<ViewSecurity>,
}

/// A view over one table that can be written through.
struct Open {
    def: TableDef,
    columns: Vec<Column>,
    /// The `WHERE` of this view and those under it.
    filter: Option<Expr>,
    /// What of them each view checks, from the outermost in.
    checks: Vec<(CheckOption, Option<Expr>)>,
    /// The view's own order, which a `LIMIT` of the statement follows.
    order_by: Vec<OrderByExpr>,
    layers: Vec<Layer>,
}

impl Open {
    /// MySQL's rule: the view's `WHERE` is checked when it has the option
    /// itself, or a view above it has it `CASCADED`.
    fn checked(&self) -> Option<Expr> {
        let mut cascaded = false;
        let mut all = None;
        for (option, filter) in &self.checks {
            cascaded |= *option == CheckOption::Cascaded;
            if cascaded || *option == CheckOption::Local {
                all = both(all, filter.clone());
            }
        }
        all
    }

    fn column(&self, name: &str) -> Option<&Column> {
        self.columns
            .iter()
            .find(|c| predicate::identifier_eq(&c.name, name))
    }
}

/// A view, as a write sees it.
enum Opened {
    Open(Box<Open>),
    /// Over several tables.
    Join,
    /// One MySQL does not update: 1288, 1471.
    Fixed,
}

fn both(left: Option<Expr>, right: Option<Expr>) -> Option<Expr> {
    use sqlparser::ast::BinaryOperator as Op;
    // Only where it is needed: the planner finds a key in plain conjuncts.
    let side = |expr: Expr| {
        let plain = match &expr {
            Expr::BinaryOp { op, .. } => matches!(
                op,
                Op::And | Op::Eq | Op::NotEq | Op::Lt | Op::LtEq | Op::Gt | Op::GtEq
            ),
            Expr::Nested(_) | Expr::InList { .. } | Expr::IsNull(_) | Expr::IsNotNull(_) => true,
            _ => false,
        };
        Box::new(match plain {
            true => expr,
            false => Expr::Nested(Box::new(expr)),
        })
    };
    match (left, right) {
        (Some(left), Some(right)) => Some(Expr::BinaryOp {
            left: side(left),
            op: Op::And,
            right: side(right),
        }),
        (left, right) => left.or(right),
    }
}

/// The SELECT of a view each of whose rows is one row of what it reads.
fn mergeable(query: &Query) -> Option<&Select> {
    let SetExpr::Select(select) = query.body.as_ref() else {
        return None;
    };
    let grouped = match &select.group_by {
        sqlparser::ast::GroupByExpr::Expressions(by, with) => !by.is_empty() || !with.is_empty(),
        sqlparser::ast::GroupByExpr::All(_) => true,
    };
    let merged = query.limit.is_none()
        && query.offset.is_none()
        && query.fetch.is_none()
        && query.limit_by.is_empty()
        && select.distinct.is_none()
        && select.top.is_none()
        && select.into.is_none()
        && select.having.is_none()
        && select.qualify.is_none()
        && select.named_window.is_empty()
        && !grouped
        && !select.from.is_empty()
        && !aggregate::projection_has_aggregate(&select.projection)
        && !projection_has_window(&select.projection);
    merged.then_some(select)
}

/// Whether a view of `query` is merged into the statement that uses it.
pub(super) fn is_merged(query: &Query) -> bool {
    mergeable(query).is_some()
}

/// The names of the relations the subqueries of `select` -- its FROM left
/// out -- read.
fn subquery_relations(query: &Query, select: &Select) -> Vec<String> {
    struct Names(Vec<String>);
    impl Visitor for Names {
        type Break = ();
        fn pre_visit_relation(&mut self, name: &ObjectName) -> ControlFlow<()> {
            self.0.extend(name.0.last().map(|name| name.value.clone()));
            ControlFlow::Continue(())
        }
    }
    let mut names = Names(Vec::new());
    let _ = select.projection.visit(&mut names);
    let _ = select.selection.visit(&mut names);
    let _ = query.order_by.visit(&mut names);
    names.0
}

/// Whether a subquery of the view reads `table`, itself or through a view.
async fn reads_in_subquery(
    db: &Session,
    query: &Query,
    select: &Select,
    table: &str,
) -> Result<bool> {
    let names = subquery_relations(query, select);
    if names.is_empty() {
        return Ok(false);
    }
    let under = crate::base_tables(db, &names).await?;
    let mut all = names.iter().chain(&under);
    Ok(all.any(|name| name.eq_ignore_ascii_case(table)))
}

/// The one relation a FROM reads, if it is a single plain name.
fn only_table(from: &[TableWithJoins]) -> Option<(&ObjectName, Option<&TableAlias>)> {
    let [TableWithJoins { relation, joins }] = from else {
        return None;
    };
    match relation {
        TableFactor::Table {
            name,
            alias,
            args: None,
            with_hints,
            version: None,
            partitions,
            json_path: None,
            ..
        } if joins.is_empty()
            && with_hints.is_empty()
            && partitions.is_empty()
            && alias.as_ref().is_none_or(|a| a.columns.is_empty())
            && information_schema_view(relation).is_none() =>
        {
            Some((name, alias.as_ref()))
        }
        _ => None,
    }
}

/// Whether `from` joins, and only by inner joins.
fn inner_join(from: &[TableWithJoins]) -> Option<bool> {
    let joined = from.len() > 1 || from.iter().any(|t| !t.joins.is_empty());
    let nested = |factor: &TableFactor| matches!(factor, TableFactor::NestedJoin { .. });
    let inner = from.iter().all(|t| {
        !nested(&t.relation)
            && t.joins.iter().all(|join| {
                !nested(&join.relation)
                    && matches!(
                        join.join_operator,
                        JoinOperator::Inner(_) | JoinOperator::CrossJoin
                    )
            })
    });
    joined.then_some(inner)
}

/// Resolve the view `view`, whose stored text is `sql`, down to its table.
/// `outer` is whom the view around it runs as, `depth` views down.
async fn open(
    db: &Session,
    view: &str,
    sql: &str,
    outer: Option<&str>,
    depth: usize,
) -> Result<Opened> {
    if depth >= MAX_DEPTH {
        return Err(Error::Query(format!(
            "view {view} nests more than {MAX_DEPTH} views deep"
        )));
    }
    let security = recorded_view_security(db, view).await?;
    let (algorithm, option) = security
        .as_ref()
        .map_or_else(Default::default, |s| (s.algorithm, s.check));
    let written = parse_view_query(db, sql)?;
    // A name its FROM reads may be one of its own CTEs, not a table.
    if written.with.is_some() || algorithm == Algorithm::Temptable {
        return Ok(Opened::Fixed);
    }
    let Some(source) = mergeable(&written) else {
        return Ok(Opened::Fixed);
    };
    match inner_join(&source.from) {
        Some(true) => return Ok(Opened::Join),
        Some(false) => return Ok(Opened::Fixed),
        None => {}
    }
    let Some((name, alias)) = only_table(&source.from) else {
        return Ok(Opened::Fixed);
    };
    let under = stored_table_ident(db, name)?;
    let invalid = || Error::ViewRights(format!("{}.{view}", db.database()));
    // As MySQL has it, a view reads the table it was made over, whatever
    // temporary table hides it now. Here the name finds the temporary one.
    if crate::session::is_temp_table_name(&under) {
        return Err(Error::Unsupported(format!(
            "writing through the view {view} while a temporary table hides its table"
        )));
    }
    let runs_as = match &security {
        Some(security) if !security.invoker => Some(security.definer.as_str()),
        _ => outer,
    };
    let called = alias.map_or_else(|| name.0.last().cloned(), |alias| Some(alias.name.clone()));
    let called = called.map_or_else(String::new, |name| name.value);

    let mut open = match catalog::load_view(db, &under).await? {
        Some(sql) => match Box::pin(self::open(db, &under, &sql, runs_as, depth + 1)).await? {
            Opened::Open(open) => open,
            other => return Ok(other),
        },
        None => {
            let def = match catalog::load(db, &under).await {
                Err(Error::Catalog(CatalogError::Missing, _)) => return Err(invalid()),
                def => def?,
            };
            let columns = def
                .schema
                .columns
                .iter()
                .map(|column| Column {
                    name: column.name.clone(),
                    expr: Expr::CompoundIdentifier(vec![
                        Ident::new(WRITTEN),
                        Ident::with_quote('`', column.name.clone()),
                    ]),
                })
                .collect();
            Box::new(Open {
                def,
                columns,
                filter: None,
                checks: Vec::new(),
                order_by: Vec::new(),
                layers: Vec::new(),
            })
        }
    };
    if reads_in_subquery(db, &written, source, &open.def.name).await? {
        return Ok(Opened::Fixed);
    }

    // The same query with whom it runs as written into it.
    let query = expanded_view(db, view, sql, outer, depth).await?;
    let Some(select) = mergeable(&query) else {
        return Ok(Opened::Fixed);
    };
    let relation = Names {
        called: &called,
        database: db.database(),
        open: &open,
        free: HashSet::new(),
        clause: "field list",
    };
    let broken = |error: Error| match error.mysql_code() {
        1054 => invalid(),
        _ => error,
    };
    let mut columns = Vec::new();
    for item in &select.projection {
        let (name, expr) = match item {
            SelectItem::ExprWithAlias { expr, alias } => (alias.value.clone(), expr),
            SelectItem::UnnamedExpr(expr) => {
                let name = ident_name(expr).map_or_else(|| expr.to_string(), str::to_string);
                (name, expr)
            }
            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => {
                columns.extend(open.columns.iter().cloned());
                continue;
            }
        };
        let mut expr = expr.clone();
        relation.put_into(db, &mut expr).await.map_err(broken)?;
        columns.push(Column { name, expr });
    }
    let mut filter = select.selection.clone();
    if let Some(filter) = &mut filter {
        relation.put_into(db, filter).await.map_err(broken)?;
    }
    let mut order_by = query.order_by.map(|by| by.exprs).unwrap_or_default();
    for by in &mut order_by {
        // A name of the select list comes first, and a number is a place in it.
        let listed = match &by.expr {
            Expr::Identifier(name) => columns
                .iter()
                .find(|c| predicate::identifier_eq(&c.name, &name.value)),
            Expr::Value(sqlparser::ast::Value::Number(n, _)) => n
                .parse::<usize>()
                .ok()
                .and_then(|n| columns.get(n.checked_sub(1)?)),
            _ => None,
        };
        match listed {
            Some(column) => by.expr = column.expr.clone(),
            None => relation.put_into(db, &mut by.expr).await.map_err(broken)?,
        }
    }
    if order_by.is_empty() {
        order_by = std::mem::take(&mut open.order_by);
    }
    open.columns = columns;
    open.order_by = order_by;
    open.checks.insert(0, (option, filter.clone()));
    open.filter = both(filter, open.filter.take());
    open.layers.insert(0, Layer { under, security });
    Ok(Opened::Open(open))
}

/// What MySQL's `information_schema.VIEWS.IS_UPDATABLE` says of a view's
/// query: whether any column of it is one of a table, with one row for one.
pub(super) async fn is_updatable(
    db: &Session,
    query: &Query,
    algorithm: Algorithm,
    depth: usize,
) -> Result<bool> {
    let Some(select) = mergeable(query).filter(|_| algorithm != Algorithm::Temptable) else {
        return Ok(false);
    };
    if depth >= MAX_DEPTH || inner_join(&select.from) == Some(false) {
        return Ok(false);
    }
    // The columns, by name, that are none of a table's.
    let mut computed: Vec<String> = Vec::new();
    for table in &select.from {
        for factor in
            std::iter::once(&table.relation).chain(table.joins.iter().map(|j| &j.relation))
        {
            match factor {
                TableFactor::Derived { subquery, .. } => {
                    if !Box::pin(is_updatable(db, subquery, Algorithm::Undefined, depth + 1))
                        .await?
                    {
                        return Ok(false);
                    }
                }
                TableFactor::Table { name, .. } if information_schema_view(factor).is_none() => {
                    let cte = query
                        .with
                        .iter()
                        .flat_map(|with| &with.cte_tables)
                        .find(|cte| {
                            name.0.len() == 1
                                && cte.alias.name.value.eq_ignore_ascii_case(&name.0[0].value)
                        });
                    if let Some(cte) = cte {
                        let undefined = Algorithm::Undefined;
                        if !Box::pin(is_updatable(db, &cte.query, undefined, depth + 1)).await? {
                            return Ok(false);
                        }
                        continue;
                    }
                    let table = stored_table_ident(db, name)?;
                    if let Some(sql) = catalog::load_view(db, &table).await? {
                        let inner = parse_view_query(db, &sql)?;
                        let algorithm = view_security(db, &table).await?.algorithm;
                        if !Box::pin(is_updatable(db, &inner, algorithm, depth + 1)).await? {
                            return Ok(false);
                        }
                        computed.extend(computed_columns(&inner));
                    } else if reads_in_subquery(db, query, select, &table).await? {
                        return Ok(false);
                    }
                }
                _ => return Ok(false),
            }
        }
    }
    Ok(select.projection.iter().any(|item| match item {
        SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => column_of(expr)
            .is_some_and(|name| !computed.iter().any(|c| predicate::identifier_eq(c, name))),
        _ => true,
    }))
}

/// The column `expr` is, whatever it is called and compared by.
fn column_of(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Nested(inner) => column_of(inner),
        Expr::Collate { expr, .. } => column_of(expr),
        other => ident_name(other),
    }
}

/// The columns of a view's query that are computed, by name.
fn computed_columns(query: &Query) -> Vec<String> {
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Vec::new();
    };
    let computed = select.projection.iter().filter_map(|item| match item {
        SelectItem::ExprWithAlias { expr, alias } if column_of(expr).is_none() => {
            Some(alias.value.clone())
        }
        SelectItem::UnnamedExpr(expr) if column_of(expr).is_none() => Some(expr.to_string()),
        _ => None,
    });
    computed.collect()
}

/// The names a part of a statement may use, and what those of the view
/// stand for.
struct Names<'a> {
    /// What the statement calls the view.
    called: &'a str,
    database: String,
    open: &'a Open,
    /// Names beside them: the row alias of an INSERT with its columns, and
    /// the tables of its SELECT.
    free: HashSet<String>,
    /// MySQL's name for where the names stand.
    clause: &'static str,
}

/// The names one query of a statement has of its own.
#[derive(Default)]
struct Scope {
    /// It is a CTE's, which sees nothing of the query it stands in.
    cte: bool,
    selects: Vec<ScopeSelect>,
}

#[derive(Default)]
struct ScopeSelect {
    relations: Vec<String>,
    /// `None` where they could not be told.
    columns: Option<HashSet<String>>,
    aliases: HashSet<String>,
}

/// Whether a query has a name.
#[derive(Clone, Copy, PartialEq)]
enum Has {
    Yes,
    No,
    /// A part of it may.
    Maybe,
}

impl Scope {
    fn has(&self, one: impl Fn(&ScopeSelect) -> Has) -> Has {
        let mut selects = self.selects.iter().map(one);
        let Some(first) = selects.next() else {
            return Has::No;
        };
        match selects.all(|has| has == first) {
            true => first,
            false => Has::Maybe,
        }
    }

    fn has_column(&self, name: &str) -> Has {
        self.has(|select| match &select.columns {
            Some(columns) if columns.contains(name) => Has::Yes,
            Some(_) if !select.aliases.contains(name) => Has::No,
            _ => Has::Maybe,
        })
    }

    fn has_relation(&self, name: &str) -> Has {
        self.has(|select| match select.relations.iter().any(|r| r == name) {
            true => Has::Yes,
            false => Has::No,
        })
    }
}

/// The FROM of a SELECT, and the names its select list gives.
type Branch = (Vec<TableWithJoins>, HashSet<String>);

/// The queries in `node`, in the order a visitor meets them.
async fn scopes_of<V: Visit>(db: &Session, node: &V) -> Vec<Scope> {
    #[derive(Default)]
    struct Queries {
        ctes: Vec<usize>,
        found: Vec<(bool, Vec<Branch>)>,
    }
    fn branches(body: &SetExpr, out: &mut Vec<Branch>) {
        match body {
            SetExpr::Select(select) => {
                let aliases = select.projection.iter().filter_map(|item| match item {
                    SelectItem::ExprWithAlias { alias, .. } => Some(alias.value.to_lowercase()),
                    _ => None,
                });
                out.push((select.from.clone(), aliases.collect()));
            }
            SetExpr::SetOperation { left, right, .. } => {
                branches(left, out);
                branches(right, out);
            }
            _ => {}
        }
    }
    impl Visitor for Queries {
        type Break = ();
        fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
            let ctes = query.with.iter().flat_map(|with| &with.cte_tables);
            self.ctes
                .extend(ctes.map(|cte| &*cte.query as *const Query as usize));
            let mut selects = Vec::new();
            branches(&query.body, &mut selects);
            let cte = self.ctes.contains(&(query as *const Query as usize));
            self.found.push((cte, selects));
            ControlFlow::Continue(())
        }
    }
    let mut queries = Queries::default();
    let _ = node.visit(&mut queries);
    let mut scopes = Vec::with_capacity(queries.found.len());
    for (cte, selects) in queries.found {
        let mut scope = Scope {
            cte,
            selects: Vec::new(),
        };
        for (from, aliases) in selects {
            let mut relations = Vec::new();
            for_each_relation(&from, &mut |factor| relations.extend(called(factor)));
            let columns = target_schema(db, &from).await.ok().map(|schema| {
                let names = schema.columns.iter().map(|c| column_name(c).to_lowercase());
                names.collect()
            });
            scope.selects.push(ScopeSelect {
                relations,
                columns,
                aliases,
            });
        }
        scopes.push(scope);
    }
    scopes
}

/// The name a relation of a FROM goes by.
fn called(factor: &TableFactor) -> Option<String> {
    let alias = match factor {
        TableFactor::Table { name, alias, .. } => {
            return match alias {
                Some(alias) => Some(alias.name.value.clone()),
                None => name.0.last().map(|name| name.value.clone()),
            }
        }
        TableFactor::Derived { alias, .. }
        | TableFactor::TableFunction { alias, .. }
        | TableFactor::Function { alias, .. }
        | TableFactor::JsonTable { alias, .. }
        | TableFactor::NestedJoin { alias, .. } => alias,
        _ => return None,
    };
    alias.as_ref().map(|alias| alias.name.value.clone())
}

impl Names<'_> {
    /// Replace each column of the view in `node` by what it stands for.
    async fn put_into<V: Visit + VisitMut>(&self, db: &Session, node: &mut V) -> Result<()> {
        let mut put = Put {
            names: self,
            scopes: Box::pin(scopes_of(db, &*node)).await,
            met: 0,
            stack: Vec::new(),
            unit: false,
            kept: false,
        };
        match VisitMut::visit(node, &mut put) {
            ControlFlow::Break(error) => Err(error),
            ControlFlow::Continue(()) => Ok(()),
        }
    }

    fn is_hidden(&self, name: &str) -> bool {
        let mut columns = self.open.def.schema.columns.iter();
        columns.any(|c| predicate::identifier_eq(&c.name, name))
    }

    fn unknown(&self, name: &[Ident]) -> Error {
        let name: Vec<&str> = name.iter().map(|part| part.value.as_str()).collect();
        Error::UnknownColumnIn(name.join("."), self.clause)
    }
}

enum Frame {
    /// A query, by its place among the scopes.
    Query(usize),
    Derived {
        lateral: bool,
    },
}

/// Puts what the columns of a view stand for into a part of a statement.
struct Put<'a> {
    names: &'a Names<'a>,
    scopes: Vec<Scope>,
    /// How many queries it has met.
    met: usize,
    stack: Vec<Frame>,
    /// The next name is the unit of `TIMESTAMPDIFF(unit, ...)`, no column.
    unit: bool,
    kept: bool,
}

impl Put<'_> {
    /// Whether a query around the name has it, from the innermost out. A
    /// derived table or a CTE does not see the query it stands in.
    fn inner(&self, has: impl Fn(&Scope) -> Has) -> Has {
        enum Next {
            Seen,
            Unseen,
            /// A lateral derived table sees a part of it.
            Partly,
        }
        let mut next = Next::Seen;
        for frame in self.stack.iter().rev() {
            match frame {
                Frame::Derived { lateral } => {
                    next = if *lateral { Next::Partly } else { Next::Unseen };
                }
                Frame::Query(at) => {
                    let scope = &self.scopes[*at];
                    let found = match next {
                        Next::Seen => has(scope),
                        Next::Unseen => Has::No,
                        Next::Partly if has(scope) == Has::No => Has::No,
                        Next::Partly => Has::Maybe,
                    };
                    if found != Has::No {
                        return found;
                    }
                    next = if scope.cte { Next::Unseen } else { Next::Seen };
                }
            }
        }
        Has::No
    }

    /// What `name` is to be replaced by, if it is the view's.
    fn replacement(&self, name: &[Ident]) -> Result<Option<Expr>> {
        let names = self.names;
        let unclear = || {
            let name = ObjectName(name.to_vec());
            Error::Unsupported(format!(
                "{name} in a subquery of a write to a view: name its table"
            ))
        };
        let Some((column, qualifier)) = name.split_last() else {
            return Ok(None);
        };
        let of_view = || names.open.column(&column.value);
        match qualifier.split_last() {
            None => {
                let relevant = of_view().is_some() || names.is_hidden(&column.value);
                if !relevant {
                    return Ok(None);
                }
                let lower = column.value.to_lowercase();
                match self.inner(|scope| scope.has_column(&lower)) {
                    Has::Yes => return Ok(None),
                    Has::Maybe => return Err(unclear()),
                    Has::No => {}
                }
                if names.free.contains(&column.value) {
                    return Ok(None);
                }
            }
            Some((table, database)) => {
                match self.inner(|scope| scope.has_relation(&table.value)) {
                    Has::Yes => return Ok(None),
                    Has::Maybe => return Err(unclear()),
                    Has::No => {}
                }
                let here = database.iter().all(|d| d.value == names.database);
                if table.value != names.called || !here {
                    return match names.free.contains(&table.value) {
                        true => Ok(None),
                        false => Err(names.unknown(name)),
                    };
                }
            }
        }
        let column = of_view().ok_or_else(|| names.unknown(name))?;
        Ok(Some(match &column.expr {
            expr @ Expr::CompoundIdentifier(_) => expr.clone(),
            expr => Expr::Nested(Box::new(expr.clone())),
        }))
    }
}

impl VisitorMut for Put<'_> {
    type Break = Error;

    fn pre_visit_query(&mut self, _: &mut Query) -> ControlFlow<Error> {
        self.stack.push(Frame::Query(self.met));
        self.met += 1;
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _: &mut Query) -> ControlFlow<Error> {
        self.stack.pop();
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, factor: &mut TableFactor) -> ControlFlow<Error> {
        if let TableFactor::Derived { lateral, .. } = factor {
            self.stack.push(Frame::Derived { lateral: *lateral });
        }
        ControlFlow::Continue(())
    }

    fn post_visit_table_factor(&mut self, factor: &mut TableFactor) -> ControlFlow<Error> {
        if matches!(factor, TableFactor::Derived { .. }) {
            self.stack.pop();
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<Error> {
        let unit = std::mem::take(&mut self.unit);
        match expr {
            Expr::Identifier(name) => {
                self.kept = unit
                    || name.value.starts_with('@')
                    || (self.stack.is_empty() && is_default_keyword(expr));
            }
            Expr::Function(call) => {
                self.unit = matches!(
                    function_name(call).as_str(),
                    "timestampdiff" | "timestampadd"
                );
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<Error> {
        let put = match expr {
            Expr::Identifier(_) if std::mem::take(&mut self.kept) => {
                return ControlFlow::Continue(())
            }
            Expr::Identifier(name) => self.replacement(std::slice::from_ref(name)),
            Expr::CompoundIdentifier(parts) => self.replacement(parts),
            // Its columns are names, not expressions.
            Expr::MatchAgainst { columns, .. } => {
                for column in columns {
                    match self.replacement(std::slice::from_ref(column)) {
                        Ok(None) => {}
                        Ok(Some(put)) => match plain(&put) {
                            Some(name) => *column = name.clone(),
                            None => {
                                return ControlFlow::Break(Error::Unsupported(
                                    "MATCH over a computed column of a view".into(),
                                ))
                            }
                        },
                        Err(error) => return ControlFlow::Break(error),
                    }
                }
                return ControlFlow::Continue(());
            }
            _ => return ControlFlow::Continue(()),
        };
        match put {
            Ok(Some(put)) => *expr = put,
            Ok(None) => {}
            Err(error) => return ControlFlow::Break(error),
        }
        ControlFlow::Continue(())
    }
}

/// `expr` over a row of the base table by itself: its columns by their bare
/// names. One named in a subquery has no row there: `what` is refused.
fn over_row(expr: &mut Expr, what: &str) -> Result<()> {
    struct Bare {
        queries: usize,
    }
    impl VisitorMut for Bare {
        type Break = ();
        fn pre_visit_query(&mut self, _: &mut Query) -> ControlFlow<()> {
            self.queries += 1;
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, _: &mut Query) -> ControlFlow<()> {
            self.queries -= 1;
            ControlFlow::Continue(())
        }
        fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if let Expr::CompoundIdentifier(parts) = expr {
                if parts[0].value == WRITTEN {
                    if self.queries > 0 {
                        return ControlFlow::Break(());
                    }
                    *expr = Expr::Identifier(parts.remove(1));
                }
            }
            ControlFlow::Continue(())
        }
    }
    match VisitMut::visit(expr, &mut Bare { queries: 0 }) {
        ControlFlow::Break(()) => Err(Error::Unsupported(format!(
            "{what} with a subquery that reads the row's columns"
        ))),
        ControlFlow::Continue(()) => Ok(()),
    }
}

/// What a write through a view holds to beside its statement.
#[derive(Debug)]
pub(crate) struct Rule {
    table: String,
    /// The view written to, as MySQL names it in its errors.
    view: String,
    /// The `CHECK OPTION`'s condition, of each row written.
    checked: Option<Expr>,
    /// The view's `WHERE`, of each row a REPLACE deletes.
    visible: Option<Expr>,
    /// The base table's columns the view does not have.
    hidden: Vec<String>,
    /// `checked` and `visible` with their subqueries answered, for the
    /// attempt at the statement that is running.
    ready: Mutex<(Option<Expr>, Option<Expr>)>,
}

tokio::task_local! {
    static RULE: Arc<Rule>;
}

/// Run `write` under `rule`.
pub(crate) async fn under<F: std::future::Future>(rule: Option<&Arc<Rule>>, write: F) -> F::Output {
    match rule {
        Some(rule) => RULE.scope(rule.clone(), write).await,
        None => write.await,
    }
}

/// The rule for writes to `table`. A trigger of the statement runs under it
/// too, and may not write the same table.
fn rule_of<T>(table: &str, read: impl FnOnce(&Rule) -> T) -> Option<T> {
    RULE.try_with(|rule| (rule.table == table).then(|| read(rule)))
        .ok()
        .flatten()
}

/// Answer the subqueries of the rule's conditions, in the transaction of the
/// statement about to run.
pub(crate) async fn prepare(db: &Session, vindex: &VectorRegistry) -> Result<()> {
    let Ok(rule) = RULE.try_with(Arc::clone) else {
        return Ok(());
    };
    let mut ready = (rule.checked.clone(), rule.visible.clone());
    for condition in [&mut ready.0, &mut ready.1].into_iter().flatten() {
        if expr_has_subquery(condition) {
            *condition = Box::pin(resolve_subqueries(db, vindex, condition.clone())).await?;
        }
    }
    *rule.ready.lock().unwrap_or_else(|e| e.into_inner()) = ready;
    Ok(())
}

/// The condition of the view's `CHECK OPTION` for rows written to `table`,
/// and the error of a row that fails it.
pub(super) fn checked(table: &str) -> Option<(Expr, String)> {
    rule_of(table, |rule| {
        let ready = rule.ready.lock().unwrap_or_else(|e| e.into_inner());
        let condition = ready.0.clone()?;
        Some((condition, format!("CHECK OPTION failed '{}'", rule.view)))
    })
    .flatten()
}

/// 3059 where a REPLACE through a view is to delete a row it does not show.
pub(super) fn refuse_hidden_rows(def: &TableDef, removed: &[(Vec<u8>, Vec<Value>)]) -> Result<()> {
    let visible = rule_of(&def.name, |rule| {
        let ready = rule.ready.lock().unwrap_or_else(|e| e.into_inner());
        ready.1.clone()
    });
    let Some(visible) = visible.flatten() else {
        return Ok(());
    };
    for (_, row) in removed {
        if !predicate::truthy(&predicate::eval_row(&visible, &def.schema, row)?) {
            return Err(Error::Raised(
                3059,
                "REPLACE cannot be executed as it requires deleting rows that are not in the view"
                    .into(),
            ));
        }
    }
    Ok(())
}

/// The error for the column at `at`, which an INSERT gives no value and which
/// has no default: 1364, or 1423 where the view written to does not have it.
pub(super) fn no_default(def: &TableDef, at: usize) -> Error {
    let name = &def.schema.columns[at].name;
    let hidden = rule_of(&def.name, |rule| {
        rule.hidden.contains(name).then(|| rule.view.clone())
    });
    match hidden.flatten() {
        Some(view) => Error::Raised(
            1423,
            format!("Field of view '{view}' underlying table doesn't have a default value"),
        ),
        None => Error::NoDefault(name.clone()),
    }
}

/// The view `stmt`, an INSERT, UPDATE or DELETE of one table, writes to, and
/// its text; `None` where it writes to a table or to several.
async fn target(db: &Session, stmt: &Statement) -> Result<Option<(String, String)>> {
    let name = match stmt {
        Statement::Insert(insert) => &insert.table_name,
        Statement::Update {
            table, from: None, ..
        } if table.joins.is_empty() => match &table.relation {
            TableFactor::Table { name, .. } => name,
            _ => return Ok(None),
        },
        Statement::Delete(delete) => match deleted_from(delete) {
            Some(TableFactor::Table { name, .. }) => name,
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    let Ok(name) = stored_table_ident(db, name) else {
        return Ok(None);
    };
    let sql = catalog::load_view(db, &name).await?;
    Ok(sql.map(|sql| (name, sql)))
}

/// The one table a DELETE reads, if it deletes from that: `DELETE FROM v`,
/// `DELETE x FROM v AS x`, `DELETE FROM x USING v AS x`.
fn deleted_from(delete: &Delete) -> Option<&TableFactor> {
    let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) = &delete.from;
    let one = |tables: &'_ [TableWithJoins]| tables.len() == 1 && tables[0].joins.is_empty();
    let read = delete.using.as_ref().unwrap_or(from);
    if !one(read) {
        return None;
    }
    let factor = &read[0].relation;
    let name = called(factor)?;
    let named = match &delete.using {
        Some(_) => one(from) && called(&from[0].relation).as_ref() == Some(&name),
        None => match delete.tables.as_slice() {
            [] => true,
            [table] => table.0.last().is_some_and(|table| table.value == name),
            _ => false,
        },
    };
    named.then_some(factor)
}

/// The base table as the rewritten statement names it.
fn written_table(def: &TableDef) -> TableWithJoins {
    TableWithJoins {
        relation: TableFactor::Table {
            name: ObjectName(vec![Ident::with_quote('`', def.name.clone())]),
            alias: Some(TableAlias {
                name: Ident::new(WRITTEN),
                columns: Vec::new(),
            }),
            args: None,
            with_hints: Vec::new(),
            version: None,
            with_ordinality: false,
            partitions: Vec::new(),
            json_path: None,
        },
        joins: Vec::new(),
    }
}

fn not_a_column(name: &str) -> Error {
    Error::Raised(1348, format!("Column '{name}' is not updatable"))
}

fn not_insertable(view: &str) -> Error {
    Error::Raised(
        1471,
        format!("The target table {view} of the INSERT is not insertable-into"),
    )
}

/// The base table's column each `column = value` assigns.
fn assign(names: &Names<'_>, assignments: &mut [Assignment]) -> Result<()> {
    for assignment in assignments {
        let AssignmentTarget::ColumnName(name) = &mut assignment.target else {
            return Err(Error::Unsupported(
                "tuple assignment is not supported".into(),
            ));
        };
        let unknown = || names.unknown(&name.0);
        let (column, qualifier) = name.0.split_last().ok_or_else(unknown)?;
        if let Some((table, database)) = qualifier.split_last() {
            if table.value != names.called || database.iter().any(|d| d.value != names.database) {
                return Err(unknown());
            }
        }
        let column = names.open.column(&column.value).ok_or_else(unknown)?;
        let base = column.plain().ok_or_else(|| not_a_column(&column.name))?;
        *name = ObjectName(vec![base.clone()]);
    }
    Ok(())
}

fn partition_selection() -> Error {
    Error::Unsupported("PARTITION (...) in a write to a view".into())
}

/// Rewrite an UPDATE of the view.
async fn update_view(
    db: &Session,
    view: &str,
    open: &Open,
    stmt: &mut Statement,
    modifiers: &mut Option<UpdateModifiers>,
    limit: Option<usize>,
) -> Result<()> {
    let Statement::Update {
        table,
        assignments,
        selection,
        ..
    } = stmt
    else {
        return Ok(());
    };
    if matches!(&table.relation, TableFactor::Table { partitions, .. } if !partitions.is_empty()) {
        return Err(partition_selection());
    }
    let called = called(&table.relation).unwrap_or_else(|| view.to_string());
    let mut names = Names {
        called: &called,
        database: db.database(),
        open,
        free: HashSet::new(),
        clause: "field list",
    };
    self::assign(&names, assignments)?;
    for assignment in assignments {
        names.put_into(db, &mut assignment.value).await?;
    }
    names.clause = "where clause";
    if let Some(selection) = selection {
        names.put_into(db, selection).await?;
    }
    *selection = both(open.filter.clone(), selection.take());
    names.clause = "order clause";
    let limited = limit.is_some() || modifiers.as_ref().is_some_and(|m| m.limit.is_some());
    match modifiers {
        Some(modifiers) if !modifiers.order_by.is_empty() => {
            for by in &mut modifiers.order_by {
                names.put_into(db, &mut by.expr).await?;
            }
        }
        // The rows a LIMIT takes are the view's first.
        modifiers if limited && !open.order_by.is_empty() => {
            modifiers
                .get_or_insert_with(|| UpdateModifiers {
                    base_sql: String::new(),
                    order_by: Vec::new(),
                    limit,
                })
                .order_by
                .clone_from(&open.order_by);
        }
        _ => {}
    }
    *table = written_table(&open.def);
    Ok(())
}

/// Rewrite a DELETE from the view.
async fn delete_view(
    db: &Session,
    view: &str,
    open: &Open,
    delete: &mut Delete,
    limit: Option<usize>,
) -> Result<()> {
    let factor = deleted_from(delete);
    if matches!(factor, Some(TableFactor::Table { partitions, .. }) if !partitions.is_empty()) {
        return Err(partition_selection());
    }
    let called = factor.and_then(called).unwrap_or_else(|| view.to_string());
    let mut names = Names {
        called: &called,
        database: db.database(),
        open,
        free: HashSet::new(),
        clause: "where clause",
    };
    if let Some(selection) = &mut delete.selection {
        names.put_into(db, selection).await?;
    }
    delete.selection = both(open.filter.clone(), delete.selection.take());
    names.clause = "order clause";
    for by in &mut delete.order_by {
        names.put_into(db, &mut by.expr).await?;
    }
    if delete.order_by.is_empty() && (limit.is_some() || delete.limit.is_some()) {
        delete.order_by.clone_from(&open.order_by);
    }
    delete.tables.clear();
    delete.using = None;
    delete.from = FromTable::WithFromKeyword(vec![written_table(&open.def)]);
    Ok(())
}

/// Rewrite an INSERT into the view or a REPLACE.
async fn insert_view(db: &Session, view: &str, open: &Open, insert: &mut Insert) -> Result<()> {
    if insert.partitioned.is_some() {
        return Err(partition_selection());
    }
    let called = match (&insert.table_alias, insert.table_name.0.last()) {
        (Some(name), _) | (None, Some(name)) => name.value.clone(),
        (None, None) => view.to_string(),
    };
    let mut names = Names {
        called: &called,
        database: db.database(),
        open,
        free: HashSet::new(),
        clause: "field list",
    };
    // The columns it gives values: 1348 for one that is computed comes before
    // 1471 for a view that has any such column, or one column twice.
    let mut given = Vec::new();
    if insert.columns.is_empty() {
        given.extend(open.columns.iter());
    }
    for name in &insert.columns {
        let unknown = || names.unknown(std::slice::from_ref(name));
        given.push(open.column(&name.value).ok_or_else(unknown)?);
    }
    let mut columns = Vec::with_capacity(given.len());
    for column in given {
        let base = column.plain().ok_or_else(|| not_a_column(&column.name))?;
        columns.push(base.clone());
    }
    let mut seen = HashSet::new();
    let insertable = open
        .columns
        .iter()
        .all(|column| column.plain().is_some_and(|base| seen.insert(&base.value)));
    if !insertable {
        return Err(not_insertable(view));
    }

    if let Some(source) = &mut insert.source {
        match source.body.as_mut() {
            SetExpr::Values(values) => {
                // `VALUES ()` is a row of defaults, for no column by name.
                if insert.columns.is_empty() && values.rows.first().is_none_or(|row| row.is_empty())
                {
                    columns.clear();
                }
                for value in values.rows.iter_mut().flatten() {
                    if matches!(value, Expr::Value(_)) {
                        continue;
                    }
                    names.put_into(db, value).await?;
                    over_row(value, "INSERT into a view")?;
                }
            }
            SetExpr::Select(select) => {
                for_each_relation(&select.from, &mut |factor| {
                    names.free.extend(self::called(factor))
                });
            }
            _ => {}
        }
    }
    if let Some(alias) = &insert.insert_alias {
        let row = alias.row_alias.0.last();
        let listed = alias.col_aliases.iter().flatten();
        names
            .free
            .extend(row.into_iter().chain(listed).map(|name| name.value.clone()));
    }
    match &mut insert.on {
        Some(sqlparser::ast::OnInsert::DuplicateKeyUpdate(assignments)) => {
            self::assign(&names, assignments)?;
            for assignment in assignments {
                names.put_into(db, &mut assignment.value).await?;
            }
        }
        Some(other) => {
            return Err(Error::Unsupported(format!(
                "unsupported ON clause: {other:?}"
            )))
        }
        None => {}
    }
    insert.columns = columns;
    insert.table_name = ObjectName(vec![Ident::with_quote('`', open.def.name.clone())]);
    insert.table_alias = Some(Ident::new(WRITTEN));
    Ok(())
}

/// Whose rights a view's table is written with.
enum Writer {
    /// Whoever runs the statement.
    Caller,
    Account(String),
    /// An account configured at startup, by its tier.
    Startup(Privilege),
}

impl Engine {
    /// Rewrite `stmt`, whose own privileges were checked -- those on the view
    /// included -- onto the base table if it writes to a view, and check the
    /// rights the views on the way have. Returns what the write holds to;
    /// `None` where it writes to no view.
    pub(crate) fn write_through_view<'a>(
        &'a self,
        stmt: &'a mut Statement,
        modifiers: &'a mut Option<UpdateModifiers>,
        limit: Option<usize>,
        privilege: Privilege,
        user: &'a str,
        sess: &'a Session,
    ) -> crate::Running<'a, Option<Arc<Rule>>> {
        Box::pin(self.rewrite_view_write(stmt, modifiers, limit, privilege, user, sess))
    }

    async fn rewrite_view_write(
        &self,
        stmt: &mut Statement,
        modifiers: &mut Option<UpdateModifiers>,
        limit: Option<usize>,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<Option<Arc<Rule>>> {
        let Some((view, sql)) = target(sess, stmt).await? else {
            return Ok(None);
        };
        // Who may not read through the view learns nothing of its making.
        if !user.is_empty() {
            self.authorize_view_body(user, &view, sess, 0).await?;
        }
        if sess.holds_table_locks() && !sess.in_trigger() && sess.held_lock(&view).is_none() {
            return Err(Error::TableNotLocked(view));
        }
        let operation = match stmt {
            Statement::Insert(_) => "INSERT",
            Statement::Update { .. } => "UPDATE",
            _ => "DELETE",
        };
        let full_name = format!("{}.{view}", sess.database());
        let open = match open(sess, &view, &sql, None, 0).await? {
            Opened::Open(open) => open,
            Opened::Join if operation == "DELETE" => {
                return Err(Error::Raised(
                    1395,
                    format!("Can not delete from join view '{full_name}'"),
                ))
            }
            Opened::Join => {
                return Err(Error::Unsupported(format!(
                    "{operation} through the join view '{full_name}'"
                )))
            }
            Opened::Fixed if operation == "INSERT" => return Err(not_insertable(&view)),
            Opened::Fixed => {
                return Err(not_updatable(std::slice::from_ref(&view), operation));
            }
        };
        if !user.is_empty() {
            let need = crate::required_privset(stmt);
            self.authorize_view_write(&full_name, &open, need, privilege, user, sess)
                .await?;
        }

        // A subquery may read neither the view nor its table: 1093, 1443.
        crate::check_subquery_targets(sess, stmt).await?;
        let (mut checked, mut visible) = (None, None);
        match stmt {
            Statement::Insert(insert) => {
                checked = open.checked();
                if insert.replace_into {
                    visible = open.filter.clone();
                }
                insert_view(sess, &view, &open, insert).await?;
            }
            Statement::Delete(delete) => delete_view(sess, &view, &open, delete, limit).await?,
            _ => {
                checked = open.checked();
                update_view(sess, &view, &open, stmt, modifiers, limit).await?;
            }
        }
        crate::check_subquery_targets(sess, stmt)
            .await
            .map_err(|error| match error.mysql_code() {
                1093 | 1443 => Error::ViewPreventsOperation(view.clone(), operation, view.clone()),
                _ => error,
            })?;
        if let Some(condition) = &mut checked {
            over_row(condition, "the CHECK OPTION of a view")?;
        }
        if let Some(condition) = &mut visible {
            over_row(condition, "REPLACE into a view")?;
        }
        let base = open.def.schema.columns.iter().map(|c| c.name.clone());
        let hidden = base
            .filter(|name| {
                let mut shown = open.columns.iter().filter_map(Column::plain);
                !shown.any(|shown| shown.value == *name)
            })
            .collect();
        Ok(Some(Arc::new(Rule {
            table: open.def.name.clone(),
            view: full_name,
            checked,
            visible,
            hidden,
            ready: Mutex::default(),
        })))
    }

    /// Each view on the way writes what it reads with its definer's rights,
    /// or, `SQL SECURITY INVOKER`, with those of whoever uses it: 1356 where
    /// they do not cover the statement's `need`. A view from before definers
    /// were recorded is read as an administrator; nobody was granted to write
    /// that way, so it takes the caller's rights.
    async fn authorize_view_write(
        &self,
        view: &str,
        open: &Open,
        need: u32,
        privilege: Privilege,
        user: &str,
        sess: &Session,
    ) -> Result<()> {
        let accounts = self.startup_accounts();
        let mut writer = Writer::Caller;
        for layer in &open.layers {
            if let Some(security) = layer.security.as_ref().filter(|s| !s.invoker) {
                writer = match users::definer_account(sess, &security.definer, &accounts).await? {
                    users::Definer::Account(id) => Writer::Account(id),
                    users::Definer::Startup => {
                        let (name, _) = security
                            .definer
                            .rsplit_once('@')
                            .unwrap_or((&security.definer, "%"));
                        Writer::Startup(accounts.tier_of(name))
                    }
                    users::Definer::Missing => {
                        return Err(self.missing_definer(sess, &security.definer).await?)
                    }
                };
            }
            let account = match &writer {
                Writer::Startup(tier) if *tier < Privilege::Write => {
                    return Err(Error::ViewRights(view.to_string()))
                }
                Writer::Startup(_) => continue,
                // The tier of one that is stored nowhere was checked with
                // the statement.
                Writer::Caller
                    if privilege >= Privilege::Admin
                        || !users::is_stored_account(sess, user).await? =>
                {
                    continue
                }
                Writer::Caller => user,
                Writer::Account(id) => id,
            };
            let have = users::effective_table_privset(sess, account, &layer.under).await?;
            if have & need != need
                && users::effective_global(sess, account).await? < Privilege::Admin
            {
                return Err(Error::ViewRights(view.to_string()));
            }
        }
        Ok(())
    }
}
