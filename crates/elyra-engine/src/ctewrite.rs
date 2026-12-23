//! `WITH ... UPDATE` and `WITH ... DELETE`, which sqlparser 0.53 does not
//! read. The WITH and the statement after it are parsed apart, and each part
//! of the statement that names one of the CTEs is given the WITH: a subquery
//! as its own, and a table of the FROM as the derived table
//! `(WITH ... SELECT * FROM q) q`.

use std::ops::ControlFlow;

use elyra_core::{Error, Result};
use sqlparser::ast::{
    FromTable, Ident, ObjectName, Query, SetExpr, Statement, TableAlias, TableFactor,
    TableWithJoins, Visit, VisitMut, Visitor, VisitorMut, With,
};

use crate::{exec, spanned_tokens, sqllex, stmtform, Frontend, SpanTok};

/// Where the UPDATE or DELETE after the WITH that `sql` starts with begins.
/// 1064 for an INSERT or REPLACE, whose WITH stands before its SELECT.
pub(crate) fn split(sql: &str) -> Result<Option<usize>> {
    let lead = sql.trim_start().as_bytes();
    if lead.len() < 4 || !lead[..4].eq_ignore_ascii_case(b"with") {
        return Ok(None);
    }
    let mut depth = 0usize;
    for (kind, at) in spanned_tokens(sql) {
        match kind {
            SpanTok::Punct(b'(') => depth += 1,
            SpanTok::Punct(b')') => depth = depth.saturating_sub(1),
            SpanTok::Word if depth == 0 => {
                let word = &sql[at.clone()];
                let is = |kws: [&str; 2]| kws.iter().any(|kw| word.eq_ignore_ascii_case(kw));
                if is(["UPDATE", "DELETE"]) {
                    return Ok(Some(at.start));
                }
                if is(["INSERT", "REPLACE"]) {
                    return Err(Error::Parse(sqllex::syntax_error_at(sql, at.start)));
                }
                if is(["SELECT", "TABLE"]) || word.eq_ignore_ascii_case("VALUES") {
                    return Ok(None);
                }
            }
            _ => {}
        }
    }
    Ok(None)
}

/// The UPDATE or DELETE `frontend` with the CTEs of `head`, a `WITH ...
/// SELECT 1`.
pub(crate) fn join(head: Frontend, mut frontend: Frontend) -> Result<Frontend> {
    let with = match <[Statement; 1]>::try_from(head.statements) {
        Ok([Statement::Query(query)]) => query.with,
        _ => None,
    };
    let (Some(with), [statement]) = (with, frontend.statements.as_mut_slice()) else {
        return Err(Error::Parse("a WITH without its statement".into()));
    };
    exec::validate_unique_cte_names(&with)?;
    let mut attach = Attach {
        with: &with,
        depth: 0,
    };
    let _ = VisitMut::visit(statement, &mut attach);
    if let Some(modifiers) = &mut frontend.update_modifiers {
        let _ = VisitMut::visit(&mut modifiers.order_by, &mut attach);
    }
    // A single target that is a CTE. Of several tables the executor finds it.
    let (target, operation) = match statement {
        Statement::Update { table, from, .. } => {
            let alone = table.joins.is_empty() && from.is_none();
            (alone.then_some(&table.relation), "UPDATE")
        }
        Statement::Delete(delete) => {
            let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) = &delete.from;
            let target = match from.as_slice() {
                [one] if one.joins.is_empty() && delete.using.is_none() => Some(&one.relation),
                _ => None,
            };
            (target, "DELETE")
        }
        _ => (None, ""),
    };
    if let Some(TableFactor::Table { name, alias, .. }) = target {
        if named(&with, name) {
            let called = alias.as_ref().map_or(&name.0[0], |alias| &alias.name);
            return Err(exec::not_updatable(
                std::slice::from_ref(&called.value),
                operation,
            ));
        }
    }
    match statement {
        Statement::Update { table, from, .. } => {
            derive(&with, std::slice::from_mut(table));
            if let Some(from) = from {
                derive(&with, std::slice::from_mut(from));
            }
        }
        Statement::Delete(delete) => match &mut delete.using {
            // The FROM names the targets, by what USING calls them.
            Some(using) => derive(&with, using),
            None => {
                let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) =
                    &mut delete.from;
                derive(&with, from);
            }
        },
        _ => {}
    }
    frontend.extras.hints.extend(head.extras.hints);
    frontend.extras.partitions |= head.extras.partitions;
    Ok(frontend)
}

/// Whether `name` is one of the CTEs of `with`.
fn named(with: &With, name: &ObjectName) -> bool {
    let [name] = name.0.as_slice() else {
        return false;
    };
    let mut names = with.cte_tables.iter().map(|cte| &cte.alias.name.value);
    names.any(|cte| cte.eq_ignore_ascii_case(&name.value))
}

/// Gives the WITH to each outermost query that names one of its CTEs.
struct Attach<'a> {
    with: &'a With,
    depth: usize,
}

impl VisitorMut for Attach<'_> {
    type Break = ();

    fn pre_visit_query(&mut self, query: &mut Query) -> ControlFlow<()> {
        self.depth += 1;
        if self.depth > 1 || !uses(self.with, query) {
            return ControlFlow::Continue(());
        }
        // Its own WITH hides names of this one, and may read them.
        if query.with.is_some() {
            *query = stmtform::query(SetExpr::Query(Box::new(query.clone())));
        }
        query.with = Some(self.with.clone());
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _: &mut Query) -> ControlFlow<()> {
        self.depth -= 1;
        ControlFlow::Continue(())
    }
}

fn uses(with: &With, query: &Query) -> bool {
    struct Uses<'a>(&'a With);
    impl Visitor for Uses<'_> {
        type Break = ();
        fn pre_visit_relation(&mut self, name: &ObjectName) -> ControlFlow<()> {
            match named(self.0, name) {
                true => ControlFlow::Break(()),
                false => ControlFlow::Continue(()),
            }
        }
    }
    Visit::visit(query, &mut Uses(with)).is_break()
}

/// Make derived tables of the CTEs among the tables of `from`.
fn derive(with: &With, from: &mut [TableWithJoins]) {
    for table in from {
        let joined = table.joins.iter_mut().map(|join| &mut join.relation);
        for factor in std::iter::once(&mut table.relation).chain(joined) {
            match factor {
                TableFactor::NestedJoin {
                    table_with_joins, ..
                } => derive(with, std::slice::from_mut(&mut **table_with_joins)),
                TableFactor::Table { name, alias, .. } if named(with, name) => {
                    let alias = alias.take().unwrap_or_else(|| TableAlias {
                        name: Ident::new(name.0[0].value.clone()),
                        columns: Vec::new(),
                    });
                    let cte = TableWithJoins {
                        relation: factor.clone(),
                        joins: Vec::new(),
                    };
                    let all = stmtform::select_all(cte, None);
                    let mut subquery = stmtform::query(SetExpr::Select(Box::new(all)));
                    subquery.with = Some(with.clone());
                    *factor = TableFactor::Derived {
                        lateral: false,
                        subquery: Box::new(subquery),
                        alias: Some(alias),
                    };
                }
                _ => {}
            }
        }
    }
}
