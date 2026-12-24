//! `UPDATE` and `DELETE ... ORDER BY ... LIMIT n` read in the order of an
//! index, up to the limit, where the whole table was read and sorted.
//!
//! What it finds is what sorting finds: the first rows by the order, and of
//! rows equal by it those first in the order of the primary key, whichever way
//! the order goes. A walk that cannot answer -- the filter passes too few of
//! the rows it reads, the index is not what the table's rows say -- answers
//! nothing, and the caller sorts.

use elyra_core::{Collation, Result, Value};
use sqlparser::ast::Expr;

use crate::catalog::{IndexDef, TableDef};
use crate::cexpr::CExpr;
use crate::exec::{order_col_index, ordered_scan_budget, predicate_constraints, KeyedRow};
use crate::index::{indexnull_scan_prefix, prefix_upper_bound};
use crate::keyenc;
use crate::session::Session;

/// The most entries read at a time.
const BATCH: usize = 4096;

/// A stretch of the keyspace whose keys are in the order wanted.
struct Stretch {
    start: Vec<u8>,
    end: Vec<u8>,
    /// What every key in it starts with, before the columns of the order.
    base: Vec<u8>,
    /// The columns of the order, as they follow `base` in a key: those the
    /// index has, and those of the primary key after them.
    head: Vec<(usize, Collation)>,
    tail: Vec<(usize, Collation)>,
    /// Whether `tail` comes after an index's values, which end with a zero.
    after_values: bool,
}

impl Stretch {
    /// What the keys of the rows equal to `row` by the order start with.
    fn group(&self, row: &[Value]) -> Result<Vec<u8>> {
        let mut key = self.base.clone();
        for (column, collation) in &self.head {
            key.extend(keyenc::encode_coll(&row[*column], *collation)?);
        }
        if self.after_values && !self.tail.is_empty() {
            key.push(0);
        }
        for (column, collation) in &self.tail {
            key.extend(keyenc::encode_coll(&row[*column], *collation)?);
        }
        Ok(key)
    }
}

/// How to read a table in the order wanted.
pub(crate) struct Walk {
    /// In the order to read them, each from its end when `descending`.
    stretches: Vec<Stretch>,
    descending: bool,
    /// The keys are the rows' own, not an index's entries for them.
    clustered: bool,
    /// Rows equal by the order follow each other by primary key.
    ties_by_key: bool,
    /// The filter bounds what is read: a constant for the first columns of the
    /// index, or a range of the order's first column.
    pub(crate) bounded: bool,
}

/// The walk for `order` over the rows `filter` passes, if an index has one.
pub(crate) fn plan(
    def: &TableDef,
    order: &[(Expr, bool)],
    filter: Option<&Expr>,
) -> Result<Option<Walk>> {
    let Some((_, ascending)) = order.first() else {
        return Ok(None);
    };
    if order.iter().any(|(_, asc)| asc != ascending) {
        return Ok(None);
    }
    // Asked for each row read, and there are fewer now.
    if filter.is_some_and(|f| crate::predicate::is_volatile(f) || crate::storedfn::calls(f)) {
        return Ok(None);
    }
    let columns: Option<Vec<usize>> = order.iter().map(|(e, _)| order_col_index(def, e)).collect();
    let Some(columns) = columns else {
        return Ok(None);
    };
    let (equal, ranges) = predicate_constraints(def, filter)?;
    let collated = |columns: &[usize]| -> Vec<(usize, Collation)> {
        columns.iter().map(|&c| (c, def.collation_of(c))).collect()
    };
    // Between the bounds the filter sets on the first column after `base`.
    // One with no key (`v > NULL`) is left to the filter.
    let bounds = |base: &[u8], column: usize| -> (Vec<u8>, Vec<u8>, bool) {
        let at = |value: &Value| {
            let mut key = base.to_vec();
            key.extend(keyenc::encode_coll(value, def.collation_of(column)).ok()?);
            Some(key)
        };
        let (lo, hi) = match ranges.get(&column) {
            Some((lo, hi)) => (lo.as_ref(), hi.as_ref()),
            None => (None, None),
        };
        let start = lo.and_then(|(value, inclusive)| {
            let key = at(value)?;
            Some(if *inclusive {
                key
            } else {
                prefix_upper_bound(&key)
            })
        });
        let end = hi.and_then(|(value, inclusive)| {
            let key = at(value)?;
            Some(if *inclusive {
                prefix_upper_bound(&key)
            } else {
                key
            })
        });
        let bounded = start.is_some() || end.is_some();
        (
            start.unwrap_or_else(|| base.to_vec()),
            end.unwrap_or_else(|| prefix_upper_bound(base)),
            bounded,
        )
    };

    if def.has_pk() && def.pk_cols.starts_with(&columns) {
        let base = def.data_prefix();
        let (start, end, bounded) = bounds(&base, columns[0]);
        return Ok(Some(Walk {
            stretches: vec![Stretch {
                start,
                end,
                base,
                head: collated(&columns),
                tail: Vec::new(),
                after_values: false,
            }],
            descending: !ascending,
            clustered: true,
            ties_by_key: true,
            bounded,
        }));
    }

    let mut best: Option<Walk> = None;
    for index in &def.indexes {
        if index.vector || index.fulltext || def.has_json_col(&index.cols) {
            continue;
        }
        let collation = |at: usize| index.col_collations.get(at).copied().unwrap_or_default();
        if (0..index.cols.len()).any(|at| collation(at) != def.collation_of(index.cols[at])) {
            continue;
        }
        // `WHERE a = 1 ORDER BY b` by an index on (a, b).
        let fixed = index
            .cols
            .iter()
            .take_while(|column| {
                !columns.contains(column)
                    && equal.get(column).is_some_and(|value| {
                        keyenc::encode_coll(value, def.collation_of(**column)).is_ok()
                    })
            })
            .count();
        let Some(walk) = index_walk(def, index, fixed, &columns, &equal, &collated, &bounds)?
        else {
            continue;
        };
        let walk = Walk {
            descending: !ascending,
            ..walk
        };
        if best
            .as_ref()
            .is_none_or(|best| (walk.bounded, walk.ties_by_key) > (best.bounded, best.ties_by_key))
        {
            best = Some(walk);
        }
    }
    Ok(best)
}

/// The walk of `index` for an ascending order by `columns`, with its first
/// `fixed` columns held to the values in `equal`.
fn index_walk(
    def: &TableDef,
    index: &IndexDef,
    fixed: usize,
    columns: &[usize],
    equal: &std::collections::HashMap<usize, Value>,
    collated: &impl Fn(&[usize]) -> Vec<(usize, Collation)>,
    bounds: &impl Fn(&[u8], usize) -> (Vec<u8>, Vec<u8>, bool),
) -> Result<Option<Walk>> {
    let rest = &index.cols[fixed..];
    let in_index = columns.len().min(rest.len());
    let (head, tail) = columns.split_at(in_index);
    if head.is_empty() || head != &rest[..in_index] {
        return Ok(None);
    }
    // `ORDER BY v, id`: a non-unique entry ends with the primary key.
    if !tail.is_empty() && (index.unique || !def.pk_cols.starts_with(tail)) {
        return Ok(None);
    }
    let table = def.storage_name();
    let mut base = crate::index::index_scan_prefix(&table, &index.name);
    for column in &index.cols[..fixed] {
        base.extend(keyenc::encode_coll(
            &equal[column],
            def.collation_of(*column),
        )?);
    }
    let (start, end, ranged) = bounds(&base, head[0]);
    let ties_by_key = head.len() == rest.len();
    let mut stretches = vec![Stretch {
        start,
        end,
        base,
        head: collated(head),
        tail: collated(tail),
        after_values: true,
    }];
    // A row with a NULL in the index has no entry there. A range passes none.
    let nullable = |column: &usize| def.schema.columns[*column].nullable;
    if rest[1..].iter().any(nullable) {
        return Ok(None);
    }
    if nullable(&head[0]) && !ranged {
        if index.cols.len() > 1 || !index.indexes_nulls {
            return Ok(None);
        }
        let base = indexnull_scan_prefix(&table, &index.name);
        // Read first ascending, last descending ([`Walk::rows`]).
        stretches.insert(
            0,
            Stretch {
                start: base.clone(),
                end: prefix_upper_bound(&base),
                base,
                head: Vec::new(),
                tail: collated(tail),
                after_values: false,
            },
        );
    }
    Ok(Some(Walk {
        stretches,
        descending: false,
        clustered: false,
        ties_by_key,
        bounded: fixed > 0 || ranged,
    }))
}

/// A row and what the keys of its equals start with.
type Grouped = (Vec<u8>, KeyedRow);

/// What a walk has found and may still read.
struct Found<'a> {
    def: &'a TableDef,
    filter: Option<CExpr>,
    rows: Vec<KeyedRow>,
    limit: usize,
    /// How many rows it may still read.
    budget: usize,
}

impl Found<'_> {
    /// Take `row` if the filter passes it; whether there are enough.
    fn take(&mut self, row: KeyedRow) -> Result<bool> {
        let passes = match &self.filter {
            Some(filter) => filter.matches(&self.def.schema, &row.1)?,
            None => true,
        };
        if passes {
            self.rows.push(row);
        }
        Ok(self.rows.len() >= self.limit)
    }
}

impl Walk {
    /// The first `limit` rows `filter` passes, `limit` being at least 1; `None`
    /// for the caller to find them.
    pub(crate) async fn rows(
        &self,
        db: &Session,
        def: &TableDef,
        filter: Option<&Expr>,
        limit: usize,
    ) -> Result<Option<Vec<KeyedRow>>> {
        // Reading the table itself from one end costs no more than sorting it.
        let budget = if self.clustered || (filter.is_none() && self.ties_by_key) {
            usize::MAX
        } else {
            ordered_scan_budget(limit)
        };
        let mut found = Found {
            def,
            filter: filter.map(|f| CExpr::compile(f, &def.schema)),
            rows: Vec::new(),
            limit,
            budget,
        };
        let stretches: Vec<&Stretch> = if self.descending {
            self.stretches.iter().rev().collect()
        } else {
            self.stretches.iter().collect()
        };
        for stretch in stretches {
            let enough = match (self.ties_by_key, self.descending) {
                (true, false) => {
                    let (start, end) = (stretch.start.clone(), stretch.end.clone());
                    self.forward(db, stretch, start, end, &mut found).await?
                }
                (true, true) => self.backward(db, stretch, &mut found).await?,
                (false, _) => self.sorting_ties(db, stretch, &mut found).await?,
            };
            match enough {
                None => return Ok(None),
                Some(true) => break,
                Some(false) => {}
            }
        }
        Ok(Some(found.rows))
    }

    /// Read `most` rows of `start..end`, from its end if `reverse`: what was
    /// read, and whether that was all. `None` if they are not what the walk
    /// takes them for, or too many.
    #[allow(clippy::too_many_arguments)]
    async fn read(
        &self,
        db: &Session,
        stretch: &Stretch,
        start: &[u8],
        end: &[u8],
        reverse: bool,
        most: usize,
        found: &mut Found<'_>,
    ) -> Result<Option<(Vec<Grouped>, Option<Vec<u8>>)>> {
        db.check_stopped()?;
        if found.budget == 0 {
            return Ok(None);
        }
        let most = most.min(found.budget);
        let entries = if reverse {
            db.scan_range_rev(start.to_vec(), end.to_vec(), most)
                .await?
        } else {
            db.scan_range(start.to_vec(), Some(end.to_vec()), most)
                .await?
        };
        found.budget -= entries.len();
        // Where to go on, if there may be more.
        let last = (entries.len() == most)
            .then(|| entries.last().map(|(key, _)| key.clone()))
            .flatten();
        let rows = if self.clustered {
            entries
                .into_iter()
                .map(|(key, bytes)| Ok((key.clone(), (key, crate::rowdec::decode_row(&bytes)?))))
                .collect::<Result<Vec<Grouped>>>()?
        } else {
            let keys: Vec<Vec<u8>> = entries.iter().map(|(_, key)| key.clone()).collect();
            let blobs = db.multi_get(keys).await?;
            let mut rows = Vec::with_capacity(blobs.len());
            for ((entry, key), bytes) in entries.into_iter().zip(blobs) {
                let Some(bytes) = bytes else {
                    return Ok(None);
                };
                rows.push((entry, (key, crate::rowdec::decode_row(&bytes)?)));
            }
            rows
        };
        let mut grouped = Vec::with_capacity(rows.len());
        for (entry, row) in rows {
            let group = stretch.group(&row.1)?;
            if !entry.starts_with(&group) {
                return Ok(None);
            }
            grouped.push((group, row));
        }
        Ok(Some((grouped, last)))
    }

    /// Take the rows of `start..end` in the order of their keys. Whether there
    /// are enough; `None` as for [`Walk::rows`].
    async fn forward(
        &self,
        db: &Session,
        stretch: &Stretch,
        mut start: Vec<u8>,
        end: Vec<u8>,
        found: &mut Found<'_>,
    ) -> Result<Option<bool>> {
        let mut most = first_batch(found);
        loop {
            let read = self.read(db, stretch, &start, &end, false, most, found);
            let Some((rows, last)) = read.await? else {
                return Ok(None);
            };
            for (_, row) in rows {
                if found.take(row)? {
                    return Ok(Some(true));
                }
            }
            let Some(mut last) = last else {
                return Ok(Some(false));
            };
            last.push(0);
            start = last;
            most = (most * 4).min(BATCH);
        }
    }

    /// Take the rows of `stretch` from its end, but those equal by the order
    /// in the order of their keys.
    async fn backward(
        &self,
        db: &Session,
        stretch: &Stretch,
        found: &mut Found<'_>,
    ) -> Result<Option<bool>> {
        let mut end = stretch.end.clone();
        let mut most = first_batch(found);
        loop {
            let read = self.read(db, stretch, &stretch.start, &end, true, most, found);
            let Some((mut rows, last)) = read.await? else {
                return Ok(None);
            };
            let Some((lowest, _)) = rows.last() else {
                return Ok(Some(false));
            };
            let lowest = lowest.clone();
            if last.is_some() && rows[0].0 == lowest {
                // More equals than were read, perhaps: from the first of them.
                let start = lowest.clone().max(stretch.start.clone());
                let taken = Box::pin(self.forward(db, stretch, start, end, found));
                match taken.await? {
                    Some(false) => {}
                    done => return Ok(done),
                }
                end = lowest;
                most = (most * 4).min(BATCH);
                continue;
            }
            // The last of them may have more before it.
            if last.is_some() {
                rows.retain(|(group, _)| *group != lowest);
                end = prefix_upper_bound(&lowest);
            }
            while let Some((group, _)) = rows.first() {
                let equals = rows.iter().take_while(|(other, _)| other == group).count();
                for (_, row) in rows.drain(..equals).rev() {
                    if found.take(row)? {
                        return Ok(Some(true));
                    }
                }
            }
            if last.is_none() {
                return Ok(Some(false));
            }
            most = (most * 4).min(BATCH);
        }
    }

    /// Take the rows of `stretch` where those equal by the order are in some
    /// other order than their keys': all equal to the last one taken are read.
    async fn sorting_ties(
        &self,
        db: &Session,
        stretch: &Stretch,
        found: &mut Found<'_>,
    ) -> Result<Option<bool>> {
        let (mut start, mut end) = (stretch.start.clone(), stretch.end.clone());
        let mut most = first_batch(found);
        let mut current: Option<Vec<u8>> = None;
        let mut first = found.rows.len();
        loop {
            let read = self.read(db, stretch, &start, &end, self.descending, most, found);
            let Some((rows, last)) = read.await? else {
                return Ok(None);
            };
            for (group, row) in rows {
                if current.as_ref() != Some(&group) {
                    found.rows[first..].sort_by(|a, b| a.0.cmp(&b.0));
                    if found.rows.len() >= found.limit {
                        found.rows.truncate(found.limit);
                        return Ok(Some(true));
                    }
                    first = found.rows.len();
                    current = Some(group);
                }
                found.take(row)?;
            }
            match last {
                Some(last) if self.descending => end = last,
                Some(mut last) => {
                    last.push(0);
                    start = last;
                }
                None => {
                    found.rows[first..].sort_by(|a, b| a.0.cmp(&b.0));
                    found.rows.truncate(found.limit);
                    return Ok(Some(found.rows.len() >= found.limit));
                }
            }
            most = (most * 4).min(BATCH);
        }
    }
}

/// How many rows to read first: what the limit takes if the filter passes them
/// all, and one more, to see where the last one's equals end.
fn first_batch(found: &Found<'_>) -> usize {
    let wanted = found.limit.saturating_sub(found.rows.len());
    wanted.saturating_add(1).clamp(16, BATCH)
}
