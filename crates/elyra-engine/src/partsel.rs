//! `t PARTITION (p0, p1)`: the rows of some partitions.
//!
//! A partitioned table is stored as one, so a partition is a condition on the
//! rows. It joins the statement's `WHERE`; where an outer join comes between,
//! the table is read in a derived table. An INSERT's or REPLACE's rows are
//! held to it instead ([`written`]).

use std::collections::HashMap;
use std::ops::ControlFlow;

use elyra_core::{Error, Result};
use sqlparser::ast::{
    Assignment, AssignmentTarget, BinaryOperator, Expr, Ident, JoinOperator, ObjectName, Query,
    Select, SetExpr, Statement, TableAlias, TableFactor, TableWithJoins, Visit, VisitMut, Visitor,
    VisitorMut,
};

use crate::{catalog, exec, stmtform, Session};

/// The table and partitions of a factor, as [`Conditions`] knows them.
type Key = (ObjectName, Vec<Ident>);

/// For each use of `PARTITION (...)`: the condition, over the columns of the
/// qualifier it is given, and the partitioning column.
type Conditions = HashMap<Key, Condition>;

#[derive(Debug, Clone)]
pub(crate) struct Condition {
    column: String,
    /// The condition's SQL, with `{c}` for the column.
    template: String,
}

impl Condition {
    fn expr(&self, qualifier: Option<&Ident>) -> Result<Expr> {
        let quote = |name: &str| format!("`{}`", name.replace('`', "``"));
        let column = match qualifier {
            Some(q) => format!("{}.{}", quote(&q.value), quote(&self.column)),
            None => quote(&self.column),
        };
        exec::parse_scalar_expr(&format!("({})", self.template.replace("{c}", &column)))
    }
}

/// The condition of being in one of `partitions` of the stored table `table`,
/// which the statement calls `shown`.
async fn condition(
    db: &Session,
    table: &str,
    shown: &str,
    partitions: &[Ident],
) -> Result<Condition> {
    let Some(spec) = catalog::load_partspec(db, table).await? else {
        return Err(Error::Raised(
            1747,
            "PARTITION () clause on non partitioned table".into(),
        ));
    };
    let unknown = |name: &Ident| {
        Error::Raised(
            1735,
            format!("Unknown partition '{}' in table '{shown}'", name.value),
        )
    };
    let not_known = || {
        Error::Unsupported(format!(
            "selecting partitions of '{shown}', which is not partitioned by whole numbers in a \
             column"
        ))
    };
    let def = catalog::load(db, table).await?;
    if !def
        .schema
        .columns
        .iter()
        .any(|c| c.name.eq_ignore_ascii_case(&spec.column))
    {
        return Err(not_known());
    }
    let mut any = Vec::with_capacity(partitions.len());
    for name in partitions {
        if spec.method == "HASH" {
            let number = (0..spec.hash_count)
                .find(|n| name.value.eq_ignore_ascii_case(&format!("p{n}")))
                .ok_or_else(|| unknown(name))?;
            any.push(format!(
                "COALESCE(ABS({{c}}) % {}, 0) = {number}",
                spec.hash_count
            ));
            continue;
        }
        let at = spec
            .parts
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(&name.value))
            .ok_or_else(|| unknown(name))?;
        let part = &spec.parts[at];
        if spec.method == "LIST" {
            if part.list_values.is_empty() {
                return Err(not_known());
            }
            let values: Vec<String> = part.list_values.iter().map(i64::to_string).collect();
            any.push(format!("{{c}} IN ({})", values.join(", ")));
            continue;
        }
        // Only the last bound may be MAXVALUE; another that is not a number
        // was not understood when the table was created.
        let bounds = &spec.parts[..spec.parts.len() - 1];
        if bounds.iter().any(|p| p.less_than.is_none()) {
            return Err(not_known());
        }
        let mut all = Vec::new();
        if let Some(low) = at.checked_sub(1).and_then(|n| spec.parts[n].less_than) {
            all.push(format!("{{c}} >= {low}"));
        }
        if let Some(high) = part.less_than {
            all.push(format!("{{c}} < {high}"));
        }
        let all = match all.is_empty() {
            true => "1 = 1".to_string(),
            false => all.join(" AND "),
        };
        // NULL is in the first partition.
        any.push(match at {
            0 => format!("({all}) OR {{c}} IS NULL"),
            _ => format!("({all})"),
        });
    }
    Ok(Condition {
        column: spec.column.clone(),
        template: any.join(" OR "),
    })
}

/// The condition the rows of an `INSERT INTO t PARTITION (...)` are held to.
pub(crate) async fn written(
    db: &Session,
    table: &str,
    partitions: &[Expr],
) -> Result<(String, Expr)> {
    let names: Vec<Ident> = partitions
        .iter()
        .map(|e| match e {
            Expr::Identifier(name) => Ok(name.clone()),
            other => Err(Error::Parse(format!("not a partition: {other}"))),
        })
        .collect::<Result<_>>()?;
    let shown = crate::session::temp_table_client_name(table);
    let condition = condition(db, table, shown, &names).await?;
    let expr = condition.expr(None)?;
    Ok((condition.column, expr))
}

/// Put the conditions of every `PARTITION (...)` of the statement `node` into
/// it.
pub(crate) async fn apply(db: &Session, node: &mut Statement) -> Result<()> {
    let mut uses = Uses::default();
    let _ = Visit::visit(node, &mut uses);
    if uses.0.is_empty() {
        return Ok(());
    }
    // It is stored as text, which would have no condition.
    if matches!(node, Statement::CreateView { .. }) {
        return Err(Error::Unsupported("PARTITION (...) in a view".into()));
    }
    let mut conditions = Conditions::new();
    for (name, partitions) in uses.0 {
        let table = exec::stored_table_ident(db, &name)?;
        // A table that is not there is the statement's error to report.
        catalog::load(db, &table).await?;
        let shown = name.0.last().map_or(table.as_str(), |n| n.value.as_str());
        let condition = condition(db, &table, shown, &partitions).await?;
        conditions.insert((name, partitions), condition);
    }
    let mut put = Put {
        conditions,
        error: None,
    };
    let _ = VisitMut::visit(node, &mut put);
    put.error.map_or(Ok(()), Err)
}

#[derive(Default)]
struct Uses(Vec<Key>);

impl Visitor for Uses {
    type Break = ();

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        if let TableFactor::Table {
            name, partitions, ..
        } = factor
        {
            if !partitions.is_empty() {
                self.0.push((name.clone(), partitions.clone()));
            }
        }
        ControlFlow::Continue(())
    }
}

struct Put {
    conditions: Conditions,
    error: Option<Error>,
}

/// Whether a condition on any table of `from` may stand in the `WHERE`.
fn only_inner(from: &[TableWithJoins]) -> bool {
    from.iter().flat_map(|t| &t.joins).all(|join| {
        matches!(
            join.join_operator,
            JoinOperator::Inner(_) | JoinOperator::CrossJoin
        )
    })
}

impl Put {
    /// The condition of `factor`, whose `PARTITION (...)` is taken out.
    fn take(&self, factor: &mut TableFactor) -> Result<Option<(String, Expr)>> {
        let TableFactor::Table {
            name,
            alias,
            partitions,
            ..
        } = factor
        else {
            return Ok(None);
        };
        if partitions.is_empty() {
            return Ok(None);
        }
        let key = (name.clone(), std::mem::take(partitions));
        let condition = &self.conditions[&key];
        let qualifier = alias.as_ref().map(|a| &a.name).or(key.0 .0.last());
        Ok(Some((condition.column.clone(), condition.expr(qualifier)?)))
    }

    /// Move the conditions of `from` into `selection`; the partitioning
    /// columns they are on.
    fn move_to_where(
        &self,
        from: &mut [TableWithJoins],
        selection: &mut Option<Expr>,
    ) -> Result<Vec<String>> {
        let mut columns = Vec::new();
        for table in from {
            let factors = std::iter::once(&mut table.relation)
                .chain(table.joins.iter_mut().map(|join| &mut join.relation));
            for factor in factors {
                let Some((column, condition)) = self.take(factor)? else {
                    continue;
                };
                columns.push(column);
                *selection = Some(match selection.take() {
                    None => condition,
                    Some(own) => Expr::BinaryOp {
                        left: Box::new(Expr::Nested(Box::new(own))),
                        op: BinaryOperator::And,
                        right: Box::new(condition),
                    },
                });
            }
        }
        Ok(columns)
    }

    fn query(&self, body: &mut SetExpr) -> Result<()> {
        match body {
            SetExpr::Select(select) if only_inner(&select.from) => {
                let Select {
                    from, selection, ..
                } = select.as_mut();
                self.move_to_where(from, selection).map(|_| ())
            }
            SetExpr::SetOperation { left, right, .. } => {
                self.query(left)?;
                self.query(right)
            }
            _ => Ok(()),
        }
    }

    fn write(&self, statement: &mut Statement) -> Result<()> {
        let outer = || {
            Error::Unsupported("PARTITION (...) in an UPDATE or DELETE with an outer join".into())
        };
        match statement {
            Statement::Update {
                table,
                assignments,
                selection,
                ..
            } => {
                let from = std::slice::from_mut(table);
                if !only_inner(from) {
                    return if uses(from) { Err(outer()) } else { Ok(()) };
                }
                let columns = self.move_to_where(from, selection)?;
                let moves = |a: &Assignment| {
                    matches!(&a.target, AssignmentTarget::ColumnName(name)
                        if name.0.last().is_some_and(|c| columns
                            .iter()
                            .any(|column| column.eq_ignore_ascii_case(&c.value))))
                };
                // It may leave the partitions the statement names (1748).
                if assignments.iter().any(moves) {
                    return Err(Error::Unsupported(
                        "UPDATE t PARTITION (...) of the partitioning column".into(),
                    ));
                }
                Ok(())
            }
            Statement::Delete(delete) => {
                let selection = &mut delete.selection;
                let (sqlparser::ast::FromTable::WithFromKeyword(from)
                | sqlparser::ast::FromTable::WithoutKeyword(from)) = &mut delete.from;
                for from in std::iter::once(from).chain(delete.using.as_mut()) {
                    if !only_inner(from) {
                        if uses(from) {
                            return Err(outer());
                        }
                        continue;
                    }
                    self.move_to_where(from, selection)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// Whether a table of `from` has a `PARTITION (...)`.
fn uses(from: &[TableWithJoins]) -> bool {
    let mut uses = Uses::default();
    for table in from {
        let _ = Visit::visit(table, &mut uses);
    }
    !uses.0.is_empty()
}

impl VisitorMut for Put {
    type Break = ();

    fn pre_visit_statement(&mut self, statement: &mut Statement) -> ControlFlow<()> {
        self.keep(|put| put.write(statement))
    }

    fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
        self.keep(|put| put.query(&mut query.body))
    }

    /// What an outer join kept out of the `WHERE`.
    fn pre_visit_table_factor(&mut self, factor: &mut TableFactor) -> ControlFlow<()> {
        self.keep(|put| {
            let Some((_, condition)) = put.take(factor)? else {
                return Ok(());
            };
            let TableFactor::Table { name, alias, .. } = &*factor else {
                return Ok(());
            };
            let alias = alias.clone().or_else(|| {
                name.0.last().map(|name| TableAlias {
                    name: name.clone(),
                    columns: Vec::new(),
                })
            });
            let table = TableWithJoins {
                relation: factor.clone(),
                joins: Vec::new(),
            };
            let select = stmtform::select_all(table, Some(condition));
            *factor = TableFactor::Derived {
                lateral: false,
                subquery: Box::new(stmtform::query(SetExpr::Select(Box::new(select)))),
                alias,
            };
            Ok(())
        })
    }
}

impl Put {
    fn keep(&mut self, put: impl FnOnce(&Self) -> Result<()>) -> ControlFlow<()> {
        match put(self) {
            Ok(()) => ControlFlow::Continue(()),
            Err(error) => {
                self.error = Some(error);
                ControlFlow::Break(())
            }
        }
    }
}
