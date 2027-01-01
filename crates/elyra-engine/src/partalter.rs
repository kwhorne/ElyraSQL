//! `ALTER TABLE t {ADD | REORGANIZE | COALESCE | ...} PARTITION`, `PARTITION
//! BY` and `REMOVE PARTITIONING`: read, and the partitioning they leave.
//!
//! A partitioned table is stored as one (see `partdef`), so none of them moves
//! a row: they change the conditions the rows are told apart by, which every
//! row has to meet.

use elyra_core::{Error, Result};

use crate::catalog::PartitionSpec;
use crate::exec::maintain::Maintenance;
use crate::partdef::{self, Reader, MAXVALUE};
use crate::Session;

pub(crate) enum Change {
    /// The definitions, as written.
    Add(Vec<String>),
    /// `ADD PARTITION PARTITIONS n`.
    AddCount(u32),
    Coalesce(u32),
    Reorganize {
        names: Vec<String>,
        into: Vec<String>,
    },
    Remove,
    /// What follows `PARTITION BY`.
    By(String),
    /// `REBUILD PARTITION`, which has nothing to do.
    Rebuild(Names),
    Maintain(Maintenance, Names),
}

/// Partitions by name, or `ALL`.
pub(crate) enum Names {
    All,
    These(Vec<String>),
}

/// The name of the table as written, and the change, if `sql` is one.
pub(crate) fn parse(sql: &str) -> Option<Result<(&str, Change)>> {
    let mut r = Reader::new(sql);
    if !(r.take("alter") && r.take("table")) {
        return None;
    }
    let from = r.start();
    while r.name().is_ok() && r.is_punct(b'.') {
        r.at += 1;
    }
    let table = sql.get(from..r.start())?.trim();
    let first = r.at;
    let verb = r.text(first).to_ascii_lowercase();
    r.at += 1;
    let managed = ["add", "coalesce", "reorganize", "rebuild", "analyze"].contains(&verb.as_str())
        || ["check", "optimize", "repair"].contains(&verb.as_str());
    let ours = match verb.as_str() {
        "partition" => r.take("by"),
        "remove" => r.take("partitioning"),
        _ => managed && r.take("partition"),
    };
    // `ADD partition INT` is no column: the word is reserved.
    ours.then(|| change(&mut r, &verb).map(|change| (table, change)))
}

fn change(r: &mut Reader, verb: &str) -> Result<Change> {
    let change = match verb {
        "partition" => return Ok(Change::By(r.rest().trim_end_matches(';').to_string())),
        "remove" => Change::Remove,
        "add" if r.take("partitions") => Change::AddCount(r.number()?),
        "add" if r.done() => {
            return Err(Error::Raised(
                1514,
                "At least one partition must be added".into(),
            ))
        }
        "add" => Change::Add(partdef::own(r.group()?)),
        "coalesce" => Change::Coalesce(r.number()?),
        "reorganize" => {
            let names = match r.done() {
                true => Vec::new(),
                false => names(r)?,
            };
            let into = match names.is_empty() {
                true => Vec::new(),
                false => {
                    r.expect("into")?;
                    partdef::own(r.group()?)
                }
            };
            Change::Reorganize { names, into }
        }
        _ => {
            let names = match r.take("all") {
                true => Names::All,
                false => Names::These(names(r)?),
            };
            match verb {
                "rebuild" => Change::Rebuild(names),
                "analyze" => Change::Maintain(Maintenance::Analyze, names),
                "check" => Change::Maintain(Maintenance::Check, names),
                "optimize" => Change::Maintain(Maintenance::Optimize, names),
                _ => Change::Maintain(Maintenance::Repair, names),
            }
        }
    };
    match r.done() {
        true => Ok(change),
        false => Err(r.error()),
    }
}

fn names(r: &mut Reader) -> Result<Vec<String>> {
    let mut names = vec![r.name()?];
    while r.is_punct(b',') {
        r.at += 1;
        names.push(r.name()?);
    }
    Ok(names)
}

/// 1507 when one of `names` is no partition of `spec`.
pub(crate) fn check_names(spec: &PartitionSpec, names: &Names, verb: &str) -> Result<()> {
    match names {
        Names::All => Ok(()),
        Names::These(names) => positions(spec, names, verb).map(|_| ()),
    }
}

fn positions(spec: &PartitionSpec, names: &[String], verb: &str) -> Result<Vec<usize>> {
    let all: Vec<String> = match spec.method.as_str() {
        "HASH" => (0..spec.hash_count).map(|n| format!("p{n}")).collect(),
        _ => spec.parts.iter().map(|p| p.name.clone()).collect(),
    };
    names
        .iter()
        .map(|name| {
            all.iter()
                .position(|p| p.eq_ignore_ascii_case(name))
                .ok_or_else(|| {
                    Error::Raised(1507, format!("Error in list of partitions to {verb}"))
                })
        })
        .collect()
}

/// The partitioning `change` leaves of `spec`, whose columns have the types
/// `types` (see [`partdef::check_increasing`]).
pub(crate) fn changed(
    sess: &Session,
    spec: &PartitionSpec,
    change: &Change,
    types: &[String],
) -> Result<PartitionSpec> {
    let hash = spec.method == "HASH";
    let mut left = spec.clone();
    match change {
        Change::AddCount(0) => {
            return Err(Error::Raised(
                1514,
                "At least one partition must be added".into(),
            ))
        }
        Change::AddCount(more) if hash => {
            left.hash_count = left.hash_count.saturating_add(*more);
            Ok(left)
        }
        Change::AddCount(_) => Err(Error::Raised(
            1492,
            format!(
                "For {} partitions each partition must be defined",
                spec.method
            ),
        )),
        Change::Add(defs) if hash => {
            let mut has = None;
            for def in defs {
                let mut r = Reader::new(def);
                r.expect("partition")?;
                r.name()?;
                if r.take("values") {
                    has = Some(r.is("in"));
                }
            }
            if let Some(list) = has {
                let (method, form) = match list {
                    true => ("LIST", "IN"),
                    false => ("RANGE", "LESS THAN"),
                };
                return Err(Error::Raised(
                    1480,
                    format!(
                        "Only {method} PARTITIONING can use VALUES {form} in partition definition"
                    ),
                ));
            }
            // Their names are not kept, as in `CREATE TABLE`.
            left.hash_count += u32::try_from(defs.len()).unwrap_or(0);
            Ok(left)
        }
        Change::Add(defs) => {
            let mut all = definitions(spec)?;
            all.extend(defs.iter().cloned());
            read(sess, spec, all, types)
        }
        Change::Coalesce(_) if !hash => Err(Error::Raised(
            1509,
            "COALESCE PARTITION can only be used on HASH/KEY partitions".into(),
        )),
        Change::Coalesce(0) => Err(Error::Raised(
            1515,
            "At least one partition must be coalesced".into(),
        )),
        Change::Coalesce(n) if *n >= spec.hash_count => Err(Error::Raised(
            1508,
            "Cannot remove all partitions, use DROP TABLE instead".into(),
        )),
        Change::Coalesce(n) => {
            left.hash_count -= n;
            Ok(left)
        }
        Change::Reorganize { names, into } => {
            if names.is_empty() && !hash {
                return Err(Error::Raised(
                    1511,
                    "REORGANIZE PARTITION without parameters can only be used on \
                     auto-partitioned tables using HASH PARTITIONs"
                        .into(),
                ));
            }
            let mut at = positions(spec, names, "REORGANIZE")?;
            if hash {
                return match at.len() == into.len() {
                    true => Ok(left),
                    false => Err(Error::Raised(
                        1510,
                        "REORGANIZE PARTITION can only be used to reorganize partitions not to \
                         change their numbers"
                            .into(),
                    )),
                };
            }
            at.sort_unstable();
            at.dedup();
            let (first, last) = (at[0], at[at.len() - 1]);
            let range = spec.method == "RANGE";
            if range && last - first + 1 != at.len() {
                return Err(Error::Raised(
                    1519,
                    "When reorganizing a set of partitions they must be in consecutive order"
                        .into(),
                ));
            }
            let old = definitions(spec)?;
            let mut all: Vec<String> = Vec::new();
            for (i, def) in old.into_iter().enumerate() {
                if i == first {
                    all.extend(into.iter().cloned());
                }
                if !at.contains(&i) {
                    all.push(def);
                }
            }
            let left = read(sess, spec, all, types)?;
            if range {
                let bound =
                    |spec: &PartitionSpec, at: usize| partdef::bounds(spec).map(|b| b[at].clone());
                let (was, is) = (bound(spec, last), bound(&left, first + into.len() - 1));
                let same = was == is;
                let extends = last + 1 == spec.parts.len()
                    && match (&was, &is) {
                        (Some(was), Some(is)) => partdef::increases(sess, was, is, types)?,
                        _ => false,
                    };
                if !same && !extends {
                    return Err(Error::Raised(
                        1520,
                        "Reorganize of range partitions cannot change total ranges except for \
                         last partition where it can extend the range"
                            .into(),
                    ));
                }
            }
            Ok(left)
        }
        Change::By(clause) => {
            let new = partdef::read(sess, clause)?;
            Ok(new)
        }
        Change::Remove | Change::Rebuild(_) | Change::Maintain(..) => Ok(left),
    }
}

/// `spec` with the partitions `defs`.
fn read(
    sess: &Session,
    spec: &PartitionSpec,
    defs: Vec<String>,
    types: &[String],
) -> Result<PartitionSpec> {
    let columns = match spec.source.as_ref().is_some_and(|s| s.columns) {
        true => " COLUMNS",
        false => "",
    };
    let new = partdef::read(
        sess,
        &format!(
            "{}{columns} ({}) ({})",
            spec.method,
            partdef::items(spec).join(", "),
            defs.join(", ")
        ),
    )?;
    partdef::check_increasing(sess, &new, types)?;
    Ok(new)
}

/// The partitions of `spec` as `CREATE TABLE` defines them.
fn definitions(spec: &PartitionSpec) -> Result<Vec<String>> {
    let bounds = partdef::bounds(spec).ok_or_else(|| {
        Error::Unsupported(
            "changing the partitions of a table whose bounds an earlier version of ElyraSQL did \
             not keep: partition it again with PARTITION BY"
                .into(),
        )
    })?;
    let over_columns = spec.source.as_ref().is_some_and(|s| s.columns);
    let defined = |(part, bound): (&crate::catalog::PartitionDef, &Vec<String>)| {
        let values = match spec.method.as_str() {
            "LIST" => format!("IN ({})", bound.join(", ")),
            _ if *bound == [MAXVALUE] && !over_columns => format!("LESS THAN {MAXVALUE}"),
            _ => format!("LESS THAN ({})", bound.join(", ")),
        };
        let name = part.name.replace('`', "``");
        format!("PARTITION `{name}` VALUES {values}")
    };
    Ok(spec.parts.iter().zip(&bounds).map(defined).collect())
}
