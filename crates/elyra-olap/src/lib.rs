//! ElyraSQL analytics (OLAP) kernel.
//!
//! A mergeable, streaming group-aggregation engine. ElyraSQL routes large
//! aggregations here: the table is scanned in batches and each batch is
//! aggregated into a partial [`GroupAggregator`]; partials from parallel
//! workers are then [`merge`](GroupAggregator::merge)d. Because only group
//! state (not the rows) is retained, aggregation runs in memory proportional
//! to the number of groups, not the table size.

use indexmap::IndexMap;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

mod numslot;
pub use numslot::{exact_avg, NumSlot};

/// Fast, non-cryptographic hasher (FxHash, as used by rustc/Firefox) for the
/// aggregation hash maps. The default `SipHash` is DoS-resistant but far slower
/// than we need for internal, trusted group keys; FxHash cuts the per-row
/// hashing cost several-fold, which dominates large `GROUP BY`.
#[derive(Default)]
pub struct FxHasher {
    hash: u64,
}

const FX_SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

impl FxHasher {
    #[inline]
    fn add(&mut self, i: u64) {
        self.hash = (self.hash.rotate_left(5) ^ i).wrapping_mul(FX_SEED);
    }
}

impl Hasher for FxHasher {
    /// A product's low bits depend on nothing but the low bits of its factors,
    /// and those are what a hash table picks a bucket by: every whole number as
    /// a `DOUBLE` ends in zeros, and all of them would share one. So the high
    /// bits are folded into the low ones, multiplied, and folded in again.
    #[inline]
    fn finish(&self) -> u64 {
        let mixed = (self.hash ^ (self.hash >> 32)).wrapping_mul(FX_SEED);
        mixed ^ (mixed >> 32)
    }
    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        while bytes.len() >= 8 {
            self.add(u64::from_le_bytes(bytes[..8].try_into().unwrap()));
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            self.add(u32::from_le_bytes(bytes[..4].try_into().unwrap()) as u64);
            bytes = &bytes[4..];
        }
        for &b in bytes {
            self.add(b as u64);
        }
    }
}

type FxBuild = BuildHasherDefault<FxHasher>;

use elyra_core::Value;

/// Aggregate function kinds.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AggFunc {
    CountStar,
    Count,
    Sum,
    Avg,
    Min,
    Max,
    GroupConcat,
    /// Population / sample standard deviation and variance.
    StddevPop,
    StddevSamp,
    VarPop,
    VarSamp,
    /// Bitwise OR / AND / XOR over integer values.
    BitOr,
    BitAnd,
    BitXor,
    /// Faceted count: a value->count map over the group, finalised to a JSON
    /// object. The optional top-N cap lives in [`AggSpec::facet_top`].
    Facet,
    /// Exact percentile (`percentile_cont` semantics) of the group's numeric
    /// values; the fraction 0..1 lives in [`AggSpec::percentile`].
    Percentile,
    /// `JSON_ARRAYAGG(x)`: the group's values, NULL among them, as a JSON
    /// array.
    JsonArrayAgg,
    /// `JSON_OBJECTAGG(k, v)`: a JSON object of the group's keys (`arg_col`)
    /// and values ([`AggSpec::value_col`]); a key seen twice keeps its last
    /// value.
    JsonObjectAgg,
}

/// One aggregate to compute: function, optional argument column, DISTINCT.
#[derive(Clone, Debug)]
pub struct AggSpec {
    pub func: AggFunc,
    pub arg_col: Option<usize>,
    pub distinct: bool,
    /// `GROUP_CONCAT(DISTINCT a, b)`: the column that tells its rows apart,
    /// where that is not `arg_col`. A NULL there is a row not counted.
    pub distinct_col: Option<usize>,
    /// The strings `GROUP_CONCAT` joins are binary, and so is what it gives.
    pub binary: bool,
    /// Collation of the argument: what `DISTINCT` counts as one value and how
    /// `MIN`/`MAX` order text. A `_bin` column, or `COLLATE utf8mb4_bin`, is
    /// exact; the default folds case and accents.
    pub collation: elyra_core::Collation,
    /// GROUP_CONCAT separator (default ",").
    pub separator: Option<String>,
    /// Session `group_concat_max_len` captured when this aggregate plan is
    /// created. `None` leaves the server default behavior unchanged.
    pub group_concat_max_len: Option<usize>,
    /// `FACET(col, n)` top-N cap on the number of facet values returned.
    pub facet_top: Option<usize>,
    /// `PERCENTILE(col, p)` fraction in 0..1 (`MEDIAN` = 0.5).
    pub percentile: Option<f64>,
    /// `GROUP_CONCAT(x ORDER BY ...)`: the sort keys as (column index in the fed
    /// row, ascending). Empty means "no ordering requested", in which case values
    /// keep scan order. The keys are collected per value and applied at `finish`,
    /// so the result is well-defined even when partial aggregates are merged.
    pub order: Vec<(usize, bool)>,
    /// The collation of each `order` key: a `_bin` column's 'A' before 'a'.
    pub order_collations: Vec<elyra_core::Collation>,
    /// `JSON_OBJECTAGG(k, v)`: the column of `v` (`arg_col` is `k`).
    pub value_col: Option<usize>,
}

#[derive(Clone)]
struct Acc {
    count: i64,
    sum: f64,
    sum_is_int: bool,
    /// Running sum of squares, for VARIANCE/STDDEV.
    sum_sq: f64,
    /// Bitwise accumulator (OR/AND/XOR) and whether it has seen a value.
    bits: i64,
    bits_init: bool,
    extreme: Option<Value>,
    distinct: HashSet<Vec<u8>>,
    concat: Vec<Vec<u8>>,
    /// Sort keys for `concat`, one entry per collected value (empty when the
    /// aggregate has no ORDER BY).
    concat_keys: Vec<Vec<Value>>,
    /// Facet value -> count map (for `FACET(col)`).
    facet: HashMap<String, i64>,
    /// Numeric values collected for `PERCENTILE`/`MEDIAN`.
    pvals: Vec<f64>,
    /// `JSON_ARRAYAGG`'s values, `JSON_OBJECTAGG`'s members.
    json_items: Vec<elyra_core::json::Json>,
    json_members: Vec<(String, elyra_core::json::Json)>,
    /// `JSON_OBJECTAGG` met a NULL key, which MySQL refuses (3158).
    json_null_key: bool,
    /// Exact decimal running sum (unscaled) and its scale.
    dsum: i128,
    dscale: u8,
    has_decimal: bool,
    float_sum: bool,
}

impl Acc {
    fn new() -> Self {
        Acc {
            count: 0,
            sum: 0.0,
            sum_is_int: true,
            sum_sq: 0.0,
            bits: 0,
            bits_init: false,
            extreme: None,
            distinct: HashSet::new(),
            concat_keys: Vec::new(),
            concat: Vec::new(),
            facet: HashMap::new(),
            pvals: Vec::new(),
            json_items: Vec::new(),
            json_members: Vec::new(),
            json_null_key: false,
            dsum: 0,
            dscale: 0,
            has_decimal: false,
            float_sum: false,
        }
    }
}

/// Streaming, mergeable group aggregator.
pub struct GroupAggregator {
    group_cols: Vec<usize>,
    /// Text collation per group column (parallel to `group_cols`); `Bin` keeps
    /// group keys case-sensitive.
    group_collations: Vec<elyra_core::Collation>,
    aggs: Vec<AggSpec>,
    /// key -> (sample row for group columns, per-agg accumulators), in
    /// first-seen insertion order (IndexMap), so there is no separate order
    /// vector and each group key is allocated exactly once.
    groups: IndexMap<Vec<u8>, (Vec<Value>, Vec<Acc>), FxBuild>,
    /// Cap on distinct groups (0 = unlimited); protects against OOM.
    max_groups: usize,
    /// Set once the cap is hit; the aggregation is then incomplete.
    overflow: bool,
    /// Reused scratch buffer for building the group key of each fed row.
    key_buf: Vec<u8>,
}

/// Default distinct-group cap, from `ELYRASQL_GROUP_MAX_GROUPS`
/// (default 5,000,000; 0 disables).
pub fn default_max_groups() -> usize {
    use std::sync::OnceLock;
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("ELYRASQL_GROUP_MAX_GROUPS")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(5_000_000)
    })
}

impl GroupAggregator {
    pub fn new(
        group_cols: Vec<usize>,
        aggs: Vec<AggSpec>,
        group_collations: Vec<elyra_core::Collation>,
    ) -> Self {
        GroupAggregator {
            group_cols,
            group_collations,
            aggs,
            groups: IndexMap::default(),
            max_groups: default_max_groups(),
            overflow: false,
            key_buf: Vec::new(),
        }
    }

    /// Whether the distinct-group cap was exceeded (result would be incomplete).
    pub fn overflowed(&self) -> bool {
        self.overflow
    }

    /// Feed one row into the aggregator. If the distinct-group cap is reached and
    /// the row belongs to a new group, the aggregation is marked overflowed and
    /// the row is dropped.
    pub fn feed(&mut self, row: &[Value]) {
        if !self.try_feed(row) {
            self.overflow = true;
        }
    }

    /// Feed one row, returning `false` (without recording overflow) when the row
    /// belongs to a *new* group and the cap is already reached -- so a caller
    /// running a single-pass hybrid aggregation can spill just that row to disk
    /// instead of losing it. Rows for groups already resident are always
    /// accepted.
    pub fn try_feed(&mut self, row: &[Value]) -> bool {
        // Build the key into a reused buffer -- existing groups (the common
        // case) are then found and updated in a single lookup with no per-row
        // allocation.
        group_key_into(
            &self.group_cols,
            &self.group_collations,
            row,
            &mut self.key_buf,
        );
        if let Some(entry) = self.groups.get_mut(self.key_buf.as_slice()) {
            for (i, spec) in self.aggs.iter().enumerate() {
                let v = spec
                    .arg_col
                    .map(|c| row.get(c).cloned().unwrap_or(Value::Null));
                update(&mut entry.1[i], spec, v, row);
            }
            return true;
        }
        // New group. At/over the cap, refuse to create it (bounding memory).
        if self.max_groups > 0 && self.groups.len() >= self.max_groups {
            return false;
        }
        let mut accs: Vec<Acc> = self.aggs.iter().map(|_| Acc::new()).collect();
        for (i, spec) in self.aggs.iter().enumerate() {
            let v = spec
                .arg_col
                .map(|c| row.get(c).cloned().unwrap_or(Value::Null));
            update(&mut accs[i], spec, v, row);
        }
        self.groups
            .insert(self.key_buf.clone(), (row.to_vec(), accs));
        true
    }

    /// Merge another partial aggregator (from a parallel worker) into this one.
    /// Consumes `other`, moving each group's sample row and accumulators instead
    /// of cloning them -- important for high-cardinality GROUP BY where a clone
    /// would copy every group again.
    pub fn merge(&mut self, other: GroupAggregator) {
        self.overflow |= other.overflow;
        for (key, (sample, accs)) in other.groups {
            match self.groups.get_mut(&key) {
                Some((_, self_accs)) => {
                    for (i, (a, b)) in self_accs.iter_mut().zip(accs).enumerate() {
                        merge_acc(a, b, &self.aggs[i]);
                    }
                }
                None => {
                    if self.max_groups > 0 && self.groups.len() >= self.max_groups {
                        self.overflow = true;
                        continue;
                    }
                    self.groups.insert(key, (sample, accs));
                }
            }
        }
    }

    /// Seed the result of a bare `COUNT(*)` (no GROUP BY, single CountStar
    /// aggregate) directly from a known row count, avoiding an O(n) feed. The
    /// caller must ensure this plan is exactly `COUNT(*)`.
    pub fn seed_count_star(&mut self, n: u64) {
        let mut acc = Acc::new();
        acc.count = n as i64;
        self.groups.insert(Vec::new(), (Vec::new(), vec![acc]));
    }

    /// Number of groups accumulated.
    pub fn len(&self) -> usize {
        self.groups.len()
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// Finalise into `(group sample row, aggregate results)` pairs, in first-
    /// seen group order.
    ///
    /// `cut` is told the value each `GROUP_CONCAT` was cut at, if it was,
    /// counted over all the groups as MySQL's warning 1260 counts.
    pub fn into_groups(self, mut cut: impl FnMut(usize)) -> Vec<(Vec<Value>, Vec<Value>)> {
        let GroupAggregator { aggs, groups, .. } = self;
        let mut before = vec![0; aggs.len()];
        groups
            .into_iter()
            .map(|(_k, (sample, accs))| {
                let results = accs
                    .iter()
                    .zip(&aggs)
                    .zip(&mut before)
                    .map(|((acc, spec), before)| {
                        if spec.func != AggFunc::GroupConcat {
                            return finish(acc, spec);
                        }
                        let (value, cut_at) = concatenated(acc, spec);
                        if let Some(at) = cut_at {
                            cut(*before + at);
                        }
                        *before += cut_at.unwrap_or(acc.concat.len());
                        value
                    })
                    .collect();
                (sample, results) // move the sample row -- no clone
            })
            .collect()
    }

    /// Whether a `JSON_OBJECTAGG` met a NULL key, which MySQL refuses with
    /// 3158; the caller turns this into that error before finalising.
    pub fn json_null_key(&self) -> bool {
        self.groups
            .values()
            .any(|(_, accs)| accs.iter().any(|a| a.json_null_key))
    }

    /// Results for an aggregate over zero rows (e.g. `COUNT(*)` -> 0).
    pub fn empty_result(&self) -> Vec<Value> {
        self.aggs.iter().map(|s| finish(&Acc::new(), s)).collect()
    }
}

/// Compact, collision-free binary encoding of a group's key columns. Much
/// cheaper than formatting each value with `Debug` (hot path for GROUP BY).
/// Encode the group key into a caller-owned buffer (cleared first), so the hot
/// path can reuse one allocation and look up existing groups without copying.
/// Encode the grouping columns of `row` into `out`.
///
/// Delegates to [`Value::push_collation_key_coll`] rather than encoding values
/// here: `DISTINCT` and `COUNT(DISTINCT ...)` key through that same function, so
/// a second implementation means the two disagree about which values are equal.
/// They did -- this one had no `UInt` arm and rendered `DECIMAL` through its
/// debug representation, so `GROUP BY` split groups that `DISTINCT` collapsed.
fn group_key_into(
    cols: &[usize],
    colls: &[elyra_core::Collation],
    row: &[Value],
    out: &mut Vec<u8>,
) {
    out.clear();
    for (ci, &i) in cols.iter().enumerate() {
        let coll = colls.get(ci).copied().unwrap_or_default();
        match row.get(i) {
            Some(value) => value.push_collation_key_coll(out, coll),
            None => Value::Null.push_collation_key_coll(out, coll),
        }
    }
}

fn update(acc: &mut Acc, spec: &AggSpec, val: Option<Value>, row: &[Value]) {
    let func = spec.func;
    let distinct = spec.distinct;
    match func {
        AggFunc::CountStar => acc.count += 1,
        AggFunc::Count => {
            if let Some(v) = val {
                if !v.is_null() {
                    if distinct {
                        if acc.distinct.insert(v.collation_key_coll(spec.collation)) {
                            acc.count += 1;
                        }
                    } else {
                        acc.count += 1;
                    }
                }
            }
        }
        AggFunc::Sum | AggFunc::Avg => {
            // A date or time sums as its number, exactly (`YYYYMMDD`, ...).
            let val = val.map(|v| match v {
                Value::Date(_) | Value::DateTime(_) | Value::Time(_) => {
                    v.temporal_number().unwrap_or(Value::Null)
                }
                other => other,
            });
            if let Some(v) = val {
                if let Some(n) = num(&v) {
                    // Text is told apart by the number it reads as, which is
                    // what is summed: `'1'` and `'1.0'` are one value.
                    let key = |v: &Value| match v {
                        Value::Text(_) | Value::Bytes(_) => {
                            Value::Float(n).collation_key_coll(spec.collation)
                        }
                        v => v.collation_key_coll(spec.collation),
                    };
                    if distinct && !acc.distinct.insert(key(&v)) {
                        return;
                    }
                    acc.sum += n;
                    acc.count += 1;
                    match &v {
                        Value::Int(i) => {
                            acc.dsum = acc.dsum.saturating_add(
                                (*i as i128).saturating_mul(10i128.pow(acc.dscale as u32)),
                            );
                        }
                        // `BIGINT UNSIGNED` is exact too. Without this arm it fell
                        // into the float branch, so a sum past 2^53 rounded:
                        // 2^64-1 + 5 + 7 came back as 18446744073709552000.
                        Value::UInt(u) => {
                            acc.dsum = acc.dsum.saturating_add(
                                i128::from(*u).saturating_mul(10i128.pow(acc.dscale as u32)),
                            );
                        }
                        // A boolean is the integer 0 or 1, as in MySQL.
                        Value::Bool(b) => {
                            acc.dsum = acc.dsum.saturating_add(
                                i128::from(*b).saturating_mul(10i128.pow(acc.dscale as u32)),
                            );
                        }
                        Value::Decimal(u, s) => {
                            acc.sum_is_int = false;
                            let s = *s;
                            if s > acc.dscale {
                                acc.dsum =
                                    acc.dsum.saturating_mul(10i128.pow((s - acc.dscale) as u32));
                                acc.dscale = s;
                            }
                            acc.dsum = acc.dsum.saturating_add(
                                u.saturating_mul(10i128.pow((acc.dscale - s) as u32)),
                            );
                            acc.has_decimal = true;
                        }
                        _ => {
                            acc.sum_is_int = false;
                            acc.float_sum = true;
                        }
                    }
                }
            }
        }
        AggFunc::GroupConcat => {
            if let Some(v) = val {
                if !v.is_null() {
                    let keep = match (distinct, spec.distinct_col.and_then(|c| row.get(c))) {
                        (false, _) => true,
                        (true, None) => acc.distinct.insert(v.collation_key_coll(spec.collation)),
                        (true, Some(Value::Bytes(key))) => acc.distinct.insert(key.clone()),
                        (true, Some(_)) => false,
                    };
                    if keep {
                        if !spec.order.is_empty() {
                            acc.concat_keys.push(
                                spec.order
                                    .iter()
                                    .map(|&(c, _)| row.get(c).cloned().unwrap_or(Value::Null))
                                    .collect(),
                            );
                        }
                        acc.concat.push(match v {
                            Value::Bytes(bytes) => bytes,
                            Value::Text(text) => text.into_bytes(),
                            v => v.to_wire_string().unwrap_or_default().into_bytes(),
                        });
                    }
                }
            }
        }
        AggFunc::StddevPop | AggFunc::StddevSamp | AggFunc::VarPop | AggFunc::VarSamp => {
            if let Some(v) = val {
                if let Some(n) = num(&v) {
                    acc.sum += n;
                    acc.sum_sq += n * n;
                    acc.count += 1;
                }
            }
        }
        AggFunc::JsonArrayAgg => {
            if let Some(v) = val {
                acc.json_items.push(elyra_core::json::Json::from_value(&v));
            }
        }
        AggFunc::JsonObjectAgg => {
            let key = val.unwrap_or(Value::Null);
            if key.is_null() {
                acc.json_null_key = true;
                return;
            }
            let value = spec
                .value_col
                .and_then(|c| row.get(c))
                .unwrap_or(&Value::Null);
            acc.json_members.push((
                key.to_wire_string().unwrap_or_default(),
                elyra_core::json::Json::from_value(value),
            ));
        }
        AggFunc::Facet => {
            if let Some(v) = val {
                if !v.is_null() {
                    let key = v.to_wire_string().unwrap_or_default();
                    *acc.facet.entry(key).or_insert(0) += 1;
                }
            }
        }
        AggFunc::Percentile => {
            if let Some(v) = val {
                if let Some(n) = num(&v) {
                    acc.pvals.push(n);
                }
            }
        }
        AggFunc::BitOr | AggFunc::BitAnd | AggFunc::BitXor => {
            if let Some(v) = val {
                // The value's 64 bits: an integer's exactly, a BIGINT UNSIGNED
                // from 2^63 up too. Through a DOUBLE those became
                // 9223372036854775807, and low bits past 2^53 were lost.
                let bits = match &v {
                    Value::Int(i) => Some(*i),
                    Value::UInt(u) => Some(*u as i64),
                    other => num(other).map(|n| {
                        if n >= 0.0 {
                            n.round() as u64 as i64
                        } else {
                            n.round() as i64
                        }
                    }),
                };
                if let Some(i) = bits {
                    if !acc.bits_init {
                        acc.bits = i;
                        acc.bits_init = true;
                    } else {
                        match func {
                            AggFunc::BitOr => acc.bits |= i,
                            AggFunc::BitAnd => acc.bits &= i,
                            _ => acc.bits ^= i,
                        }
                    }
                    acc.count += 1;
                }
            }
        }
        AggFunc::Min | AggFunc::Max => {
            if let Some(v) = val {
                if v.is_null() {
                    return;
                }
                let replace = match &acc.extreme {
                    None => true,
                    Some(cur) => {
                        let ord = v.total_cmp_coll(cur, spec.collation);
                        (func == AggFunc::Min && ord == Ordering::Less)
                            || (func == AggFunc::Max && ord == Ordering::Greater)
                    }
                };
                if replace {
                    acc.extreme = Some(v);
                }
            }
        }
    }
}

fn merge_acc(a: &mut Acc, b: Acc, spec: &AggSpec) {
    let func = spec.func;
    a.count += b.count;
    a.sum += b.sum;
    a.sum_sq += b.sum_sq;
    a.sum_is_int = a.sum_is_int && b.sum_is_int;
    if b.bits_init {
        if !a.bits_init {
            a.bits = b.bits;
            a.bits_init = true;
        } else {
            match func {
                AggFunc::BitOr => a.bits |= b.bits,
                AggFunc::BitAnd => a.bits &= b.bits,
                AggFunc::BitXor => a.bits ^= b.bits,
                _ => {}
            }
        }
    }
    // Merge exact decimal sums, aligning to the larger scale.
    let target = a.dscale.max(b.dscale);
    let av = a
        .dsum
        .saturating_mul(10i128.pow((target - a.dscale) as u32));
    let bv = b
        .dsum
        .saturating_mul(10i128.pow((target - b.dscale) as u32));
    a.dsum = av.saturating_add(bv);
    a.dscale = target;
    a.has_decimal |= b.has_decimal;
    a.float_sum |= b.float_sum;
    a.concat.extend(b.concat);
    a.concat_keys.extend(b.concat_keys);
    for (k, c) in b.facet {
        *a.facet.entry(k).or_insert(0) += c;
    }
    a.pvals.extend(b.pvals);
    a.json_items.extend(b.json_items);
    a.json_members.extend(b.json_members);
    a.json_null_key |= b.json_null_key;
    for d in b.distinct {
        a.distinct.insert(d);
    }
    if let Some(bv) = b.extreme {
        a.extreme = Some(match a.extreme.take() {
            None => bv,
            Some(av) => {
                let ord = bv.total_cmp_coll(&av, spec.collation);
                let keep_b = match func {
                    AggFunc::Min => ord == Ordering::Less,
                    _ => ord == Ordering::Greater, // MAX (others irrelevant)
                };
                if keep_b {
                    bv
                } else {
                    av
                }
            }
        });
    }
}

/// What `GROUP_CONCAT` makes of its values, and which of them, from 1, was cut
/// at `group_concat_max_len`.
fn concatenated(acc: &Acc, spec: &AggSpec) -> (Value, Option<usize>) {
    if acc.concat.is_empty() {
        return (Value::Null, None);
    }
    let mut order: Vec<usize> = (0..acc.concat.len()).collect();
    // Sorted here rather than while collecting, so the result is the same
    // whether the rows arrived in one pass or as merged partial aggregates.
    if !spec.order.is_empty() && acc.concat_keys.len() == acc.concat.len() {
        let by_keys = |x: usize, y: usize| {
            for (i, &(_, asc)) in spec.order.iter().enumerate() {
                let (Some(a), Some(b)) = (acc.concat_keys[x].get(i), acc.concat_keys[y].get(i))
                else {
                    continue;
                };
                let coll = spec.order_collations.get(i).copied().unwrap_or_default();
                let ord = a.total_cmp_coll(b, coll);
                let ord = if asc { ord } else { ord.reverse() };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            // Of equal ones MySQL puts the last read first.
            y.cmp(&x)
        };
        order.sort_unstable_by(|&x, &y| by_keys(x, y));
    }
    let separator = spec.separator.as_deref().unwrap_or(",").as_bytes();
    let limit = spec.group_concat_max_len.unwrap_or(usize::MAX);
    let mut out = Vec::new();
    let mut cut = None;
    for (n, &i) in order.iter().enumerate() {
        if n > 0 {
            out.extend_from_slice(separator);
        }
        out.extend_from_slice(&acc.concat[i]);
        if out.len() > limit {
            out.truncate(limit);
            cut = Some(n + 1);
            break;
        }
    }
    if spec.binary {
        return (Value::Bytes(out), cut);
    }
    let text = match String::from_utf8(out) {
        Ok(text) => text,
        // Cut inside a character, which goes with it.
        Err(error) if cut.is_some() => {
            let whole = error.utf8_error().valid_up_to();
            let mut bytes = error.into_bytes();
            bytes.truncate(whole);
            String::from_utf8(bytes).unwrap_or_default()
        }
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    };
    (Value::Text(text), cut)
}

fn finish(acc: &Acc, spec: &AggSpec) -> Value {
    match spec.func {
        AggFunc::JsonArrayAgg => {
            if acc.json_items.is_empty() {
                Value::Null
            } else {
                Value::Json(elyra_core::json::Json::Arr(acc.json_items.clone()).to_json_string())
            }
        }
        AggFunc::JsonObjectAgg => {
            if acc.json_members.is_empty() {
                Value::Null
            } else {
                Value::Json(elyra_core::json::Json::Obj(acc.json_members.clone()).to_json_string())
            }
        }
        AggFunc::GroupConcat => concatenated(acc, spec).0,
        AggFunc::Facet => {
            // value -> count as a JSON object, ordered by count desc then value
            // asc (deterministic); optionally capped to the top-N values.
            let mut pairs: Vec<(&String, &i64)> = acc.facet.iter().collect();
            pairs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            if let Some(top) = spec.facet_top {
                pairs.truncate(top);
            }
            // Written in that order, not MySQL's key order: the order is the
            // point of a facet.
            let pairs: Vec<(String, elyra_core::json::Json)> = pairs
                .into_iter()
                .map(|(k, c)| (k.clone(), elyra_core::json::Json::Num(c.to_string())))
                .collect();
            Value::Json(elyra_core::json::object_in_order(&pairs))
        }
        AggFunc::Percentile => {
            if acc.pvals.is_empty() {
                return Value::Null;
            }
            let mut v = acc.pvals.clone();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
            // percentile_cont: linear interpolation at rank p*(n-1).
            let p = spec.percentile.unwrap_or(0.5).clamp(0.0, 1.0);
            let rank = p * (v.len() - 1) as f64;
            let lo = rank.floor() as usize;
            let hi = rank.ceil() as usize;
            let result = if lo == hi {
                v[lo]
            } else {
                let frac = rank - lo as f64;
                v[lo] + frac * (v[hi] - v[lo])
            };
            Value::Float(result)
        }
        AggFunc::CountStar => Value::Int(acc.count),
        // Derive DISTINCT counts from the merged set rather than the counter: the
        // counter is merged additively, which double-counts a value that appeared
        // in more than one partial aggregate (e.g. two parallel scan workers).
        AggFunc::Count if spec.distinct => Value::Int(acc.distinct.len() as i64),
        AggFunc::Count => Value::Int(acc.count),
        AggFunc::Sum => {
            if acc.count == 0 {
                Value::Null
            } else if acc.has_decimal && !acc.float_sum {
                Value::Decimal(acc.dsum, acc.dscale)
            } else if acc.sum_is_int && acc.sum.fract() == 0.0 {
                // DECIMAL, not BIGINT: MySQL widens an integer SUM because the
                // total can exceed the column's range. `dsum` already holds it
                // exactly at scale 0.
                Value::Decimal(acc.dsum, acc.dscale)
            } else {
                Value::Float(acc.sum)
            }
        }
        AggFunc::Avg => {
            if acc.count == 0 {
                Value::Null
            } else if !acc.float_sum {
                // MySQL averages exactly and gives the result the input's scale
                // plus `div_precision_increment`, the same rule division uses:
                // AVG over DECIMAL(12,2) has scale 6, and over integers scale 4.
                // The exact sum is already accumulated for SUM; dividing the
                // f64 mirror instead would drift on long columns.
                // Shared with the columnar paths (`NumSlot`), so they round alike.
                // Overflowing the exact path is not a reason to fail the query;
                // fall back to the float average.
                exact_avg(acc.dsum, acc.dscale, acc.count)
                    .unwrap_or(Value::Float(acc.sum / acc.count as f64))
            } else {
                Value::Float(acc.sum / acc.count as f64)
            }
        }
        AggFunc::Min | AggFunc::Max => acc.extreme.clone().unwrap_or(Value::Null),
        AggFunc::StddevPop | AggFunc::VarPop => {
            if acc.count == 0 {
                Value::Null
            } else {
                let n = acc.count as f64;
                let var = (acc.sum_sq - acc.sum * acc.sum / n) / n;
                let var = var.max(0.0);
                Value::Float(if spec.func == AggFunc::StddevPop {
                    var.sqrt()
                } else {
                    var
                })
            }
        }
        AggFunc::StddevSamp | AggFunc::VarSamp => {
            if acc.count < 2 {
                Value::Null
            } else {
                let n = acc.count as f64;
                let var = (acc.sum_sq - acc.sum * acc.sum / n) / (n - 1.0);
                let var = var.max(0.0);
                Value::Float(if spec.func == AggFunc::StddevSamp {
                    var.sqrt()
                } else {
                    var
                })
            }
        }
        // MySQL bit aggregates return BIGINT UNSIGNED (empty BIT_AND = all ones).
        AggFunc::BitOr | AggFunc::BitXor => {
            Value::UInt(if acc.bits_init { acc.bits as u64 } else { 0 })
        }
        AggFunc::BitAnd => Value::UInt(if acc.bits_init {
            acc.bits as u64
        } else {
            u64::MAX
        }),
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_mysql_f64()
}

/// Total order over values (NULL first). Delegates to the shared
/// [`Value::total_cmp`] so date/decimal ordering is consistent everywhere.
pub fn value_cmp(a: &Value, b: &Value) -> Ordering {
    a.total_cmp(b)
}

#[cfg(test)]
mod hash_tests {
    use super::*;
    use std::collections::HashSet;
    use std::hash::BuildHasher;

    /// Keys that differ get buckets that differ, about as often as by chance.
    /// Where they did not, a `GROUP BY` took time by the square of its groups.
    #[test]
    fn group_keys_spread_over_the_buckets() {
        const KEYS: u32 = 1 << 14;
        let value = |make: &dyn Fn(u32) -> Value| -> Vec<Vec<u8>> {
            (0..KEYS)
                .map(|n| make(n).collation_key_coll(elyra_core::Collation::Ci))
                .collect()
        };
        let sets = [
            ("double", value(&|n| Value::Float(n as f64))),
            (
                "double and a quarter",
                value(&|n| Value::Float(n as f64 + 0.25)),
            ),
            ("cents", value(&|n| Value::Float(n as f64 * 0.01))),
            ("integer", value(&|n| Value::Int(n as i64))),
            ("multiple of 1024", value(&|n| Value::Int(n as i64 * 1024))),
            ("multiple of 2^32", value(&|n| Value::Int((n as i64) << 32))),
            ("text", value(&|n| Value::Text(format!("bjorn {n}")))),
            ("short text", value(&|n| Value::Text(format!("a{n}")))),
            ("padded text", value(&|n| Value::Text(format!("{n:08}")))),
        ];
        // Of 2^14 keys thrown into 2^14 buckets, 63 % of the buckets are hit.
        let by_chance = KEYS as f64 * 0.632;
        for (name, keys) in sets {
            let buckets: HashSet<u64> = keys
                .iter()
                .map(|key| FxBuild::default().hash_one(key) % KEYS as u64)
                .collect();
            let share = buckets.len() as f64 / by_chance;
            assert!(share > 0.5, "{name}: {share:.3} of what chance gives");
        }
    }
}
