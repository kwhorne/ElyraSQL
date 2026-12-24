//! `sql_mode` `ONLY_FULL_GROUP_BY`, as MySQL 8.4 checks it.
//!
//! A grouped query (`GROUP BY`) may read, outside its aggregates, only what
//! one group has one value of: a grouped column or expression, or a column
//! the grouped columns determine (MySQL's functional dependencies). Anything
//! else is 1055, named by where it is (the select list, `ORDER BY`, a
//! window's `PARTITION BY` / `ORDER BY`). An aggregated query without `GROUP
//! BY` is one group and the same holds of it: 1140. `SELECT DISTINCT ...
//! ORDER BY` may sort only by what the select list has: 3065. `HAVING` is
//! not read here: what it may name MySQL decides in any mode (1054).
//!
//! What determines a column, as MySQL 8.0 finds it:
//!
//! * the grouped columns themselves;
//! * a `PRIMARY KEY`, or a `UNIQUE` key whose columns are `NOT NULL` or
//!   compared in `WHERE` / `ON` (which makes them not NULL), all of whose
//!   columns are determined: then every column of its table is;
//! * `x = y` and `x = <constant>` in `WHERE` and in an inner join's `ON`
//!   (both ways), and `USING` / `NATURAL` columns. In an outer join's `ON`,
//!   only toward the inner (NULL-complemented) side, and only when the outer
//!   side's columns that `ON` reads are determined;
//! * a generated column, by the columns its expression reads;
//! * through a derived table, view or CTE that is not a set operation or
//!   recursive: what its own query's keys and equalities give, and when it is
//!   grouped, its grouped columns (an aggregated query without `GROUP BY` has
//!   one row, so any one of its columns). A CTE's body sees only the CTEs
//!   before it, unless the `WITH` is `RECURSIVE`;
//! * on the inner side of an outer join, what a relation gives from nothing
//!   (a constant of a derived table's `WHERE`, of a nested inner join's
//!   `ON`) only once that join's gate is determined; and the join's `ON` /
//!   `USING` makes only inner-side columns not NULL;
//! * a subquery is a constant only without a table (`(SELECT 5)`).
//!
//! `WITH ROLLUP` keeps only the grouped columns themselves, as in MySQL.
//! `ANY_VALUE()` is never checked. A subquery's columns are its own; one of
//! the checked query's columns read inside it (a correlated subquery) is
//! checked as any other. An `IN` / `ANY` / `ALL` subquery's select list,
//! when it has no `HAVING`, is compared with the outer value and is not
//! checked, and the `ORDER BY` of an `IN` or `EXISTS` subquery is dropped; an
//! `EXISTS` subquery with no aggregate and no `HAVING` is not checked at all.
//! These were measured on MySQL 8.4.3.
//!
//! Where the columns of a relation are not known before the query runs (an
//! `information_schema` table, a table function), or a name cannot be told
//! apart, the check takes the query: it errs toward running a query MySQL
//! might refuse rather than refusing one MySQL runs. A view's query is
//! checked where the view is used, as MySQL does (not at `CREATE VIEW`), and
//! so is a CTE that is used.
//!
//! A prepared statement is checked when it is prepared, under the sql_mode
//! of then, a `?` no constant; and again only when MySQL would prepare it
//! again (see `sqlprepare::PreparedGroupBy`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;

use sqlparser::ast::{
    BinaryOperator, Distinct, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, GroupByExpr,
    GroupByWithModifier, Ident, JoinConstraint, JoinOperator, NamedWindowExpr, ObjectName,
    OrderByExpr, Query, Select, SelectItem, SetExpr, Statement, TableFactor, TableWithJoins,
    Value as SqlValue, Visit, Visitor, WindowSpec, WindowType,
};

use crate::session::Session;
use elyra_core::{Error, Result};

/// Statements whose queries are stored to run later: MySQL checks a view's
/// query where it is used, and a routine's or a trigger's statements when
/// they run.
fn stores_queries(stmt: &Statement) -> bool {
    matches!(
        stmt,
        Statement::CreateView { .. }
            | Statement::AlterView { .. }
            | Statement::CreateProcedure { .. }
            | Statement::CreateFunction(_)
            | Statement::CreateTrigger { .. }
    )
}

/// Check `stmt` as `ONLY_FULL_GROUP_BY` does. The caller checks that the
/// mode is set.
pub(crate) async fn check(sess: &Session, stmt: &Statement) -> Result<()> {
    if stores_queries(stmt) {
        return Ok(());
    }
    let catalog = Catalog::load(sess, stmt).await;
    if !catalog.needed {
        return Ok(());
    }
    walk(sess, stmt, catalog)
}

fn walk(sess: &Session, stmt: &Statement, catalog: Catalog) -> Result<()> {
    let checker = Checker {
        sess,
        database: sess.database(),
        catalog,
        depth: Cell::new(0),
        views_checked: RefCell::new(HashSet::new()),
    };
    checker.walk(stmt, &Env::default())
}

/// [`check`] for a statement being prepared, when `enforce` (the mode is
/// set), and whether a change to a table or view it reads could make it one
/// the check refuses: it groups, aggregates or has `DISTINCT`, or reads a
/// view (which may be replaced by one that does). One that does neither
/// can be refused only once a name it reads stands for a view (a table
/// dropped and a view created in its place, a name that did not exist).
pub(crate) async fn check_prepared(
    sess: &Session,
    stmt: &Statement,
    enforce: bool,
) -> Result<bool> {
    if stores_queries(stmt) {
        return Ok(false);
    }
    let catalog = Catalog::load(sess, stmt).await;
    let changes = catalog.needed || !catalog.views.is_empty();
    if enforce && catalog.needed {
        walk(sess, stmt, catalog)?;
    }
    Ok(changes)
}

/// A digest of the definitions of every table and view `stmt` reads,
/// through the views it reads: what a prepared statement was checked
/// against. MySQL prepares a statement again when one of them changed (an
/// `ALTER TABLE`, a `CREATE INDEX`, a view replaced), under the sql_mode of
/// then; a change to another table leaves it as it was.
pub(crate) async fn definitions_digest(sess: &Session, stmt: &Statement) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut names: Vec<ObjectName> = relation_names(stmt);
    let mut seen: HashSet<String> = HashSet::new();
    // In the order the names are met, views before what they read: the
    // same for the same definitions.
    while let Some(name) = names.pop() {
        if name.0.len() == 1 && name.0[0].value.starts_with("__cte_") {
            continue;
        }
        let Ok(key) = crate::exec::stored_table_ident(sess, &name) else {
            continue;
        };
        if !seen.insert(key.clone()) {
            continue;
        }
        key.hash(&mut hasher);
        if let Ok(Some(sql)) = crate::catalog::load_view(sess, &key).await {
            (1u8, &sql).hash(&mut hasher);
            if let Ok(query) = crate::exec::parse_view_query_as_written(sess, &sql) {
                names.extend(relation_names(&query));
            }
            continue;
        }
        match crate::catalog::load(sess, &key).await {
            Ok(def) => (
                2u8,
                def.encode().unwrap_or_default(),
                def.storage_generation,
            )
                .hash(&mut hasher),
            Err(_) => 0u8.hash(&mut hasher),
        }
    }
    hasher.finish()
}

/// What the check knows of a stored table.
struct TableInfo {
    columns: Vec<String>,
    nullable: Vec<bool>,
    /// The primary key (`true`) and each unique key.
    keys: Vec<(Vec<usize>, bool)>,
    generated: Vec<Option<Expr>>,
}

/// The tables and views a statement reads, loaded before the (synchronous)
/// check.
#[derive(Default)]
struct Catalog {
    tables: HashMap<String, Arc<TableInfo>>,
    views: HashMap<String, Arc<Query>>,
    /// Whether the statement or a view it reads groups, aggregates or has
    /// `DISTINCT`: the only queries the check can refuse.
    needed: bool,
}

impl Catalog {
    async fn load(sess: &Session, stmt: &Statement) -> Catalog {
        let mut catalog = Catalog {
            needed: might_refuse(stmt),
            ..Catalog::default()
        };
        let mut names: Vec<ObjectName> = relation_names(stmt);
        let mut seen: HashSet<String> = HashSet::new();
        let mut keys: Vec<String> = Vec::new();
        // Views first, through views they read.
        while let Some(name) = names.pop() {
            if name.0.len() == 1 && name.0[0].value.starts_with("__cte_") {
                continue;
            }
            let Ok(key) = crate::exec::stored_table_ident(sess, &name) else {
                continue;
            };
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Ok(Some(sql)) = crate::catalog::load_view(sess, &key).await {
                if let Ok(query) = crate::exec::parse_view_query_as_written(sess, &sql) {
                    catalog.needed |= might_refuse(&query);
                    names.extend(relation_names(&query));
                    catalog.views.insert(key, Arc::new(query));
                }
                continue;
            }
            keys.push(key);
        }
        if !catalog.needed {
            return catalog;
        }
        for key in keys {
            let Ok(def) = crate::catalog::load(sess, &key).await else {
                continue;
            };
            let columns: Vec<String> = def.schema.columns.iter().map(|c| c.name.clone()).collect();
            let nullable = def.schema.columns.iter().map(|c| c.nullable).collect();
            let mut table_keys = Vec::new();
            if !def.pk_cols.is_empty() {
                table_keys.push((def.pk_cols.clone(), true));
            }
            for index in &def.indexes {
                if index.unique && !index.vector && !index.fulltext && !index.cols.is_empty() {
                    table_keys.push((index.cols.clone(), false));
                }
            }
            let generated = (0..columns.len())
                .map(|i| {
                    def.col_meta
                        .get(i)
                        .and_then(|meta| meta.generated.as_deref())
                        .and_then(|sql| crate::exec::parse_scalar_expr(sql).ok())
                })
                .collect();
            catalog.tables.insert(
                key,
                Arc::new(TableInfo {
                    columns,
                    nullable,
                    keys: table_keys,
                    generated,
                }),
            );
        }
        catalog
    }
}

/// Every relation name `node` reads (tables, views, CTE names).
fn relation_names<T: Visit>(node: &T) -> Vec<ObjectName> {
    let mut names = Vec::new();
    let _ = sqlparser::ast::visit_relations(node, |name| {
        names.push(name.clone());
        ControlFlow::<()>::Continue(())
    });
    names
}

/// Whether `node` has a `GROUP BY`, an aggregate or a `DISTINCT`.
fn might_refuse<T: Visit>(node: &T) -> bool {
    struct Find;
    impl Visitor for Find {
        type Break = ();
        fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
            let mut found = false;
            for_each_select(&query.body, &mut |select| {
                found |= select.distinct.is_some() || !group_exprs(select).0.is_empty();
            });
            if found {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if is_aggregate(expr) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }
    }
    node.visit(&mut Find).is_break()
}

/// The SELECTs of a query body, through set operations (not into a
/// parenthesized query, which is a query of its own).
fn for_each_select<'a>(body: &'a SetExpr, each: &mut dyn FnMut(&'a Select)) {
    match body {
        SetExpr::Select(select) => each(select),
        SetExpr::SetOperation { left, right, .. } => {
            for_each_select(left, each);
            for_each_select(right, each);
        }
        _ => {}
    }
}

/// An aggregate call, not a window function.
fn is_aggregate(expr: &Expr) -> bool {
    matches!(expr, Expr::Function(f) if f.over.is_none())
        && crate::aggregate::is_aggregate_call(expr)
}

fn function_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Function(f) => f.name.0.last().map(|i| i.value.to_ascii_lowercase()),
        _ => None,
    }
}

/// Whether `expr` has an aggregate of its own query: outside its subqueries,
/// inside a window function's arguments included (`SUM(COUNT(*)) OVER ()`).
fn has_aggregate(expr: &Expr) -> bool {
    struct Find {
        depth: usize,
    }
    impl Visitor for Find {
        type Break = ();
        fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.depth += 1;
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.depth -= 1;
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if self.depth == 0 && is_aggregate(expr) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }
    }
    expr.visit(&mut Find { depth: 0 }).is_break()
}

/// The `GROUP BY` expressions of `select`, and whether they are rolled up
/// (`WITH ROLLUP`, `ROLLUP (...)`, `CUBE`, `GROUPING SETS`).
fn group_exprs(select: &Select) -> (Vec<&Expr>, bool) {
    let GroupByExpr::Expressions(exprs, modifiers) = &select.group_by else {
        return (Vec::new(), false);
    };
    let mut rollup = modifiers
        .iter()
        .any(|m| matches!(m, GroupByWithModifier::Rollup | GroupByWithModifier::Cube));
    let mut out = Vec::new();
    for expr in exprs {
        match expr {
            Expr::Rollup(sets) | Expr::Cube(sets) | Expr::GroupingSets(sets) => {
                rollup = true;
                out.extend(sets.iter().flatten());
            }
            other => out.push(other),
        }
    }
    (out, rollup)
}

/// The CTEs in scope, innermost last.
#[derive(Clone, Default)]
struct Env(Arc<Vec<Cte>>);

#[derive(Clone)]
struct Cte {
    name: String,
    query: Arc<Query>,
    columns: Vec<String>,
    recursive: bool,
    /// How many CTEs of the list, from the start, its body sees: in a
    /// `WITH` that is not `RECURSIVE` only those defined before it (and the
    /// outer ones), so `WITH users AS (SELECT ... FROM users)` reads the
    /// table; in a `WITH RECURSIVE`, all of that `WITH`'s.
    visible: usize,
}

impl Env {
    fn with(&self, query: &Query) -> Env {
        let Some(with) = &query.with else {
            return self.clone();
        };
        let mut ctes = (*self.0).clone();
        let all = ctes.len() + with.cte_tables.len();
        for cte in &with.cte_tables {
            let visible = if with.recursive { all } else { ctes.len() };
            let name = cte.alias.name.value.clone();
            let recursive = with.recursive
                && relation_names(&*cte.query)
                    .iter()
                    .any(|n| n.0.len() == 1 && n.0[0].value.eq_ident(&name));
            ctes.push(Cte {
                name,
                query: Arc::new((*cte.query).clone()),
                columns: cte
                    .alias
                    .columns
                    .iter()
                    .map(|c| c.name.value.clone())
                    .collect(),
                recursive,
                visible,
            });
        }
        Env(Arc::new(ctes))
    }

    fn find(&self, name: &str) -> Option<&Cte> {
        self.0.iter().rev().find(|cte| cte.name.eq_ident(name))
    }

    /// The CTEs the body of `cte`, one of these, sees.
    fn for_body(&self, cte: &Cte) -> Env {
        Env(Arc::new(self.0[..cte.visible.min(self.0.len())].to_vec()))
    }
}

/// A relation of a FROM.
struct Rel {
    /// What a column is qualified by: the alias, or the table's name.
    qualifier: String,
    /// The relation as MySQL names a column of it in an error: `db.t` for a
    /// table or view, the alias for a derived table or CTE.
    display: String,
    /// Its columns, when known.
    columns: Option<Vec<String>>,
    source: Source,
    /// The gates (see [`CondKind::Outer`]) of the outer joins it is on the
    /// inner side of. What it gives from nothing -- a constant of a derived
    /// table's `WHERE`, of an inner join's `ON` nested there -- holds only
    /// once they are open: a group may mix NULL-complemented rows with
    /// matched ones otherwise.
    gates: Vec<Arc<Vec<Col>>>,
}

enum Source {
    Table(Arc<TableInfo>),
    Derived {
        query: Arc<Query>,
        env: Env,
        /// A recursive CTE, or a set operation: no dependencies.
        opaque: bool,
    },
    Opaque,
}

/// A column of a FROM: (relation, column).
type Col = (usize, usize);

/// What one `x = y` / `x = <constant>` gives.
struct Equality {
    left: Col,
    /// `None`: a constant.
    right: Option<Col>,
    kind: CondKind,
}

#[derive(Clone)]
enum CondKind {
    /// `WHERE` or an inner join's `ON`: both ways.
    Both,
    /// An outer join's `ON`: toward `inner`, once every column of `gate`
    /// (the outer side's columns the `ON` reads) is determined.
    Outer {
        inner: Arc<HashSet<usize>>,
        gate: Arc<Vec<Col>>,
    },
}

impl CondKind {
    /// Whether a comparison of `col` under this condition makes it not NULL
    /// in the result. An outer join's `ON` / `USING` does so only for the
    /// inner side: a preserved row it compares NULL is kept, NULL and all
    /// (`t LEFT JOIN s USING (u)` keeps `t`'s rows whose `u` is NULL).
    fn makes_not_null(&self, col: Col) -> bool {
        match self {
            CondKind::Both => true,
            CondKind::Outer { inner, .. } => inner.contains(&col.0),
        }
    }
}

#[derive(Default)]
struct Scope {
    rels: Vec<Rel>,
    equalities: Vec<Equality>,
    /// Columns a `WHERE` / `ON` comparison makes not NULL.
    not_null: HashSet<Col>,
    /// Names a `USING` / `NATURAL` join merges: bare, they are one column.
    merged: HashSet<String>,
}

enum Resolved {
    Local(Col),
    /// It may be a column here, but which is not known.
    Unknown,
    /// Not a column here: another query's, or a select-list name.
    Absent,
}

/// The determined columns and expressions of one query.
#[derive(Default, Clone)]
struct Det {
    cols: HashSet<Col>,
    exprs: HashSet<String>,
}

/// A select-list item, with each `*` expanded to the columns it stands for.
struct Item {
    /// `None`: a `*` over a relation whose columns are not known.
    expr: Option<Expr>,
    alias: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ctx {
    Normal,
    Exists,
    /// `IN` / `ANY` / `ALL` (SELECT ...).
    In,
}

/// Recursion guard for derived relations (a CTE named as itself).
const MAX_DEPTH: usize = 24;

struct Checker<'s> {
    sess: &'s Session,
    database: String,
    catalog: Catalog,
    depth: Cell<usize>,
    views_checked: RefCell<HashSet<String>>,
}

impl Checker<'_> {
    /// Check every query of `node`, inner queries before the queries they
    /// are in (as MySQL prepares them).
    fn walk<T: Visit>(&self, node: &T, env: &Env) -> Result<()> {
        let mut walk = Walk {
            checker: self,
            envs: vec![env.clone()],
            ctx: HashMap::new(),
            dead: HashSet::new(),
            dead_depth: 0,
            body_envs: HashMap::new(),
            error: None,
        };
        let _ = node.visit(&mut walk);
        match walk.error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn enter(&self) -> bool {
        let depth = self.depth.get();
        if depth >= MAX_DEPTH {
            return false;
        }
        self.depth.set(depth + 1);
        true
    }

    fn leave(&self) {
        self.depth.set(self.depth.get() - 1);
    }

    // ---- scopes ---------------------------------------------------------

    fn scope(&self, select: &Select, env: &Env) -> Scope {
        let mut scope = Scope::default();
        let mut conds: Vec<(Expr, CondKind)> = Vec::new();
        for table in &select.from {
            self.add_joins(table, env, &mut scope, &mut conds);
        }
        if let Some(selection) = &select.selection {
            conds.push((selection.clone(), CondKind::Both));
        }
        for (cond, kind) in conds {
            self.add_cond(&mut scope, &cond, kind);
        }
        scope
    }

    fn add_joins(
        &self,
        table: &TableWithJoins,
        env: &Env,
        scope: &mut Scope,
        conds: &mut Vec<(Expr, CondKind)>,
    ) {
        let start = scope.rels.len();
        self.add_factor(&table.relation, env, scope, conds);
        for join in &table.joins {
            let left: Vec<usize> = (start..scope.rels.len()).collect();
            let joined = scope.rels.len();
            self.add_factor(&join.relation, env, scope, conds);
            let right: Vec<usize> = (joined..scope.rels.len()).collect();
            let (constraint, inner, outer) = match &join.join_operator {
                JoinOperator::Inner(c) => (Some(c), None, None),
                JoinOperator::CrossJoin => (None, None, None),
                JoinOperator::LeftOuter(c) => (Some(c), Some(&right), Some(&left)),
                JoinOperator::RightOuter(c) => (Some(c), Some(&left), Some(&right)),
                // A FULL join (MySQL has none) and the rest: no dependencies.
                _ => continue,
            };
            let kind = |cond: Option<&Expr>, scope: &Scope| match (inner, outer) {
                (Some(inner), Some(outer)) => {
                    let outer: HashSet<usize> = outer.iter().copied().collect();
                    let gate = cond
                        .map(|cond| {
                            self.local_columns(cond, scope)
                                .into_iter()
                                .filter(|(r, _)| outer.contains(r))
                                .collect()
                        })
                        .unwrap_or_default();
                    CondKind::Outer {
                        inner: Arc::new(inner.iter().copied().collect()),
                        gate: Arc::new(gate),
                    }
                }
                _ => CondKind::Both,
            };
            let on = match constraint {
                Some(JoinConstraint::On(cond)) => Some(cond),
                _ => None,
            };
            let kind = kind(on, scope);
            if let (CondKind::Outer { gate, .. }, Some(inner)) = (&kind, inner) {
                for &r in inner {
                    scope.rels[r].gates.push(gate.clone());
                }
            }
            match constraint {
                Some(JoinConstraint::On(cond)) => {
                    conds.push((cond.clone(), kind));
                }
                Some(JoinConstraint::Using(names)) => {
                    let names: Vec<String> = names.iter().map(|n| n.value.clone()).collect();
                    self.merge(scope, &left, &right, &names, kind);
                }
                Some(JoinConstraint::Natural) => {
                    let mut names = Vec::new();
                    for &r in &right {
                        for column in scope.rels[r].columns.iter().flatten() {
                            let shared = left.iter().any(|&l| {
                                scope.rels[l]
                                    .columns
                                    .iter()
                                    .flatten()
                                    .any(|c| c.eq_ident(column))
                            });
                            if shared && !names.iter().any(|n: &String| n.eq_ident(column)) {
                                names.push(column.clone());
                            }
                        }
                    }
                    self.merge(scope, &left, &right, &names, kind);
                }
                _ => {}
            }
        }
    }

    /// `USING (names)` between the relations `left` and `right`.
    fn merge(
        &self,
        scope: &mut Scope,
        left: &[usize],
        right: &[usize],
        names: &[String],
        kind: CondKind,
    ) {
        let find = |rels: &[usize], scope: &Scope, name: &str| {
            rels.iter().find_map(|&r| {
                scope.rels[r]
                    .columns
                    .as_ref()?
                    .iter()
                    .position(|c| c.eq_ident(name))
                    .map(|c| (r, c))
            })
        };
        for name in names {
            scope.merged.insert(name.to_ascii_lowercase());
            if let (Some(l), Some(r)) = (find(left, scope, name), find(right, scope, name)) {
                for col in [l, r] {
                    if kind.makes_not_null(col) {
                        scope.not_null.insert(col);
                    }
                }
                scope.equalities.push(Equality {
                    left: l,
                    right: Some(r),
                    kind: kind.clone(),
                });
            }
        }
    }

    fn add_factor(
        &self,
        factor: &TableFactor,
        env: &Env,
        scope: &mut Scope,
        conds: &mut Vec<(Expr, CondKind)>,
    ) {
        match factor {
            TableFactor::Table {
                name,
                alias,
                args: None,
                ..
            } => {
                let qualifier = alias
                    .as_ref()
                    .map(|a| a.name.value.clone())
                    .or_else(|| name.0.last().map(|i| i.value.clone()))
                    .unwrap_or_default();
                let alias_columns: Vec<String> = alias
                    .iter()
                    .flat_map(|a| a.columns.iter().map(|c| c.name.value.clone()))
                    .collect();
                if let [only] = name.0.as_slice() {
                    if let Some(cte) = env.find(&only.value) {
                        let columns = if !alias_columns.is_empty() {
                            Some(alias_columns)
                        } else if !cte.columns.is_empty() {
                            Some(cte.columns.clone())
                        } else {
                            self.output_names(&cte.query, &env.for_body(cte))
                        };
                        let opaque =
                            cte.recursive || !matches!(*cte.query.body, SetExpr::Select(_));
                        scope.rels.push(Rel {
                            gates: Vec::new(),
                            display: qualifier.clone(),
                            qualifier,
                            columns,
                            source: Source::Derived {
                                query: cte.query.clone(),
                                env: env.for_body(cte),
                                opaque,
                            },
                        });
                        return;
                    }
                }
                let display = format!("{}.{qualifier}", self.database);
                let key = crate::exec::stored_table_ident(self.sess, name).ok();
                if let Some(query) = key.as_ref().and_then(|k| self.catalog.views.get(k)) {
                    let columns = if alias_columns.is_empty() {
                        self.output_names(query, &Env::default())
                    } else {
                        Some(alias_columns)
                    };
                    let opaque = !matches!(*query.body, SetExpr::Select(_));
                    scope.rels.push(Rel {
                        gates: Vec::new(),
                        qualifier,
                        display,
                        columns,
                        source: Source::Derived {
                            query: query.clone(),
                            env: Env::default(),
                            opaque,
                        },
                    });
                    return;
                }
                if let Some(info) = key.as_ref().and_then(|k| self.catalog.tables.get(k)) {
                    scope.rels.push(Rel {
                        gates: Vec::new(),
                        qualifier,
                        display,
                        columns: Some(info.columns.clone()),
                        source: Source::Table(info.clone()),
                    });
                    return;
                }
                scope.rels.push(Rel {
                    gates: Vec::new(),
                    qualifier,
                    display,
                    columns: None,
                    source: Source::Opaque,
                });
            }
            TableFactor::Derived {
                subquery, alias, ..
            } => {
                let qualifier = alias
                    .as_ref()
                    .map(|a| a.name.value.clone())
                    .unwrap_or_default();
                let alias_columns: Vec<String> = alias
                    .iter()
                    .flat_map(|a| a.columns.iter().map(|c| c.name.value.clone()))
                    .collect();
                let columns = if alias_columns.is_empty() {
                    self.output_names(subquery, env)
                } else {
                    Some(alias_columns)
                };
                let opaque = !matches!(*subquery.body, SetExpr::Select(_));
                scope.rels.push(Rel {
                    gates: Vec::new(),
                    display: qualifier.clone(),
                    qualifier,
                    columns,
                    source: Source::Derived {
                        query: Arc::new((**subquery).clone()),
                        env: env.clone(),
                        opaque,
                    },
                });
            }
            TableFactor::NestedJoin {
                table_with_joins, ..
            } => self.add_joins(table_with_joins, env, scope, conds),
            other => {
                let qualifier = match other {
                    TableFactor::Table { alias, .. }
                    | TableFactor::Function { alias, .. }
                    | TableFactor::JsonTable { alias, .. }
                    | TableFactor::UNNEST { alias, .. } => {
                        alias.as_ref().map(|a| a.name.value.clone())
                    }
                    _ => None,
                }
                .unwrap_or_default();
                scope.rels.push(Rel {
                    gates: Vec::new(),
                    display: qualifier.clone(),
                    qualifier,
                    columns: None,
                    source: Source::Opaque,
                });
            }
        }
    }

    /// The conjuncts of `cond`: what makes columns not NULL, and the
    /// equalities.
    fn add_cond(&self, scope: &mut Scope, cond: &Expr, kind: CondKind) {
        let mut conjuncts = Vec::new();
        split_and(cond, &mut conjuncts);
        for conjunct in conjuncts {
            let compared: Vec<&Expr> = match conjunct {
                Expr::BinaryOp {
                    left,
                    op:
                        BinaryOperator::Eq
                        | BinaryOperator::NotEq
                        | BinaryOperator::Lt
                        | BinaryOperator::LtEq
                        | BinaryOperator::Gt
                        | BinaryOperator::GtEq,
                    right,
                } => vec![left, right],
                Expr::Like {
                    negated: false,
                    expr,
                    ..
                }
                | Expr::ILike {
                    negated: false,
                    expr,
                    ..
                }
                | Expr::InList {
                    negated: false,
                    expr,
                    ..
                }
                | Expr::InSubquery {
                    negated: false,
                    expr,
                    ..
                }
                | Expr::Between {
                    negated: false,
                    expr,
                    ..
                }
                | Expr::IsNotNull(expr) => vec![expr],
                _ => Vec::new(),
            };
            for side in compared {
                if let Some(col) = self.column_of(side, scope) {
                    if kind.makes_not_null(col) {
                        scope.not_null.insert(col);
                    }
                }
            }
            if let Expr::BinaryOp {
                left,
                op: BinaryOperator::Eq,
                right,
            } = conjunct
            {
                let (l, r) = (self.column_of(left, scope), self.column_of(right, scope));
                let equality = match (l, r) {
                    (Some(l), Some(r)) => Some((l, Some(r))),
                    (Some(l), None) if self.is_constant(right, scope) => Some((l, None)),
                    (None, Some(r)) if self.is_constant(left, scope) => Some((r, None)),
                    _ => None,
                };
                if let Some((left, right)) = equality {
                    scope.equalities.push(Equality {
                        left,
                        right,
                        kind: kind.clone(),
                    });
                }
            }
        }
    }

    fn resolve(&self, scope: &Scope, parts: &[Ident]) -> Resolved {
        let (qualifier, name) = match parts {
            [name] => (None, name),
            [.., qualifier, name] => (Some(qualifier), name),
            [] => return Resolved::Unknown,
        };
        let mut found: Option<Col> = None;
        let mut unknown = false;
        let mut ambiguous = false;
        for (r, rel) in scope.rels.iter().enumerate() {
            if let Some(q) = qualifier {
                if !rel.qualifier.eq_ident(&q.value) {
                    continue;
                }
            }
            match &rel.columns {
                None => unknown = true,
                Some(columns) => {
                    if let Some(c) = columns.iter().position(|c| c.eq_ident(&name.value)) {
                        if found.is_none() {
                            found = Some((r, c));
                        } else {
                            ambiguous = true;
                        }
                    }
                }
            }
        }
        if ambiguous
            && (qualifier.is_some() || !scope.merged.contains(&name.value.to_ascii_lowercase()))
        {
            return Resolved::Unknown;
        }
        match found {
            Some(col) => Resolved::Local(col),
            None if unknown => Resolved::Unknown,
            None => Resolved::Absent,
        }
    }

    /// The column `expr` is, if it is one of `scope`'s.
    fn column_of(&self, expr: &Expr, scope: &Scope) -> Option<Col> {
        let parts = match strip(expr) {
            Expr::Identifier(id) => std::slice::from_ref(id),
            Expr::CompoundIdentifier(parts) => parts.as_slice(),
            _ => return None,
        };
        match self.resolve(scope, parts) {
            Resolved::Local(col) => Some(col),
            _ => None,
        }
    }

    /// The columns of `scope` that `expr` reads outside its subqueries.
    fn local_columns(&self, expr: &Expr, scope: &Scope) -> Vec<Col> {
        let mut out = Vec::new();
        let _ = visit_own_exprs(expr, &mut |e| {
            if let Some(col) = self.column_of(e, scope) {
                out.push(col);
            }
            ControlFlow::<()>::Continue(())
        });
        out
    }

    /// One value for the whole query: no column of `scope` (outside a
    /// subquery), aggregate, window or function whose value changes.
    fn is_constant(&self, expr: &Expr, scope: &Scope) -> bool {
        visit_own_exprs(expr, &mut |e| {
            // A `?` is no constant to MySQL when it prepares (`WHERE b = ?`
            // determines no `b`); a value put in for it is checked only when
            // the statement is prepared again, still a `?`.
            let varies = self.column_of(e, scope).is_some()
                || matches!(e, Expr::Value(SqlValue::Placeholder(_)))
                || self.varying_subquery(e, scope)
                || is_aggregate(e)
                || matches!(e, Expr::Function(f) if f.over.is_some())
                || function_name(e).is_some_and(|name| NOT_CONSTANT.contains(&name.as_str()));
            if varies {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .is_continue()
    }

    /// Whether `expr` is a subquery whose value MySQL does not take for a
    /// constant: any that reads a table (`b = (SELECT MAX(y) FROM s)` is
    /// 1055, correlated or not). One without a FROM over constants
    /// (`(SELECT 5)`) is one. It used to count as one either way.
    fn varying_subquery(&self, expr: &Expr, scope: &Scope) -> bool {
        match expr {
            Expr::Subquery(query) => match query.body.as_ref() {
                SetExpr::Select(select) if reads_no_table(select) && query.with.is_none() => {
                    !select
                        .projection
                        .iter()
                        .all(|item| item_expr(item).is_some_and(|e| self.is_constant(e, scope)))
                        || select
                            .selection
                            .as_ref()
                            .is_some_and(|e| !self.is_constant(e, scope))
                }
                _ => true,
            },
            Expr::Exists { .. } | Expr::InSubquery { .. } => true,
            Expr::AnyOp { right, .. } | Expr::AllOp { right, .. } => {
                matches!(right.as_ref(), Expr::Subquery(_))
            }
            _ => false,
        }
    }

    /// The names of a query's result columns, when they can be known.
    fn output_names(&self, query: &Query, env: &Env) -> Option<Vec<String>> {
        if !self.enter() {
            return None;
        }
        let names = self.body_names(&query.body, &env.with(query));
        self.leave();
        names
    }

    fn body_names(&self, body: &SetExpr, env: &Env) -> Option<Vec<String>> {
        match body {
            SetExpr::Select(select) => {
                let scope = self.scope(select, env);
                self.items(select, &scope)
                    .into_iter()
                    .map(|item| match (item.alias, item.expr) {
                        (Some(alias), _) => Some(alias),
                        (None, Some(expr)) => Some(item_name(&expr)),
                        (None, None) => None,
                    })
                    .collect()
            }
            SetExpr::SetOperation { left, .. } => self.body_names(left, env),
            SetExpr::Query(query) => self.output_names(query, env),
            _ => None,
        }
    }

    fn items(&self, select: &Select, scope: &Scope) -> Vec<Item> {
        let mut items = Vec::new();
        let expand = |items: &mut Vec<Item>, rel: &Rel| match &rel.columns {
            Some(columns) => items.extend(columns.iter().map(|c| Item {
                expr: Some(Expr::CompoundIdentifier(vec![
                    Ident::new(rel.qualifier.clone()),
                    Ident::new(c.clone()),
                ])),
                alias: None,
            })),
            None => items.push(Item {
                expr: None,
                alias: None,
            }),
        };
        for item in &select.projection {
            match item {
                SelectItem::UnnamedExpr(expr) => items.push(Item {
                    expr: Some(expr.clone()),
                    alias: None,
                }),
                SelectItem::ExprWithAlias { expr, alias } => items.push(Item {
                    expr: Some(expr.clone()),
                    alias: Some(alias.value.clone()),
                }),
                SelectItem::Wildcard(_) => {
                    for rel in &scope.rels {
                        expand(&mut items, rel);
                    }
                }
                SelectItem::QualifiedWildcard(name, _) => {
                    let qualifier = name.0.last().map(|i| i.value.as_str()).unwrap_or("");
                    for rel in &scope.rels {
                        if rel.qualifier.eq_ident(qualifier) {
                            expand(&mut items, rel);
                        }
                    }
                }
            }
        }
        items
    }

    /// `expr` with each of `scope`'s columns written as the one column it
    /// is, to tell two spellings of one expression for the same.
    fn canonical(&self, expr: &Expr, scope: &Scope) -> String {
        let mut expr = expr.clone();
        let _ = sqlparser::ast::visit_expressions_mut(&mut expr, |e| {
            if let Some((r, c)) = self.column_of(e, scope) {
                *e = Expr::Identifier(Ident::new(format!("\u{1}{r}.{c}")));
            } else if let Expr::Nested(inner) = e {
                let inner = std::mem::replace(&mut **inner, Expr::Value(SqlValue::Null));
                *e = inner;
            }
            ControlFlow::<()>::Continue(())
        });
        expr.to_string().to_lowercase()
    }

    // ---- dependencies ---------------------------------------------------

    /// What `det` determines in `scope`.
    fn closure(&self, scope: &Scope, det: &mut Det) {
        let mut seen = vec![usize::MAX; scope.rels.len()];
        loop {
            let before = det.cols.len();
            for eq in &scope.equalities {
                let known = |col: &Col| det.cols.contains(col);
                let mut add: Vec<Col> = Vec::new();
                match &eq.kind {
                    CondKind::Both => match eq.right {
                        None => {
                            if self.gates_open(scope, eq.left.0, det) {
                                add.push(eq.left);
                            }
                        }
                        Some(right) => {
                            if known(&eq.left) {
                                add.push(right);
                            }
                            if known(&right) {
                                add.push(eq.left);
                            }
                        }
                    },
                    CondKind::Outer { inner, gate } => {
                        let is_inner = |col: &Col| inner.contains(&col.0);
                        match eq.right {
                            None => {
                                if is_inner(&eq.left)
                                    && gate.iter().all(known)
                                    && self.gates_open(scope, eq.left.0, det)
                                {
                                    add.push(eq.left);
                                }
                            }
                            Some(right) => match (is_inner(&eq.left), is_inner(&right)) {
                                (true, true) => {
                                    if known(&eq.left) {
                                        add.push(right);
                                    }
                                    if known(&right) {
                                        add.push(eq.left);
                                    }
                                }
                                (true, false) => {
                                    if known(&right) && gate.iter().all(known) {
                                        add.push(eq.left);
                                    }
                                }
                                (false, true) => {
                                    if known(&eq.left) && gate.iter().all(known) {
                                        add.push(right);
                                    }
                                }
                                (false, false) => {}
                            },
                        }
                    }
                }
                det.cols.extend(add);
            }
            for (r, rel) in scope.rels.iter().enumerate() {
                let have: HashSet<usize> = det
                    .cols
                    .iter()
                    .filter(|(x, _)| *x == r)
                    .map(|(_, c)| *c)
                    .collect();
                if have.len() == seen[r] {
                    continue;
                }
                if have.is_empty() && !self.gates_open(scope, r, det) {
                    // Not yet: perhaps once the gates open.
                    continue;
                }
                seen[r] = have.len();
                let out = self.relation_closure(rel, r, &have, scope);
                det.cols.extend(out.into_iter().map(|c| (r, c)));
            }
            if det.cols.len() == before {
                break;
            }
        }
    }

    /// Whether the outer joins relation `r` is on the inner side of let
    /// what it gives from nothing hold: each one's gate is determined.
    fn gates_open(&self, scope: &Scope, r: usize, det: &Det) -> bool {
        scope.rels[r]
            .gates
            .iter()
            .all(|gate| gate.iter().all(|col| det.cols.contains(col)))
    }

    /// The columns of `rel` that its columns `have` determine.
    fn relation_closure(
        &self,
        rel: &Rel,
        r: usize,
        have: &HashSet<usize>,
        scope: &Scope,
    ) -> HashSet<usize> {
        match &rel.source {
            Source::Table(info) => {
                let mut out = have.clone();
                loop {
                    let before = out.len();
                    for (key, primary) in &info.keys {
                        let usable = key.iter().all(|c| out.contains(c))
                            && (*primary
                                || key.iter().all(|c| {
                                    !info.nullable.get(*c).copied().unwrap_or(true)
                                        || scope.not_null.contains(&(r, *c))
                                }));
                        if usable {
                            return (0..info.columns.len()).collect();
                        }
                    }
                    for (c, generated) in info.generated.iter().enumerate() {
                        let Some(generated) = generated else { continue };
                        if out.contains(&c) {
                            continue;
                        }
                        let mut all = true;
                        let _ = visit_own_exprs(generated, &mut |e| {
                            let name = match e {
                                Expr::Identifier(id) => Some(&id.value),
                                Expr::CompoundIdentifier(parts) => parts.last().map(|i| &i.value),
                                _ => None,
                            };
                            if let Some(name) = name {
                                let at = info.columns.iter().position(|n| n.eq_ident(name));
                                if !at.is_some_and(|at| out.contains(&at)) {
                                    all = false;
                                }
                            }
                            ControlFlow::<()>::Continue(())
                        });
                        if all {
                            out.insert(c);
                        }
                    }
                    if out.len() == before {
                        return out;
                    }
                }
            }
            Source::Derived { query, env, opaque } => {
                if *opaque {
                    have.clone()
                } else {
                    self.derived_closure(query, env, have)
                }
            }
            Source::Opaque => have.clone(),
        }
    }

    /// The result columns of `query` (one SELECT) that its result columns
    /// `have` determine.
    fn derived_closure(&self, query: &Query, env: &Env, have: &HashSet<usize>) -> HashSet<usize> {
        let SetExpr::Select(select) = query.body.as_ref() else {
            return have.clone();
        };
        if !self.enter() {
            return have.clone();
        }
        let env = env.with(query);
        let scope = self.scope(select, &env);
        let items = self.items(select, &scope);
        let mut det = Det::default();
        for &j in have {
            if let Some(Some(expr)) = items.get(j).map(|item| &item.expr) {
                match self.column_of(expr, &scope) {
                    Some(col) => {
                        det.cols.insert(col);
                    }
                    None => {
                        det.exprs.insert(self.canonical(expr, &scope));
                    }
                }
            }
        }
        let (groups, rollup) = group_exprs(select);
        let aggregated = select
            .projection
            .iter()
            .any(|item| item_expr(item).is_some_and(has_aggregate))
            || select.having.as_ref().is_some_and(has_aggregate);
        self.closure(&scope, &mut det);
        // Aggregated without `GROUP BY`, it is one row: one of its columns
        // determines the rest (`GROUP BY d.n` allows `d.total`), but as in
        // MySQL, nothing makes them constant by itself (`FROM t, (SELECT
        // SUM(x) total FROM s) d GROUP BY t.a` refuses `d.total`).
        let one_per_key = if groups.is_empty() {
            aggregated && !have.is_empty()
        } else {
            !rollup
                && groups.iter().all(|group| {
                    let group = self.group_item(group, &scope, &items).unwrap_or(group);
                    self.determined(group, &scope, &det, &env)
                })
        };
        let out = (0..items.len())
            .filter(|j| {
                one_per_key
                    || have.contains(j)
                    || items[*j]
                        .expr
                        .as_ref()
                        .is_some_and(|e| self.determined(e, &scope, &det, &env))
            })
            .collect();
        self.leave();
        out
    }

    /// Whether `det` determines `expr`.
    fn determined(&self, expr: &Expr, scope: &Scope, det: &Det, env: &Env) -> bool {
        (!det.exprs.is_empty() && det.exprs.contains(&self.canonical(expr, scope)))
            || (!has_aggregate(expr)
                && self.offending(expr, scope, det, env, Mode::Group).is_none())
    }

    /// The select-list item a `GROUP BY` item means, when it is a position
    /// or a select-list name that is not a column of the FROM.
    fn group_item<'i>(&self, group: &Expr, scope: &Scope, items: &'i [Item]) -> Option<&'i Expr> {
        match strip(group) {
            Expr::Value(SqlValue::Number(n, _)) => {
                let n: usize = n.parse().ok()?;
                items.get(n.checked_sub(1)?)?.expr.as_ref()
            }
            Expr::Identifier(id) => {
                let item = items
                    .iter()
                    .find(|item| item.alias.as_ref().is_some_and(|a| a.eq_ident(&id.value)))?
                    .expr
                    .as_ref()?;
                match self.resolve(scope, std::slice::from_ref(id)) {
                    Resolved::Absent => Some(item),
                    Resolved::Local(_) if self.alias_over_column(item, id, scope) => Some(item),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Whether select-list item `item`, aliased `name` where `name` is also
    /// a column of the FROM, takes the name in `GROUP BY`, as MySQL does
    /// (and the engine, see `exec::groups::alias_over_column`): when it is
    /// another plain column of a view, CTE or derived table MySQL merges.
    fn alias_over_column(&self, item: &Expr, name: &Ident, scope: &Scope) -> bool {
        let (qualified, column) = match strip(item) {
            Expr::Identifier(id) => (false, id),
            Expr::CompoundIdentifier(parts) if parts.len() >= 2 => (true, &parts[parts.len() - 1]),
            _ => return false,
        };
        if column.value.eq_ident(&name.value) {
            return false;
        }
        // A bare name: the one derived relation that has it, when no table
        // could.
        if !qualified
            && scope
                .rels
                .iter()
                .any(|rel| !matches!(rel.source, Source::Derived { .. }))
        {
            return false;
        }
        let Some((r, c)) = self.column_of(item, scope) else {
            return false;
        };
        let rel = &scope.rels[r];
        let Source::Derived {
            query,
            opaque: false,
            ..
        } = &rel.source
        else {
            return false;
        };
        let Some(output) = rel.columns.as_ref().and_then(|columns| columns.get(c)) else {
            return false;
        };
        crate::exec::groups::merged_output_is_plain(query, c, output)
    }

    // ---- the check ------------------------------------------------------

    /// The first column `expr` reads that `det` does not determine, by its
    /// name in MySQL's errors.
    fn offending(
        &self,
        expr: &Expr,
        scope: &Scope,
        det: &Det,
        env: &Env,
        mode: Mode,
    ) -> Option<String> {
        let mut finder = Finder {
            checker: self,
            top: scope,
            det,
            mode,
            envs: vec![env.clone()],
            inner: Vec::new(),
            root: expr,
            skip: None,
            skipped_queries: 0,
            found: None,
        };
        let _ = expr.visit(&mut finder);
        finder.found
    }

    fn display(&self, scope: &Scope, (r, c): Col) -> String {
        let rel = &scope.rels[r];
        let column = rel
            .columns
            .as_ref()
            .and_then(|columns| columns.get(c))
            .map(String::as_str)
            .unwrap_or("");
        let display = crate::selectref::written_relation(&rel.display);
        format!("{display}.{column}")
    }

    fn check_select(
        &self,
        select: &Select,
        order_by: &[OrderByExpr],
        ctx: Ctx,
        env: &Env,
    ) -> Result<()> {
        let (groups, rollup) = group_exprs(select);
        if matches!(select.group_by, GroupByExpr::All(_)) {
            return Ok(());
        }
        let aggregated = select
            .projection
            .iter()
            .any(|item| item_expr(item).is_some_and(has_aggregate))
            || select.having.as_ref().is_some_and(has_aggregate);
        let distinct = matches!(select.distinct, Some(Distinct::Distinct)) && !order_by.is_empty();
        if groups.is_empty() && !aggregated && !distinct {
            return Ok(());
        }
        // MySQL drops an EXISTS subquery's GROUP BY when nothing reads it.
        if ctx == Ctx::Exists && !aggregated && select.having.is_none() {
            return Ok(());
        }
        let scope = self.scope(select, env);
        let items = self.items(select, &scope);
        let exempt =
            |expr: &Expr| ctx == Ctx::In && select.having.is_none() && !has_aggregate(expr);
        if !groups.is_empty() {
            let mut det = Det::default();
            // The items `GROUP BY` names that no other expression is.
            let mut grouped_items = HashSet::new();
            for group in &groups {
                let item = self.group_item(group, &scope, &items);
                let group = item.unwrap_or(group);
                if only_itself(group) {
                    grouped_items.extend(item.and_then(|item| {
                        items.iter().position(|other| {
                            other.expr.as_ref().is_some_and(|e| std::ptr::eq(e, item))
                        })
                    }));
                    continue;
                }
                match self.column_of(group, &scope) {
                    Some(col) => {
                        det.cols.insert(col);
                    }
                    None => {
                        det.exprs.insert(self.canonical(group, &scope));
                    }
                }
            }
            if !rollup {
                self.closure(&scope, &mut det);
            }
            let error = |n: usize, clause: String, col: String| Error::NotInGroupBy(n, clause, col);
            for (n, item) in items.iter().enumerate() {
                let Some(expr) = &item.expr else { continue };
                if exempt(expr) || grouped_items.contains(&n) {
                    continue;
                }
                if let Some(col) = self.offending(expr, &scope, &det, env, Mode::Group) {
                    return Err(error(n + 1, "SELECT list".into(), col));
                }
            }
            for (k, order) in order_by.iter().enumerate() {
                if names_item(&order.expr, &items) {
                    continue;
                }
                if let Some(col) = self.offending(&order.expr, &scope, &det, env, Mode::Group) {
                    return Err(error(k + 1, "ORDER BY clause".into(), col));
                }
            }
            self.check_windows(select, &scope, &det, env, &error)?;
        } else if aggregated {
            let mut det = Det::default();
            self.closure(&scope, &mut det);
            let error =
                |n: usize, clause: String, col: String| Error::NonAggregatedColumn(n, clause, col);
            for (n, item) in items.iter().enumerate() {
                let Some(expr) = &item.expr else { continue };
                if exempt(expr) {
                    continue;
                }
                if let Some(col) = self.offending(expr, &scope, &det, env, Mode::Group) {
                    return Err(error(n + 1, "SELECT list".into(), col));
                }
            }
            self.check_windows(select, &scope, &det, env, &error)?;
        }
        if distinct {
            let mut det = Det::default();
            for item in &items {
                let Some(expr) = &item.expr else { continue };
                if let Some(col) = self.column_of(expr, &scope) {
                    det.cols.insert(col);
                }
                det.exprs.insert(self.canonical(expr, &scope));
            }
            for (k, order) in order_by.iter().enumerate() {
                if names_item(&order.expr, &items) {
                    continue;
                }
                if let Some(col) = self.offending(&order.expr, &scope, &det, env, Mode::Distinct) {
                    return Err(Error::OrderNotInDistinct(k + 1, col));
                }
            }
        }
        Ok(())
    }

    /// The `PARTITION BY` and `ORDER BY` of each window the select list
    /// uses, numbered in each list, by the window's name.
    fn check_windows(
        &self,
        select: &Select,
        scope: &Scope,
        det: &Det,
        env: &Env,
        error: &dyn Fn(usize, String, String) -> Error,
    ) -> Result<()> {
        let mut specs: Vec<(String, WindowSpec)> = Vec::new();
        let mut named_done: HashSet<String> = HashSet::new();
        let mut windows: Vec<WindowType> = Vec::new();
        for item in &select.projection {
            if let Some(expr) = item_expr(item) {
                let _ = visit_own_exprs(expr, &mut |e| {
                    if let Expr::Function(f) = e {
                        if let Some(over) = &f.over {
                            windows.push(over.clone());
                        }
                    }
                    ControlFlow::<()>::Continue(())
                });
            }
        }
        for over in windows {
            match over {
                WindowType::NamedWindow(name) => {
                    add_named(select, &mut specs, &mut named_done, &name)
                }
                WindowType::WindowSpec(spec) => {
                    let name = match &spec.window_name {
                        Some(base) => {
                            add_named(select, &mut specs, &mut named_done, base);
                            base.value.clone()
                        }
                        None => "<unnamed window>".to_string(),
                    };
                    specs.push((name, spec));
                }
            }
        }
        for (name, spec) in specs {
            let clause = || format!("PARTITION BY or ORDER BY clause of window '{name}'");
            for (k, expr) in spec.partition_by.iter().enumerate() {
                if let Some(col) = self.offending(expr, scope, det, env, Mode::Group) {
                    return Err(error(k + 1, clause(), col));
                }
            }
            for (k, order) in spec.order_by.iter().enumerate() {
                if let Some(col) = self.offending(&order.expr, scope, det, env, Mode::Group) {
                    return Err(error(k + 1, clause(), col));
                }
            }
        }
        Ok(())
    }

    /// A view a query reads is checked where it is used, once.
    fn check_views(&self, select: &Select, env: &Env) -> Result<()> {
        let mut views = Vec::new();
        for table in &select.from {
            collect_tables(table, &mut views);
        }
        for name in views {
            if let [only] = name.0.as_slice() {
                if env.find(&only.value).is_some() {
                    continue;
                }
            }
            let Ok(key) = crate::exec::stored_table_ident(self.sess, name) else {
                continue;
            };
            let Some(query) = self.catalog.views.get(&key).cloned() else {
                continue;
            };
            if !self.views_checked.borrow_mut().insert(key) {
                continue;
            }
            if !self.enter() {
                continue;
            }
            let result = self.walk(&*query, &Env::default());
            self.leave();
            result?;
        }
        Ok(())
    }
}

/// The statement walk: every query, with the CTEs in scope and what kind
/// of subquery it is.
struct Walk<'c, 's> {
    checker: &'c Checker<'s>,
    envs: Vec<Env>,
    ctx: HashMap<*const Query, Ctx>,
    /// The definitions of CTEs no query uses: MySQL does not read them.
    dead: HashSet<*const Query>,
    dead_depth: usize,
    /// The CTEs a CTE's body sees (see [`Cte::visible`]), by its query.
    body_envs: HashMap<*const Query, Env>,
    error: Option<Error>,
}

impl Visitor for Walk<'_, '_> {
    type Break = ();

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        match expr {
            Expr::Exists { subquery, .. } => {
                self.ctx.insert(&**subquery as *const Query, Ctx::Exists);
            }
            Expr::InSubquery { subquery, .. } => {
                self.ctx.insert(&**subquery as *const Query, Ctx::In);
            }
            Expr::AnyOp { right, .. } | Expr::AllOp { right, .. } => {
                if let Expr::Subquery(subquery) = &**right {
                    self.ctx.insert(&**subquery as *const Query, Ctx::In);
                }
            }
            // As `rowcmp` writes them.
            Expr::Function(f)
                if crate::rowcmp::quantified(f).is_some()
                    || crate::rowcmp::is_row_membership(f) =>
            {
                if let FunctionArguments::List(list) = &f.args {
                    for arg in list.args.iter().skip(1) {
                        if let FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Subquery(q))) = arg
                        {
                            self.ctx.insert(&**q as *const Query, Ctx::In);
                        }
                    }
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        if self.dead.contains(&(query as *const Query)) {
            self.dead_depth += 1;
        }
        let base = match self.body_envs.remove(&(query as *const Query)) {
            Some(env) => env,
            None => self.envs.last().cloned().unwrap_or_default(),
        };
        let outer = base.0.len();
        let env = base.with(query);
        if let Some(with) = &query.with {
            for (i, cte) in with.cte_tables.iter().enumerate() {
                if let Some(entry) = env.0.get(outer + i) {
                    self.body_envs
                        .insert(&*cte.query as *const Query, env.for_body(entry));
                }
            }
        }
        self.envs.push(env);
        if let Some(with) = &query.with {
            let live = live_ctes(query);
            for (i, cte) in with.cte_tables.iter().enumerate() {
                if !live.contains(&i) {
                    self.dead.insert(&*cte.query as *const Query);
                }
            }
        }
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        let env = self.envs.pop().unwrap_or_default();
        let key = query as *const Query;
        if self.dead_depth == 0 {
            let ctx = self.ctx.get(&key).copied().unwrap_or(Ctx::Normal);
            let order_by: &[OrderByExpr] = match (query.body.as_ref(), &query.order_by) {
                (SetExpr::Select(_), Some(order_by)) if ctx == Ctx::Normal => &order_by.exprs,
                _ => &[],
            };
            let mut result = Ok(());
            for_each_select(&query.body, &mut |select| {
                if result.is_ok() {
                    result = self
                        .checker
                        .check_views(select, &env)
                        .and_then(|()| self.checker.check_select(select, order_by, ctx, &env));
                }
            });
            if let Err(error) = result {
                self.error = Some(error);
                return ControlFlow::Break(());
            }
        }
        if self.dead.contains(&key) {
            self.dead_depth -= 1;
        }
        ControlFlow::Continue(())
    }
}

/// The window `name` of `select`'s `WINDOW` clause, with the windows it is
/// built on, each once, by the name it was used by.
fn add_named(
    select: &Select,
    specs: &mut Vec<(String, WindowSpec)>,
    done: &mut HashSet<String>,
    name: &Ident,
) {
    let mut current = name.clone();
    for _ in 0..8 {
        if !done.insert(current.value.to_ascii_lowercase()) {
            return;
        }
        let found = select
            .named_window
            .iter()
            .find(|w| w.0.value.eq_ident(&current.value));
        match found.map(|w| &w.1) {
            Some(NamedWindowExpr::WindowSpec(spec)) => {
                specs.push((name.value.clone(), spec.clone()));
                match &spec.window_name {
                    Some(base) => current = base.clone(),
                    None => return,
                }
            }
            Some(NamedWindowExpr::NamedWindow(other)) => current = other.clone(),
            None => return,
        }
    }
}

/// The CTEs of `query`'s `WITH` that its body uses, through each other.
fn live_ctes(query: &Query) -> HashSet<usize> {
    let Some(with) = &query.with else {
        return HashSet::new();
    };
    let index = |name: &ObjectName| match name.0.as_slice() {
        [only] => with
            .cte_tables
            .iter()
            .position(|cte| cte.alias.name.value.eq_ident(&only.value)),
        _ => None,
    };
    let mut live: HashSet<usize> = HashSet::new();
    let mut roots = relation_names(&*query.body);
    if let Some(order_by) = &query.order_by {
        roots.extend(relation_names(&order_by.exprs));
    }
    let mut pending: Vec<usize> = roots.iter().filter_map(index).collect();
    while let Some(i) = pending.pop() {
        if live.insert(i) {
            pending.extend(
                relation_names(&*with.cte_tables[i].query)
                    .iter()
                    .filter_map(index),
            );
        }
    }
    live
}

fn collect_tables<'a>(table: &'a TableWithJoins, out: &mut Vec<&'a ObjectName>) {
    let factor = |factor: &'a TableFactor, out: &mut Vec<&'a ObjectName>| match factor {
        TableFactor::Table {
            name, args: None, ..
        } => out.push(name),
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => collect_tables(table_with_joins, out),
        _ => {}
    };
    factor(&table.relation, out);
    for join in &table.joins {
        factor(&join.relation, out);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Grouped: a window function's arguments are read, its window is not.
    Group,
    /// `DISTINCT ... ORDER BY`: window functions are not read.
    Distinct,
}

/// Finds the first column of the checked query an expression reads outside
/// what is determined, through its subqueries.
struct Finder<'a, 's> {
    checker: &'a Checker<'s>,
    top: &'a Scope,
    det: &'a Det,
    mode: Mode,
    envs: Vec<Env>,
    /// The scopes of the subqueries the walk is in.
    inner: Vec<Scope>,
    /// The expression checked: only it, as a whole, matches a grouped
    /// expression (`(a+1)*2` is refused for `GROUP BY a+1`, as in MySQL),
    /// and any part of a subquery does (`(SELECT t.a+1)`).
    root: *const Expr,
    /// An expression not to look into, until the walk leaves it.
    skip: Option<*const Expr>,
    skipped_queries: usize,
    found: Option<String>,
}

impl Finder<'_, '_> {
    fn column(&mut self, parts: &[Ident]) -> ControlFlow<()> {
        for scope in self.inner.iter().rev() {
            if !matches!(self.checker.resolve(scope, parts), Resolved::Absent) {
                return ControlFlow::Continue(());
            }
        }
        if let Resolved::Local(col) = self.checker.resolve(self.top, parts) {
            if !self.det.cols.contains(&col) {
                self.found = Some(self.checker.display(self.top, col));
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }

    /// Whether an aggregate in a subquery reads a column of that subquery:
    /// else it is the checked query's (`(SELECT COUNT(t.b) FROM s)`).
    fn reads_inner(&self, expr: &Expr) -> bool {
        let mut inner = false;
        let _ = visit_own_exprs(expr, &mut |e| {
            let parts = match e {
                Expr::Identifier(id) => std::slice::from_ref(id),
                Expr::CompoundIdentifier(parts) => parts.as_slice(),
                _ => return ControlFlow::Continue(()),
            };
            if self
                .inner
                .iter()
                .any(|scope| !matches!(self.checker.resolve(scope, parts), Resolved::Absent))
            {
                inner = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        inner
    }
}

impl Visitor for Finder<'_, '_> {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        if self.skip.is_some() {
            self.skipped_queries += 1;
            return ControlFlow::Continue(());
        }
        let env = self.envs.last().cloned().unwrap_or_default().with(query);
        let mut scope = Scope::default();
        for_each_select(&query.body, &mut |select| {
            let one = self.checker.scope(select, &env);
            scope.rels.extend(one.rels);
        });
        self.envs.push(env);
        self.inner.push(scope);
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
        if self.skipped_queries > 0 {
            self.skipped_queries -= 1;
        } else {
            self.envs.pop();
            self.inner.pop();
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if self.skip.is_some() {
            return ControlFlow::Continue(());
        }
        if (!self.inner.is_empty() || std::ptr::eq(expr, self.root))
            && !self.det.exprs.is_empty()
            && !matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_))
            && self
                .det
                .exprs
                .contains(&self.checker.canonical(expr, self.top))
        {
            self.skip = Some(expr);
            return ControlFlow::Continue(());
        }
        match expr {
            Expr::Identifier(id) => return self.column(std::slice::from_ref(id)),
            Expr::CompoundIdentifier(parts) => return self.column(parts),
            Expr::Function(f) => {
                let name = function_name(expr).unwrap_or_default();
                if name == "any_value" || name == "grouping" {
                    self.skip = Some(expr);
                } else if f.over.is_some() {
                    if self.mode == Mode::Distinct {
                        self.skip = Some(expr);
                    } else if self.inner.is_empty() {
                        // A window function's arguments; its window is
                        // checked as the window's.
                        self.skip = Some(expr);
                        if let FunctionArguments::List(list) = &f.args {
                            for arg in &list.args {
                                let arg = match arg {
                                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e))
                                    | FunctionArg::Named {
                                        arg: FunctionArgExpr::Expr(e),
                                        ..
                                    } => e,
                                    _ => continue,
                                };
                                let found = self.checker.offending(
                                    arg,
                                    self.top,
                                    self.det,
                                    self.envs.first().expect("an env"),
                                    self.mode,
                                );
                                if found.is_some() {
                                    self.found = found;
                                    return ControlFlow::Break(());
                                }
                            }
                        }
                    }
                } else if is_aggregate(expr) && (self.inner.is_empty() || !self.reads_inner(expr)) {
                    self.skip = Some(expr);
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if self.skip == Some(expr as *const Expr) {
            self.skip = None;
        }
        ControlFlow::Continue(())
    }
}

/// Functions whose value is not one for the whole query: a comparison with
/// one does not make a column constant (MySQL 8.4 measured: `b = RAND()`,
/// `b = NOW()`).
const NOT_CONSTANT: &[&str] = &[
    "rand",
    "uuid",
    "uuid_short",
    "sysdate",
    "now",
    "current_timestamp",
    "localtime",
    "localtimestamp",
    "curdate",
    "current_date",
    "curtime",
    "current_time",
    "utc_date",
    "utc_time",
    "utc_timestamp",
    "unix_timestamp",
    "connection_id",
    "last_insert_id",
    "found_rows",
    "row_count",
    "sleep",
    "get_lock",
    "release_lock",
    "is_free_lock",
    "is_used_lock",
    "benchmark",
];

/// Visit the expressions of `expr` outside its subqueries.
fn visit_own_exprs(expr: &Expr, each: &mut dyn FnMut(&Expr) -> ControlFlow<()>) -> ControlFlow<()> {
    struct Own<'f> {
        depth: usize,
        each: &'f mut dyn FnMut(&Expr) -> ControlFlow<()>,
    }
    impl Visitor for Own<'_> {
        type Break = ();
        fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.depth += 1;
            ControlFlow::Continue(())
        }
        fn post_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
            self.depth -= 1;
            ControlFlow::Continue(())
        }
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if self.depth == 0 {
                (self.each)(expr)
            } else {
                ControlFlow::Continue(())
            }
        }
    }
    expr.visit(&mut Own { depth: 0, each })
}

/// A SELECT without a FROM, or `FROM DUAL`.
fn reads_no_table(select: &Select) -> bool {
    match select.from.as_slice() {
        [] => true,
        [only] => {
            only.joins.is_empty()
                && matches!(&only.relation, TableFactor::Table { name, alias: None, .. }
                    if matches!(name.0.as_slice(), [n] if n.value.eq_ignore_ascii_case("dual")))
        }
        _ => false,
    }
}

fn split_and<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    match expr {
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => {
            split_and(left, out);
            split_and(right, out);
        }
        Expr::Nested(inner) => split_and(inner, out),
        other => out.push(other),
    }
}

/// Identifiers compared as the executor compares them.
trait EqIdent {
    fn eq_ident(&self, other: &str) -> bool;
}

impl EqIdent for str {
    fn eq_ident(&self, other: &str) -> bool {
        crate::predicate::identifier_eq(self, other)
    }
}

impl EqIdent for String {
    fn eq_ident(&self, other: &str) -> bool {
        crate::predicate::identifier_eq(self, other)
    }
}

/// Whether MySQL takes no other expression for `expr`, though written alike:
/// a subquery, or a comparison of rows but for `=`, `<>` and `<=>`, which it
/// reads as comparisons of the columns. `SELECT (SELECT ...) AS m ... GROUP
/// BY m` groups by the item; `GROUP BY (SELECT ...)` by another expression,
/// which determines nothing of the select list.
pub(crate) fn only_itself(expr: &Expr) -> bool {
    match strip(expr) {
        Expr::Subquery(_) | Expr::Exists { .. } | Expr::InSubquery { .. } => true,
        Expr::InList { expr, .. } => matches!(expr.as_ref(), Expr::Tuple(_)),
        Expr::BinaryOp { left, .. } => {
            matches!(left.as_ref(), Expr::Function(f) if crate::rowcmp::is_internal(f))
        }
        Expr::Function(f) => crate::rowcmp::is_internal(f),
        _ => false,
    }
}

fn strip(expr: &Expr) -> &Expr {
    match expr {
        Expr::Nested(inner) => strip(inner),
        other => other,
    }
}

fn item_expr(item: &SelectItem) -> Option<&Expr> {
    match item {
        SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => Some(expr),
        _ => None,
    }
}

/// The name a select item has as a result column.
fn item_name(expr: &Expr) -> String {
    match expr {
        Expr::Identifier(id) => id.value.clone(),
        Expr::CompoundIdentifier(parts) => {
            parts.last().map(|i| i.value.clone()).unwrap_or_default()
        }
        other => other.to_string(),
    }
}

/// Whether an `ORDER BY` item is a select-list name (an alias): the item it
/// names is checked as the select list's.
fn names_item(expr: &Expr, items: &[Item]) -> bool {
    match strip(expr) {
        Expr::Identifier(id) => items.iter().any(|item| {
            item.alias
                .as_ref()
                .is_some_and(|alias| alias.eq_ident(&id.value))
        }),
        _ => false,
    }
}

/// `ANY_VALUE(x)` is `x`, the item keeping its name: MySQL's function only
/// tells `ONLY_FULL_GROUP_BY` not to check `x`. A statement that stores its
/// queries keeps it, to be checked where they run.
pub(crate) fn strip_any_value<V: sqlparser::ast::VisitMut + Visit>(node: &mut V) {
    fn is_any_value(expr: &Expr) -> bool {
        function_name(expr).is_some_and(|name| name == "any_value")
            && matches!(expr, Expr::Function(f) if f.over.is_none())
    }
    let mut found = false;
    let _ = sqlparser::ast::visit_expressions(&*node, |expr| {
        if is_any_value(expr) {
            found = true;
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    if !found {
        return;
    }
    crate::sessfn::keeping_column_names(node, |node| {
        let _ = sqlparser::ast::visit_expressions_mut(node, |expr| {
            if is_any_value(expr) {
                if let Expr::Function(f) = expr {
                    if let FunctionArguments::List(list) = &mut f.args {
                        if let [FunctionArg::Unnamed(FunctionArgExpr::Expr(arg))] =
                            list.args.as_mut_slice()
                        {
                            let arg = std::mem::replace(arg, Expr::Value(SqlValue::Null));
                            // Two pairs tell it from a column in one
                            // (see `assign::same`).
                            *expr = Expr::Nested(Box::new(Expr::Nested(Box::new(arg))));
                        }
                    }
                }
            }
            ControlFlow::<()>::Continue(())
        });
    });
}

/// [`strip_any_value`] of a statement, unless it stores its queries.
pub(crate) fn strip_any_value_in(stmt: &mut Statement) {
    if !stores_queries(stmt) {
        strip_any_value(stmt);
    }
}
