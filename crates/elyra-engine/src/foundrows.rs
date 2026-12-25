//! `FOUND_ROWS()`: how many rows the last statement found.
//!
//! That is the rows a query returned and those its OFFSET left out, and with
//! `SELECT SQL_CALC_FOUND_ROWS` what it had returned without its LIMIT. Rows
//! that are streamed are counted as they are read (see
//! `RowStream::count_in`).

use elyra_core::{Result, Value};
use sqlparser::ast::{Query, SetExpr, Statement};

use crate::{diag, exec, Engine, QueryResult, RowStream, Session};

/// The rows a LIMIT and OFFSET keep.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Slice {
    offset: usize,
    limit: Option<usize>,
}

fn slice_of(query: &Query) -> Result<Slice> {
    Ok(Slice {
        offset: match &query.offset {
            Some(offset) => exec::eval_usize(&offset.value)?,
            None => 0,
        },
        limit: query.limit.as_ref().map(exec::eval_usize).transpose()?,
    })
}

/// Take the LIMIT of a query that counts its rows out of it, and the LIMIT of
/// the query in parentheses that is all of it: `(SELECT ... LIMIT 5) LIMIT 2`.
/// `None`: it has none.
pub(crate) fn take_limit(stmt: &mut Statement) -> Result<Option<Slice>> {
    let Statement::Query(query) = stmt else {
        return Ok(None);
    };
    let mut query = query.as_mut();
    let mut kept: Option<Slice> = None;
    loop {
        if query.limit.is_some() || query.offset.is_some() {
            let own = slice_of(query)?;
            query.limit = None;
            query.offset = None;
            kept = Some(match kept {
                None => own,
                Some(outer) => {
                    let left = own.limit.map(|limit| limit.saturating_sub(outer.offset));
                    Slice {
                        offset: own.offset.saturating_add(outer.offset),
                        limit: match (left, outer.limit) {
                            (Some(a), Some(b)) => Some(a.min(b)),
                            (a, b) => a.or(b),
                        },
                    }
                }
            });
        }
        // What is ordered after an inner LIMIT needs that LIMIT applied first.
        if query.order_by.is_some() || !matches!(query.body.as_ref(), SetExpr::Query(_)) {
            return Ok(kept);
        }
        let SetExpr::Query(inner) = query.body.as_mut() else {
            unreachable!("matched above");
        };
        query = inner.as_mut();
    }
}

/// Read every row, count it, and leave those of `kept` in `rows`.
async fn keep(sess: &Session, rows: &mut RowStream, kept: Slice) -> Result<()> {
    let mut out: Vec<Vec<Value>> = Vec::new();
    let end = kept
        .limit
        .map_or(usize::MAX, |limit| kept.offset.saturating_add(limit));
    let mut found = 0usize;
    loop {
        let batch = rows.next_batch(1024).await?;
        if batch.is_empty() {
            break;
        }
        for row in batch {
            if found >= kept.offset && found < end {
                out.push(row);
            }
            found += 1;
        }
    }
    *rows = RowStream::literal(rows.schema.clone(), out);
    sess.count_found_rows(rows, 0);
    sess.set_found_rows(found as u64);
    Ok(())
}

/// How a statement's rows are counted for `FOUND_ROWS()`.
#[derive(Debug)]
pub(crate) enum Counted {
    /// A query without an OFFSET.
    Rows,
    /// A query with one: the rows it leaves out, and the query without it,
    /// which counts them where there are fewer.
    Offset(usize, Box<Query>),
    /// The first number of its info: an UPDATE's rows matched, an `INSERT ...
    /// SELECT`'s records.
    Info,
    /// It leaves `FOUND_ROWS()` as it was.
    Not,
}

impl Counted {
    pub(crate) fn of(stmt: &Statement) -> Self {
        match stmt {
            Statement::Query(query) => {
                let Some(offset) = &query.offset else {
                    return Counted::Rows;
                };
                match exec::eval_usize(&offset.value) {
                    // `LIMIT 0` finds none.
                    Ok(skipped)
                        if skipped > 0
                            && !matches!(slice_of(query), Ok(own) if own.limit == Some(0)) =>
                    {
                        let mut all = query.clone();
                        all.offset = None;
                        all.limit = Some(offset.value.clone());
                        Counted::Offset(skipped, all)
                    }
                    _ => Counted::Rows,
                }
            }
            Statement::Update { .. } => Counted::Info,
            Statement::Insert(insert) => match insert.source.as_ref().map(|s| s.body.as_ref()) {
                None | Some(SetExpr::Values(_)) => Counted::Not,
                Some(_) => Counted::Info,
            },
            _ => Counted::Not,
        }
    }
}

impl Engine {
    pub(crate) async fn count_found_rows(
        &self,
        sess: &Session,
        kept: Option<Slice>,
        counted: Counted,
        before: Option<crate::uservar::UserVars>,
        mut result: QueryResult,
    ) -> Result<QueryResult> {
        if let (Some(kept), QueryResult::Rows(rows)) = (kept, &mut result) {
            keep(sess, rows, kept).await?;
            return Ok(result);
        }
        match (&mut result, counted) {
            (QueryResult::Rows(rows), Counted::Offset(skipped, all)) => {
                sess.count_found_rows(rows, skipped);
                // Past the last row: there are fewer than it left out.
                if rows.known_len() == Some(0) {
                    // Counted as it ran: from the variables as they were, and
                    // they are not assigned again.
                    let after = diag::assigned_vars();
                    if let Some(before) = before {
                        diag::with_user_vars(|vars| *vars = before)?;
                    }
                    let once = diag::once_scope();
                    let all = exec::select(sess, &self.vindex, &all).await;
                    drop(once);
                    if let Some(after) = after {
                        diag::with_user_vars(|vars| *vars = after)?;
                    }
                    if let QueryResult::Rows(mut all) = all? {
                        let none = Slice {
                            offset: 0,
                            limit: Some(0),
                        };
                        keep(sess, &mut all, none).await?;
                    }
                }
            }
            (QueryResult::Rows(rows), _) => sess.count_found_rows(rows, 0),
            (
                QueryResult::AffectedInfo { info, .. } | QueryResult::Insert { info, .. },
                Counted::Info,
            ) => {
                let number = info
                    .split(|c: char| !c.is_ascii_digit())
                    .find(|digits| !digits.is_empty());
                if let Some(number) = number.and_then(|n| n.parse().ok()) {
                    sess.set_found_rows(number);
                }
            }
            _ => {}
        }
        Ok(result)
    }
}
