//! `CHECK TABLE`, `CHECKSUM TABLE`, `OPTIMIZE TABLE`, `REPAIR TABLE` and
//! `ANALYZE TABLE`, each over a list of tables, answering as MySQL does: what
//! is wrong with one table is a row of the result, not an error.

use super::*;
use sqlparser::tokenizer::Token;
use std::future::Future;
use std::pin::Pin;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Maintenance {
    Check,
    Checksum { quick: bool },
    Optimize,
    Repair,
    Analyze,
}

impl Maintenance {
    fn op(self) -> &'static str {
        match self {
            Maintenance::Check => "check",
            Maintenance::Checksum { .. } => "checksum",
            Maintenance::Optimize => "optimize",
            Maintenance::Repair => "repair",
            Maintenance::Analyze => "analyze",
        }
    }

    /// Whether it writes something, and takes INSERT beside SELECT.
    pub(crate) fn writes(self) -> bool {
        !matches!(self, Maintenance::Check | Maintenance::Checksum { .. })
    }
}

/// Read one of the statements from its tokens. `None` for another statement,
/// for one MySQL's grammar has not, and for `ANALYZE TABLE ... HISTOGRAM`.
pub(crate) fn parse(tokens: &[Token]) -> Option<(Maintenance, Vec<ObjectName>)> {
    let word = |at: usize| match tokens.get(at) {
        Some(Token::Word(word)) if word.quote_style.is_none() => word.value.to_ascii_lowercase(),
        _ => String::new(),
    };
    let mut what = match word(0).as_str() {
        "check" => Maintenance::Check,
        "checksum" => Maintenance::Checksum { quick: false },
        "optimize" => Maintenance::Optimize,
        "repair" => Maintenance::Repair,
        "analyze" => Maintenance::Analyze,
        _ => return None,
    };
    let mut at = 1;
    if what.writes() && matches!(word(at).as_str(), "local" | "no_write_to_binlog") {
        at += 1;
    }
    if !matches!(word(at).as_str(), "table" | "tables") {
        return None;
    }
    let mut names = Vec::new();
    loop {
        at += 1;
        let mut name = Vec::new();
        loop {
            let Some(Token::Word(part)) = tokens.get(at) else {
                return None;
            };
            name.push(Ident::new(part.value.clone()));
            at += 1;
            if name.len() == 2 || tokens.get(at) != Some(&Token::Period) {
                break;
            }
            at += 1;
        }
        names.push(ObjectName(name));
        if tokens.get(at) != Some(&Token::Comma) {
            break;
        }
    }
    let mut options = 0;
    while at < tokens.len() {
        match (what, word(at).as_str()) {
            (Maintenance::Check, "quick" | "fast" | "medium" | "extended" | "changed")
            | (Maintenance::Repair, "quick" | "extended" | "use_frm") => {}
            (Maintenance::Check, "for") if word(at + 1) == "upgrade" => at += 1,
            (Maintenance::Checksum { .. }, option @ ("quick" | "extended")) if options == 0 => {
                what = Maintenance::Checksum {
                    quick: option == "quick",
                };
            }
            _ => return None,
        }
        options += 1;
        at += 1;
    }
    Some((what, names))
}

fn text(value: impl Into<String>) -> Value {
    Value::Text(value.into())
}

fn text_column(name: &str, length: u32) -> ColumnDef {
    let mut column = ColumnDef::new(name, ColumnType::Text, true);
    column.result_metadata.character_max_length = Some(length);
    column
}

/// `name` as the rows say it: with its database.
pub(super) fn shown(db: &Session, name: &ObjectName) -> String {
    match name.0.as_slice() {
        [table] => format!("{}.{}", db.database(), table.value),
        parts => {
            let parts: Vec<&str> = parts.iter().map(|part| part.value.as_str()).collect();
            parts.join(".")
        }
    }
}

/// Run `what` over `names`, whose rights have been checked.
pub(crate) async fn run(
    db: &Session,
    vindex: &VectorRegistry,
    what: Maintenance,
    names: &[ObjectName],
) -> Result<QueryResult> {
    for (at, name) in names.iter().enumerate() {
        if names[..at].iter().any(|other| same_table(db, other, name)) {
            let name = name.0.last().map(|n| n.value.clone()).unwrap_or_default();
            return Err(Error::Raised(
                1066,
                format!("Not unique table/alias: '{name}'"),
            ));
        }
    }
    let mut rows = Vec::new();
    for name in names {
        let shown = shown(db, name);
        let found = find(db, name, &shown, what).await?;
        if let Maintenance::Checksum { quick } = what {
            let sum = match found {
                Ok(Found::Table(table)) if !quick => Value::Int(checksum(db, &table).await?),
                Ok(Found::Table(_)) => Value::Null,
                Ok(Found::View(_)) => {
                    not_a_base_table(&shown);
                    Value::Null
                }
                Err((code, message)) => {
                    diag::raise(Level::Error, code, || message);
                    Value::Null
                }
            };
            rows.push(vec![text(shown), sum]);
            continue;
        }
        let mut say = |kind: &str, message: String| {
            rows.push(vec![
                text(shown.clone()),
                text(what.op()),
                text(kind),
                text(message),
            ]);
        };
        let failed = || "Operation failed".to_string();
        let found = match found {
            Ok(found) => found,
            Err((code, message)) => {
                say("Error", message);
                match code {
                    1049 => say("error", "Corrupt".into()),
                    _ => say("status", failed()),
                }
                continue;
            }
        };
        let table = match (found, what) {
            (Found::Table(table), _) => table,
            (Found::View(view), Maintenance::Check) => {
                match check_view(db, vindex, &view).await {
                    Ok(()) => say("status", "OK".into()),
                    Err(_) => {
                        say(
                            "Error",
                            format!(
                                "View '{shown}' references invalid table(s) or column(s) or \
                                 function(s) or definer/invoker of view lack rights to use them"
                            ),
                        );
                        say("error", "Corrupt".into());
                    }
                }
                continue;
            }
            (Found::View(_), _) => {
                say("Error", format!("'{shown}' is not BASE TABLE"));
                say("status", failed());
                continue;
            }
        };
        match what {
            Maintenance::Check => match check_table(db, &table).await? {
                faults if faults.is_empty() => say("status", "OK".into()),
                faults => {
                    for fault in faults {
                        say("Error", fault);
                    }
                    say("error", "Corrupt".into());
                }
            },
            Maintenance::Repair => say(
                "note",
                "The storage engine for the table doesn't support repair".into(),
            ),
            Maintenance::Optimize => {
                analyze_table(db, &table).await?;
                say(
                    "note",
                    "Table does not support optimize, doing analyze instead".into(),
                );
                say("status", "OK".into());
            }
            Maintenance::Analyze => {
                analyze_table(db, &table).await?;
                say("status", "OK".into());
            }
            Maintenance::Checksum { .. } => {}
        }
    }
    let mut columns = vec![text_column("Table", 128)];
    match what {
        Maintenance::Checksum { .. } => {
            columns.push(ColumnDef::new("Checksum", ColumnType::Int, true));
        }
        _ => {
            columns.push(text_column("Op", 10));
            columns.push(text_column("Msg_type", 10));
            columns.push(text_column("Msg_text", 393_216));
        }
    }
    Ok(QueryResult::Rows(RowStream::literal(
        Schema::new(columns),
        rows,
    )))
}

fn same_table(db: &Session, a: &ObjectName, b: &ObjectName) -> bool {
    match (stored_table_ident(db, a), stored_table_ident(db, b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn not_a_base_table(shown: &str) {
    diag::raise(Level::Error, 1347, || {
        format!("'{shown}' is not BASE TABLE")
    });
}

enum Found {
    /// By the name it is stored under.
    Table(String),
    View(String),
}

/// Why a table cannot be worked on: MySQL's code and text.
type Refusal = (u16, String);

async fn find(
    db: &Session,
    name: &ObjectName,
    shown: &str,
    what: Maintenance,
) -> Result<std::result::Result<Found, Refusal>> {
    let stored = match stored_table_ident(db, name) {
        Ok(stored) => stored,
        Err(Error::UnknownDatabase(database)) => {
            return Ok(Err((1049, format!("Unknown database '{database}'"))))
        }
        Err(error) => return Err(error),
    };
    let client = crate::session::temp_table_client_name(&stored).to_string();
    let found = if catalog::exists(db, &stored).await? {
        Found::Table(stored.clone())
    } else if catalog::load_view(db, &stored).await?.is_some() {
        Found::View(stored.clone())
    } else {
        return Ok(Err((1146, format!("Table '{shown}' doesn't exist"))));
    };
    // Under LOCK TABLES only what is locked can be used.
    if db.holds_table_locks() && !crate::session::is_temp_table_name(&stored) {
        match db.held_lock(&stored) {
            None => {
                let message = format!("Table '{client}' was not locked with LOCK TABLES");
                return Ok(Err((1100, message)));
            }
            Some(crate::lockmgr::LockMode::Shared) if what.writes() => {
                let message =
                    format!("Table '{client}' was locked with a READ lock and can't be updated");
                return Ok(Err((1099, message)));
            }
            Some(_) => {}
        }
    }
    Ok(Ok(found))
}

async fn check_view(db: &Session, vindex: &VectorRegistry, view: &str) -> Result<()> {
    let name = Ident::with_quote('`', view.replace('`', "``"));
    let query = parse_query(&format!("SELECT * FROM {name} LIMIT 0"))?;
    // Behind a pointer: the type of what runs a query is too deep to nest.
    type Running<'a> = Pin<Box<dyn Future<Output = Result<(Schema, Vec<Vec<Value>>)>> + Send + 'a>>;
    let running: Running<'_> = Box::pin(run_subquery_schema(db, vindex, &query));
    running.await.map(|_| ())
}

/// How many faults of a table `CHECK TABLE` lists.
const MAX_FAULTS: usize = 20;

/// Read all of `table` in one snapshot.
async fn in_snapshot<T, F>(db: &Session, work: F) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    if db.in_txn() {
        return work.await;
    }
    db.begin_with_access(Some(true))?;
    let result = work.await;
    db.rollback();
    result
}

/// What is wrong with the table: a row that cannot be read, has another
/// number of columns than the table or is stored under another key than its
/// primary key's; an index entry a row should have and has not; and entries
/// that belong to no row.
async fn check_table(db: &Session, table: &str) -> Result<Vec<String>> {
    Box::pin(in_snapshot(db, async {
        let def = catalog::load(db, table).await?;
        let mut faults = Vec::new();
        // Each index by itself, to name the one at fault.
        let alone: Vec<TableDef> = def
            .indexes
            .iter()
            .filter(|index| !index.vector)
            .map(|index| TableDef {
                indexes: vec![index.clone()],
                ..def.clone()
            })
            .collect();
        let mut entries = vec![0u64; alone.len()];
        let mut missing = vec![0u64; alone.len()];
        let prefix = def.data_prefix();
        let collations = def.pk_collations();
        let mut cursor: Option<Vec<u8>> = None;
        let mut number = 0u64;
        loop {
            let batch = db
                .statement_batch(prefix.clone(), cursor.clone(), 2048)
                .await?;
            let Some((last, _)) = batch.last() else { break };
            cursor = Some(last.clone());
            let full = batch.len() == 2048;
            let mut wanted: Vec<(usize, Vec<u8>, Vec<u8>)> = Vec::new();
            for (key, value) in &batch {
                number += 1;
                let row = match rowdec::decode_row(value) {
                    Ok(row) => row,
                    Err(_) => {
                        faults.push(format!("Row {number} cannot be read"));
                        continue;
                    }
                };
                if row.len() != def.schema.columns.len() {
                    faults.push(format!(
                        "Row {number} has {} columns, the table {}",
                        row.len(),
                        def.schema.columns.len()
                    ));
                    continue;
                }
                if def.has_pk() {
                    let place = keyenc::encode_columns_coll(&row, &def.pk_cols, &collations);
                    if !place.is_ok_and(|place| key[prefix.len()..] == place[..]) {
                        faults.push(format!("Row {number} is not where its primary key says"));
                    }
                }
                for (at, index) in alone.iter().enumerate() {
                    let mut of_row = index::entries_for_row(index, &row, key)?;
                    of_row.sort();
                    of_row.dedup();
                    entries[at] += of_row.len() as u64;
                    wanted.extend(of_row.into_iter().map(|(entry, value)| (at, entry, value)));
                }
            }
            let keys = wanted.iter().map(|(_, entry, _)| entry.clone()).collect();
            let stored = db.multi_get(keys).await?;
            for ((at, _, value), stored) in wanted.into_iter().zip(stored) {
                if stored.as_ref() != Some(&value) {
                    missing[at] += 1;
                }
            }
            if !full || faults.len() >= MAX_FAULTS {
                break;
            }
        }
        if faults.len() >= MAX_FAULTS {
            return Ok(faults);
        }
        for (at, index) in alone.iter().enumerate() {
            let name = &index.indexes[0].name;
            if missing[at] > 0 {
                faults.push(format!(
                    "Index '{name}' has no entry, or a wrong one, for {} of the rows' values",
                    missing[at]
                ));
                continue;
            }
            let mut stored = 0u64;
            for prefix in [
                index::index_prefix(&def.storage_name(), name),
                index::indexnull_scan_prefix(&def.storage_name(), name),
            ] {
                stored += count_entries(db, &def, name, prefix).await?;
            }
            if stored != entries[at] {
                faults.push(format!(
                    "Index '{name}' has {stored} entries, and the rows' values take {}",
                    entries[at]
                ));
            }
        }
        Ok(faults)
    }))
    .await
}

async fn count_entries(db: &Session, def: &TableDef, name: &str, prefix: Vec<u8>) -> Result<u64> {
    let mut cursor: Option<Vec<u8>> = None;
    let mut stored = 0u64;
    loop {
        let batch = db
            .statement_batch(prefix.clone(), cursor.clone(), 4096)
            .await?;
        let Some((last, _)) = batch.last() else { break };
        cursor = Some(last.clone());
        stored += batch
            .iter()
            // An index named `a::b` has its entries under the prefix of `a`.
            .filter(|(key, _)| match index::key_owner(def, key) {
                Some(Some(owner)) => owner.name == name,
                _ => true,
            })
            .count() as u64;
        if batch.len() < 4096 {
            break;
        }
    }
    Ok(stored)
}

/// A sum over the table's rows that does not depend on their order: the same
/// rows give the same sum, here and on a replica. It is not MySQL's number,
/// which depends on how InnoDB stores a row.
async fn checksum(db: &Session, table: &str) -> Result<i64> {
    Box::pin(in_snapshot(db, async {
        let def = catalog::load(db, table).await?;
        let prefix = def.data_prefix();
        let mut cursor: Option<Vec<u8>> = None;
        let mut sum = 0u32;
        loop {
            let batch = db
                .statement_batch(prefix.clone(), cursor.clone(), 4096)
                .await?;
            let Some((last, _)) = batch.last() else { break };
            cursor = Some(last.clone());
            for (_, value) in &batch {
                let mut crc = Crc::new();
                for value in rowdec::decode_row(value)? {
                    let bytes = match value {
                        Value::Null => {
                            crc.add(&[0]);
                            continue;
                        }
                        Value::Bytes(bytes) => bytes,
                        value => value.to_wire_string().unwrap_or_default().into_bytes(),
                    };
                    crc.add(&[1]);
                    crc.add(&(bytes.len() as u64).to_le_bytes());
                    crc.add(&bytes);
                }
                sum = sum.wrapping_add(crc.0 ^ u32::MAX);
            }
            if batch.len() < 4096 {
                break;
            }
        }
        Ok(i64::from(sum))
    }))
    .await
}

/// CRC-32 as `CRC32()` has it, over bytes that come in pieces.
struct Crc(u32);

impl Crc {
    fn new() -> Crc {
        Crc(u32::MAX)
    }

    fn add(&mut self, bytes: &[u8]) {
        const TABLE: [u32; 256] = {
            let mut table = [0u32; 256];
            let mut i = 0;
            while i < 256 {
                let mut crc = i as u32;
                let mut bit = 0;
                while bit < 8 {
                    crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
                    bit += 1;
                }
                table[i] = crc;
                i += 1;
            }
            table
        };
        for &byte in bytes {
            self.0 = (self.0 >> 8) ^ TABLE[((self.0 ^ u32::from(byte)) & 0xFF) as usize];
        }
    }
}
