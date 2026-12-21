//! ElyraSQL error model. No internal engine names leak through here.

use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

/// What the catalog refused.
///
/// Clients branch on the specific MySQL code: an ORM reports "no such table" and
/// "unknown column" very differently, and a migration tool may treat "already
/// exists" as success. This used to be recovered by matching prefixes of the
/// human-readable message, which meant rewording an error silently changed the
/// code a client saw. The kind is now carried explicitly, so the wire code never
/// depends on message text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogError {
    /// The named table, view or materialized view does not exist.
    /// `ER_NO_SUCH_TABLE`. Also the bucket for catalog refusals with no more
    /// specific code, which is what the message-matching default did.
    Missing,
    /// A table or view of that name is already there. `ER_TABLE_EXISTS_ERROR`.
    Exists,
    /// A column named in a key, index or constraint does not exist on the table.
    /// `ER_BAD_FIELD_ERROR`.
    UnknownColumn,
    /// An index of that name is already there. `ER_DUP_KEYNAME`.
    IndexExists,
    /// The named index does not exist. `ER_KEY_DOES_NOT_EXIST`.
    UnknownIndex,
}

/// Which kind of duplicate was refused. A duplicate *key value* and a duplicate
/// *column name* are different errors to a client: 1062 is retryable-ish data,
/// 1060 is a schema mistake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateError {
    /// A row collides with an existing key value. `ER_DUP_ENTRY`.
    Entry,
    /// A `CREATE`/`ALTER` names the same column twice. `ER_DUP_FIELDNAME`.
    ColumnName,
}

/// Which of MySQL's JSON errors an [`Error::Json`] is; each has its own code,
/// and a client may branch on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonError {
    /// Text that is not JSON. `ER_INVALID_JSON_TEXT_IN_PARAM` (3141).
    Text,
    /// Not a JSON path. `ER_INVALID_JSON_PATH` (3143).
    Path,
    /// A value that is neither JSON nor a string where a document is wanted.
    /// `ER_INVALID_TYPE_FOR_JSON` (3146).
    Type,
    /// `JSON_SEARCH`'s second argument is not `one` or `all`.
    /// `ER_JSON_BAD_ONE_OR_ALL_ARG` (3154).
    OneOrAll,
    /// An object member named NULL (`JSON_OBJECTAGG`).
    /// `ER_JSON_DOCUMENT_NULL_KEY` (3158).
    NullKey,
    /// `JSON_ARRAY_INSERT` at a path not ending in an array index.
    /// `ER_INVALID_JSON_PATH_ARRAY_CELL` (3165).
    ArrayCell,
    /// `JSON_VALUE ... ERROR ON EMPTY` found nothing at its path.
    /// `ER_MISSING_JSON_VALUE` (3966).
    Missing,
}

impl JsonError {
    /// MySQL's error code.
    pub fn code(self) -> u16 {
        match self {
            JsonError::Text => 3141,
            JsonError::Path => 3143,
            JsonError::Type => 3146,
            JsonError::OneOrAll => 3154,
            JsonError::NullKey => 3158,
            JsonError::ArrayCell => 3165,
            JsonError::Missing => 3966,
        }
    }

    /// MySQL's SQLSTATE: a bad document is a data exception, a bad path or
    /// argument a syntax error.
    pub fn sqlstate(self) -> &'static [u8; 5] {
        match self {
            JsonError::Text | JsonError::Type | JsonError::NullKey => b"22032",
            JsonError::Path | JsonError::OneOrAll | JsonError::ArrayCell => b"42000",
            JsonError::Missing => b"22035",
        }
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("syntax error: {0}")]
    Parse(String),

    #[error("catalog error: {1}")]
    Catalog(CatalogError, String),

    #[error("Unknown database '{0}'")]
    UnknownDatabase(String),

    #[error("unknown table: {0}")]
    UnknownTable(String),

    #[error("unknown column: {0}")]
    UnknownColumn(String),

    #[error("storage error: {0}")]
    Storage(String),

    /// The database file is held by another handle, in this process or another.
    ///
    /// Distinct from [`Error::Storage`] because callers act on it: an embedded
    /// caller waits and retries, a server reports a configuration mistake. It
    /// used to be indistinguishable without matching on the storage engine's
    /// message text.
    #[error("database file is locked by another handle: {0}")]
    StorageLocked(String),

    /// A group function used where it cannot apply: `GROUPING()` without
    /// `WITH ROLLUP`, an aggregate nested in an aggregate. MySQL 1111
    /// (`ER_INVALID_GROUP_FUNC_USE`), which clients branch on distinctly from a
    /// generic query error.
    #[error("invalid use of group function: {0}")]
    InvalidGroupFunction(String),

    /// An `ORDER BY` item (1-based) of a query that is not aggregated holds
    /// an aggregate of it -- one inside a subquery there, whose columns are
    /// the query's. MySQL 3029 (`ER_AGGREGATE_ORDER_NON_AGG_QUERY`), its
    /// text.
    #[error(
        "Expression #{0} of ORDER BY contains aggregate function and applies to the result of a non-aggregated query"
    )]
    AggregateOrderNonAggregated(usize),

    #[error("query error: {0}")]
    Query(String),

    #[error("serialization failure: {0}")]
    Conflict(String),

    /// The message is MySQL's whole text (`Duplicate entry '1' for key
    /// 't.PRIMARY'`, `Duplicate column name 'a'`), with no prefix of ours.
    #[error("{1}")]
    Duplicate(DuplicateError, String),

    /// One of MySQL's JSON errors; the message is MySQL's whole text.
    #[error("{1}")]
    Json(JsonError, String),

    /// A child row whose reference has no parent. MySQL 1452
    /// (`ER_NO_REFERENCED_ROW_2`), with its text.
    #[error("Cannot add or update a child row: a foreign key constraint fails ({0})")]
    ForeignKey(String),

    /// An update or delete of a parent row that a child row still references
    /// (`RESTRICT` / `NO ACTION`). MySQL 1451 (`ER_ROW_IS_REFERENCED_2`); the
    /// child-side failure, a reference to a missing parent, is 1452
    /// ([`Error::ForeignKey`]).
    #[error("Cannot delete or update a parent row: a foreign key constraint fails ({0})")]
    ReferencedRow(String),

    /// NULL stored into a NOT NULL column. MySQL 1048 (`ER_BAD_NULL_ERROR`),
    /// with its text.
    #[error("Column '{0}' cannot be null")]
    NotNull(String),

    /// A row that fails a CHECK constraint. MySQL 3819
    /// (`ER_CHECK_CONSTRAINT_VIOLATED`), with its text.
    #[error("Check constraint '{0}' is violated.")]
    CheckViolated(String),

    /// A value its column cannot hold without losing part of it, such as an
    /// `ENUM` non-member. MySQL 1265 (`WARN_DATA_TRUNCATED`), its text:
    /// `(column, row number)`.
    #[error("Data truncated for column '{0}' at row {1}")]
    DataTruncated(String, usize),

    #[error("type error: {0}")]
    Type(String),

    #[error("out of range: {0}")]
    OutOfRange(String),

    /// An expression whose result its type cannot hold: integer or DOUBLE
    /// arithmetic that overflows. MySQL 1690 (`ER_DATA_OUT_OF_RANGE`), raised
    /// even under `IGNORE`; its text, e.g. `BIGINT value is out of range in
    /// '(9223372036854775807 + 1)'`. A value too big for its *column* is
    /// [`Error::OutOfRange`] (1264) instead.
    #[error("{0}")]
    ValueOutOfRange(String),

    /// MySQL's whole text (`Data too long for column 'c' at row 1`), with no
    /// prefix of ours.
    #[error("{0}")]
    DataTooLong(String),

    #[error("vector error: {0}")]
    Vector(String),

    #[error("analytics error: {0}")]
    Analytics(String),

    #[error("unsupported: {0}")]
    Unsupported(String),

    /// A write attempted in a read-only transaction (`START TRANSACTION READ
    /// ONLY`, `SET [SESSION] TRANSACTION READ ONLY`, `transaction_read_only`).
    /// MySQL 1792 (`ER_CANT_EXECUTE_IN_READ_ONLY_TRANSACTION`), with its text.
    #[error("Cannot execute statement in a READ ONLY transaction.")]
    ReadOnlyTransaction,

    /// `SET TRANSACTION` (no scope) while a transaction is open. MySQL 1568
    /// (`ER_CANT_CHANGE_TX_CHARACTERISTICS`), with its text.
    #[error("Transaction characteristics can't be changed while a transaction is in progress")]
    TransactionInProgress,

    /// `DROP DATABASE` naming one that does not exist. MySQL 1008
    /// (`ER_DB_DROP_EXISTS`), with its text.
    #[error("Can't drop database '{0}'; database doesn't exist")]
    DatabaseMissing(String),

    /// `SELECT ... INTO @a, @b` whose select list has a different number of
    /// columns. MySQL 1222 (`ER_WRONG_NUMBER_OF_COLUMNS_IN_SELECT`), its text.
    #[error("The used SELECT statements have a different number of columns")]
    IntoColumnCount,

    /// `SELECT ... INTO name` where `name` is no declared local (or is used
    /// outside a procedure). MySQL 1327 (`ER_SP_UNDECLARED_VAR`), its text.
    #[error("Undeclared variable: {0}")]
    UndeclaredVariable(String),

    /// `DROP` or `CALL` of a stored routine that does not exist. MySQL 1305
    /// (`ER_SP_DOES_NOT_EXIST`), its text: `(kind, qualified name)`, as
    /// `FUNCTION elyra.f`.
    #[error("{0} {1} does not exist")]
    RoutineMissing(&'static str, String),

    /// `CREATE USER|ROLE` of an account that exists, or `DROP USER|ROLE` of
    /// one that does not, without `IF [NOT] EXISTS`. MySQL 1396
    /// (`ER_CANNOT_USER`), its text: `(operation, account name, host)`.
    #[error("Operation {0} failed for '{1}'@'{2}'")]
    AccountOperation(&'static str, String, String),

    /// `SET ROLE` or `SET DEFAULT ROLE` naming a role the account was not
    /// granted (or no role at all). MySQL 3530 (`ER_ROLE_NOT_GRANTED`), its
    /// text: `(role, role's host, account)`, the account quoted as MySQL
    /// shows it, `` `u`@`localhost` ``.
    #[error("`{0}`@`{1}` is not granted to {2}")]
    RoleNotGranted(String, String, String),

    /// `GRANT ... TO` an account that does not exist. MySQL 1410
    /// (`ER_CANT_CREATE_USER_WITH_GRANT`), with its text.
    #[error("You are not allowed to create a user with GRANT")]
    GrantCreatesUser,

    /// `IDENTIFIED WITH mysql_native_password AS 'hash'` whose hash is not
    /// `*` and 40 hex digits. MySQL 1827 (`ER_PASSWORD_FORMAT`), its text.
    #[error("The password hash doesn't have the expected format.")]
    PasswordHashFormat,

    /// A view whose definer matches no account. MySQL 1449
    /// (`ER_NO_SUCH_USER`), its text: `(name, host)`.
    #[error("The user specified as a definer ('{0}'@'{1}') does not exist")]
    NoSuchDefiner(String, String),

    /// `SET PASSWORD FOR` an account that does not exist. MySQL 1133
    /// (`ER_PASSWORD_NO_MATCH`), with its text.
    #[error("Can't find any matching row in the user table")]
    NoMatchingUser,

    /// A role or account that does not exist, as `GRANT r TO u`, `REVOKE r
    /// FROM u` and `SET DEFAULT ROLE ALL TO u` name it. MySQL 3523
    /// (`ER_UNKNOWN_AUTHID`), its text: `(name, host)`.
    #[error("Unknown authorization ID `{0}`@`{1}`")]
    UnknownAuthId(String, String),

    /// `SHOW GRANTS FOR` an account that does not exist -- a role named
    /// with another host than its own among them. MySQL 1141
    /// (`ER_NONEXISTING_GRANT`), its text: `(name, host)`.
    #[error("There is no such grant defined for user '{0}' on host '{1}'")]
    NoSuchGrant(String, String),

    /// A statement refused a table privilege. MySQL 1142
    /// (`ER_TABLEACCESS_DENIED_ERROR`), its text: `(privileges, user, the
    /// client's host, table)`, as `INSERT, DELETE command denied to user
    /// 'u'@'localhost' for table 't'`. Boxed, so that no `Result` grows.
    #[error("{} command denied to user '{}'@'{}' for table '{}'", .0[0], .0[1], .0[2], .0[3])]
    TableAccessDenied(Box<[String; 4]>),

    /// A statement refused a column privilege. MySQL 1143
    /// (`ER_COLUMNACCESS_DENIED_ERROR`), its text: `(privilege, user, the
    /// client's host, column, table)`.
    #[error(
        "{} command denied to user '{}'@'{}' for column '{}' in table '{}'",
        .0[0], .0[1], .0[2], .0[3], .0[4]
    )]
    ColumnAccessDenied(Box<[String; 5]>),

    /// A statement refused a database privilege, such as `GRANT ... ON db.*`
    /// or `SET PASSWORD FOR` another account (database `mysql`). MySQL 1044
    /// (`ER_DBACCESS_DENIED_ERROR`), its text: `(user, account host, database)`.
    #[error("Access denied for user '{0}'@'{1}' to database '{2}'")]
    DbAccessDenied(String, String, String),

    /// `GRANT` / `REVOKE ... ON *.*` without the privileges it gives: MySQL
    /// answers 1045 (`ER_ACCESS_DENIED_ERROR`) there, its text: `(user,
    /// account host)`.
    #[error("Access denied for user '{0}'@'{1}' (using password: YES)")]
    AccessDeniedGlobalGrant(String, String),

    /// A statement that needs a privilege the account lacks, such as `SET
    /// DEFAULT ROLE` for another account without CREATE USER. MySQL 1227
    /// (`ER_SPECIFIC_ACCESS_DENIED_ERROR`), its text, naming the privilege.
    #[error("Access denied; you need (at least one of) the {0} privilege(s) for this operation")]
    SpecificAccessDenied(&'static str),

    /// A view whose definer (or, `SQL SECURITY INVOKER`, whose invoker) cannot
    /// read what it reads. MySQL 1356 (`ER_VIEW_INVALID`), its text, which
    /// names the view and not the table behind it.
    #[error("View '{0}' references invalid table(s) or column(s) or function(s) or definer/invoker of view lack rights to use them")]
    ViewRights(String),

    /// `SHOW CREATE TRIGGER` of a trigger that does not exist. MySQL 1360
    /// (`ER_TRG_DOES_NOT_EXIST`), with its text.
    #[error("Trigger does not exist")]
    TriggerMissing,

    /// `SHOW CREATE VIEW` of a table that is not a view. MySQL 1347
    /// (`ER_WRONG_OBJECT`), its text: the qualified name, as `elyra.t`.
    #[error("'{0}' is not VIEW")]
    NotView(String),

    /// A write, under `LOCK TABLES`, to a table this session locked `READ`.
    /// MySQL 1099 (`ER_TABLE_NOT_LOCKED_FOR_WRITE`), with its text.
    #[error("Table '{0}' was locked with a READ lock and can't be updated")]
    TableLockedForRead(String),

    /// A table used under `LOCK TABLES` that this session did not lock. MySQL
    /// 1100 (`ER_TABLE_NOT_LOCKED`), with its text.
    #[error("Table '{0}' was not locked with LOCK TABLES")]
    TableNotLocked(String),

    /// A write while this session holds `FLUSH TABLES WITH READ LOCK`. MySQL
    /// 1223 (`ER_CANT_UPDATE_WITH_READLOCK`), with its text.
    #[error("Can't execute the query because you have a conflicting read lock")]
    ConflictingReadLock,

    /// `COLLATE` naming a collation MySQL does not have. MySQL 1273
    /// (`ER_UNKNOWN_COLLATION`), with its text.
    #[error("Unknown collation: '{0}'")]
    UnknownCollation(String),

    /// `COLLATE` naming another character set's collation. MySQL 1253
    /// (`ER_COLLATION_CHARSET_MISMATCH`), with its text.
    #[error("COLLATION '{0}' is not valid for CHARACTER SET 'utf8mb4'")]
    CollationCharset(String),

    /// Two operands with different explicit `COLLATE`s. MySQL 1267
    /// (`ER_CANT_AGGREGATE_2COLLATIONS`), its text: (left, right, operation).
    #[error("Illegal mix of collations ({0},EXPLICIT) and ({1},EXPLICIT) for operation '{2}'")]
    CollationMix(String, String, String),

    /// A table named twice in one `LOCK TABLES`. MySQL 1066
    /// (`ER_NONUNIQ_TABLE`), with its text.
    #[error("Not unique table/alias: '{0}'")]
    NotUniqueTable(String),

    /// A column name that two sources in scope have, such as a bare name
    /// in `ON DUPLICATE KEY UPDATE` beside a row alias. MySQL 1052
    /// (`ER_NON_UNIQ_ERROR`), with its text.
    #[error("Column '{0}' in field list is ambiguous")]
    AmbiguousColumn(String),

    /// A bare name two items of a select list go by, read where the select
    /// list is (`ORDER BY`, `GROUP BY`, `HAVING`): the name and MySQL's name
    /// for the clause. MySQL 1052 (`ER_NON_UNIQ_ERROR`), with its text.
    #[error("Column '{0}' in {1} is ambiguous")]
    AmbiguousColumnIn(String, &'static str),

    /// A select-list position past the list (`GROUP BY 3` for two items,
    /// `ORDER BY 0`): the position as written and MySQL's name for the
    /// clause. MySQL 1054 (`ER_BAD_FIELD_ERROR`), with its text.
    #[error("Unknown column '{0}' in '{1}'")]
    UnknownColumnIn(String, &'static str),

    /// `GROUP BY <position>` of an aggregate or a window function, by the
    /// item's name. MySQL 1056 (`ER_WRONG_GROUP_FIELD`), with its text.
    #[error("Can't group on '{0}'")]
    CantGroupOn(String),

    /// A window's `PARTITION BY` or `ORDER BY` written as a position, by the
    /// window's name (`<unnamed window>` for one written in `OVER`). MySQL
    /// 3592 (`ER_WINDOW_ILLEGAL_ORDER_BY`), with its text.
    #[error(
        "Window '{0}': ORDER BY or PARTITION BY uses legacy position indication which is not supported, use expression."
    )]
    WindowPosition(String),

    /// `sql_mode` `ONLY_FULL_GROUP_BY`: an expression of a grouped query
    /// reads a column that is neither grouped, aggregated nor functionally
    /// dependent on the grouped columns. The expression's position, MySQL's
    /// name for where it is (`SELECT list`, `ORDER BY clause`, `PARTITION BY
    /// or ORDER BY clause of window 'w'`) and the column. MySQL 1055
    /// (`ER_WRONG_FIELD_WITH_GROUP`), with its text.
    #[error(
        "Expression #{0} of {1} is not in GROUP BY clause and contains nonaggregated column '{2}' which is not functionally dependent on columns in GROUP BY clause; this is incompatible with sql_mode=only_full_group_by"
    )]
    NotInGroupBy(usize, String, String),

    /// `sql_mode` `ONLY_FULL_GROUP_BY`: an aggregated query without `GROUP
    /// BY` (one row) reads a column outside an aggregate. As
    /// [`Error::NotInGroupBy`]. MySQL 1140 (`ER_MIX_OF_GROUP_FUNC_AND_FIELDS`),
    /// with its text.
    #[error(
        "In aggregated query without GROUP BY, expression #{0} of {1} contains nonaggregated column '{2}'; this is incompatible with sql_mode=only_full_group_by"
    )]
    NonAggregatedColumn(usize, String, String),

    /// `sql_mode` `ONLY_FULL_GROUP_BY`: `SELECT DISTINCT ... ORDER BY` an
    /// expression that reads a column the select list does not have: its
    /// position in `ORDER BY` and the column. MySQL 3065
    /// (`ER_FIELD_IN_ORDER_NOT_SELECT`), with its text.
    #[error(
        "Expression #{0} of ORDER BY clause is not in SELECT list, references column '{1}' which is not in SELECT list; this is incompatible with DISTINCT"
    )]
    OrderNotInDistinct(usize, String),

    /// A list of column names of another length than the columns it names,
    /// such as `INSERT ... AS new(a)` for two columns. MySQL 1353
    /// (`ER_VIEW_WRONG_LIST`), with its text.
    #[error(
        "In definition of view, derived table or common table expression, SELECT list and column names list have different column counts"
    )]
    ColumnNameCount,

    /// A value assigned to a generated column, such as `ON DUPLICATE KEY
    /// UPDATE g = 7`: column, then table. MySQL 3105
    /// (`ER_NON_DEFAULT_VALUE_FOR_GENERATED_COLUMN`), with its text.
    #[error("The value specified for generated column '{0}' in table '{1}' is not allowed.")]
    GeneratedColumnValue(String, String),

    /// A second primary key on a table. MySQL 1068 (`ER_MULTIPLE_PRI_KEY`).
    #[error("Multiple primary key defined")]
    MultiplePrimaryKey,

    /// A column's DEFAULT its type cannot hold, named by the column. MySQL
    /// 1067 (`ER_INVALID_DEFAULT`).
    #[error("Invalid default value for '{0}'")]
    InvalidDefault(String),

    /// A recursive CTE that ran more iterations than
    /// `@@cte_max_recursion_depth`; the count it stopped at. MySQL 3636
    /// (`ER_CTE_MAX_RECURSION_DEPTH`), with its text.
    #[error(
        "Recursive query aborted after {0} iterations. Try increasing \
         @@cte_max_recursion_depth to a larger value."
    )]
    CteRecursionDepth(usize),

    /// A table name a client may not use: one ElyraSQL keeps for the stored
    /// names of temporary tables. MySQL 1103 (`ER_WRONG_TABLE_NAME`).
    #[error("Incorrect table name '{0}'")]
    WrongTableName(String),

    /// A foreign key on a temporary table. MySQL 1215
    /// (`ER_CANNOT_ADD_FOREIGN`).
    #[error("Cannot add foreign key constraint")]
    CannotAddForeign,

    /// A foreign key that references a temporary table, named. MySQL 1824
    /// (`ER_FK_CANNOT_OPEN_PARENT`).
    #[error("Failed to open the referenced table '{0}'")]
    ForeignParentMissing(String),

    /// `DROP TABLE` of tables that do not exist, named `db.table` and joined
    /// by commas. MySQL 1051 (`ER_BAD_TABLE_ERROR`).
    #[error("Unknown table '{0}'")]
    BadTable(String),

    /// A view over a temporary table. MySQL 1352 (`ER_VIEW_SELECT_TMPTABLE`).
    #[error("View's SELECT refers to a temporary table '{0}'")]
    ViewTempTable(String),

    /// A trigger on a temporary table, named by the table. MySQL 1361
    /// (`ER_TRG_ON_VIEW_OR_TEMP_TABLE`).
    #[error("Trigger's '{0}' is view or temporary table")]
    TriggerTempTable(String),

    /// A key (PRIMARY, UNIQUE or INDEX) on a JSON column. MySQL 3152
    /// (`ER_JSON_USED_AS_KEY`), with its text.
    #[error(
        "JSON column '{0}' supports indexing only via generated columns on a specified JSON path."
    )]
    JsonKey(String),

    /// An `INSERT` that leaves out a NOT NULL column with no default. MySQL
    /// 1364 (`ER_NO_DEFAULT_FOR_FIELD`), with its text.
    #[error("Field '{0}' doesn't have a default value")]
    NoDefault(String),

    /// An `ALTER` that would leave NULL in a column it makes NOT NULL (or in a
    /// new primary key). MySQL 1138 (`ER_INVALID_USE_OF_NULL`), with its text.
    #[error("Invalid use of NULL value")]
    InvalidNull,

    /// A stored value that does not convert to a column's new type, such as
    /// `'not-a-date'` for `MODIFY d DATE`. MySQL 1292
    /// (`ER_TRUNCATED_WRONG_VALUE`), with its text.
    #[error("{0}")]
    IncorrectValue(String),

    /// A literal that is not a value of its type, such as `DATE '2024-02-30'`.
    /// MySQL 1525 (`ER_WRONG_VALUE`), with its text.
    #[error("{0}")]
    WrongValue(String),

    /// A built-in function called with the wrong number of arguments. MySQL
    /// 1582 (`ER_WRONG_PARAMCOUNT_TO_NATIVE_FCT`); the function's name.
    #[error("Incorrect parameter count in the call to native function '{0}'")]
    ParamCount(String),

    /// A scalar subquery that returned more than one row. MySQL 1242
    /// (`ER_SUBQUERY_NO_1_ROW`), with its text.
    #[error("Subquery returns more than 1 row")]
    SubqueryRows,

    /// A row compared with one of a different width: `(1, 2) IN ((1, 2, 3))`.
    /// MySQL 1241 (`ER_OPERAND_COLUMNS`), with its text; the width wanted.
    #[error("Operand should contain {0} column(s)")]
    OperandColumns(usize),

    /// An `UPDATE`, `DELETE` or `INSERT ... VALUES` whose subquery reads the
    /// table it writes. MySQL 1093 (`ER_UPDATE_TABLE_USED`), with its text.
    #[error("You can't specify target table '{0}' for update in FROM clause")]
    TargetInSubquery(String),

    /// The same, through a view over the written table. MySQL 1443
    /// (`ER_VIEW_PREVENT_UPDATE`), its text: `(view, operation, table)`.
    #[error("The definition of table '{0}' prevents operation {1} on table '{2}'.")]
    ViewPreventsOperation(String, &'static str, String),

    /// `SELECT ... INTO @var` that found more than one row. MySQL 1172
    /// (`ER_TOO_MANY_ROWS`), with its text.
    #[error("Result consisted of more than one row")]
    TooManyRows,

    /// EXECUTE or DEALLOCATE PREPARE of a name no PREPARE made (MySQL 1243).
    #[error("Unknown prepared statement handler ({0}) given to {1}")]
    UnknownStmtHandler(String, &'static str),

    /// EXECUTE with a USING list of the wrong length (MySQL 1210).
    #[error("Incorrect arguments to {0}")]
    WrongArguments(&'static str),

    /// A prepare past `max_prepared_stmt_count` (MySQL 1461).
    #[error("Can't create more than max_prepared_stmt_count statements (current value: {0})")]
    MaxPreparedStmts(usize),

    /// A statement PREPARE does not take, PREPARE itself among them (MySQL 1295).
    #[error("This command is not supported in the prepared statement protocol yet")]
    UnsupportedPs,

    /// An empty statement text (MySQL 1065).
    #[error("Query was empty")]
    EmptyQuery,

    /// `YEAR(n)` with a width other than 4. MySQL 1818
    /// (`ER_INVALID_YEAR_COLUMN_LENGTH`).
    #[error("Invalid display width. Use YEAR instead.")]
    InvalidYearWidth,

    /// A MySQL error by its code, with MySQL's whole text: a warning MySQL
    /// makes an error in a strict INSERT or UPDATE (`Datetime function:
    /// datetime field overflow`, 1441; `Division by 0`, 1365), a stored
    /// routine's (`Cursor is not open`, 1326), a `LOAD DATA` file's (`File
    /// '/x' not found (OS errno 2 - No such file or directory)`, 29).
    #[error("{1}")]
    Raised(u16, String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    /// MySQL error code to report over the wire. Defaults to 1064
    /// (ER_PARSE_ERROR) for parse issues, 1105 (ER_UNKNOWN_ERROR) otherwise.
    pub fn mysql_code(&self) -> u16 {
        match self {
            Error::Parse(_) => 1064,
            Error::Json(kind, _) => kind.code(),
            Error::Catalog(kind, _) => match kind {
                CatalogError::Missing => 1146,       // ER_NO_SUCH_TABLE
                CatalogError::Exists => 1050,        // ER_TABLE_EXISTS_ERROR
                CatalogError::UnknownColumn => 1054, // ER_BAD_FIELD_ERROR
                CatalogError::IndexExists => 1061,   // ER_DUP_KEYNAME
                CatalogError::UnknownIndex => 1176,  // ER_KEY_DOES_NOT_EXIST
            },
            Error::UnknownDatabase(_) => 1049, // ER_BAD_DB_ERROR
            Error::UnknownTable(_) => 1109,    // ER_UNKNOWN_TABLE
            Error::UnknownColumn(_) => 1054,   // ER_BAD_FIELD_ERROR
            Error::Type(_) => 1366,            // ER_TRUNCATED_WRONG_VALUE
            // MySQL answers 1264 for a value that does not fit the *column* and
            // 1690 for an expression that overflows its type. Storing a value is
            // by far the common case here, and both share SQLSTATE 22003.
            Error::OutOfRange(_) => 1264, // ER_WARN_DATA_OUT_OF_RANGE
            Error::ValueOutOfRange(_) => 1690, // ER_DATA_OUT_OF_RANGE
            Error::DataTooLong(_) => 1406, // ER_DATA_TOO_LONG
            Error::Unsupported(_) => 1235, // ER_NOT_SUPPORTED_YET
            Error::Conflict(_) => 1213,   // ER_LOCK_DEADLOCK (serialization failure)
            Error::StorageLocked(_) => 1015, // ER_CANT_LOCK
            Error::InvalidGroupFunction(_) => 1111, // ER_INVALID_GROUP_FUNC_USE
            Error::AggregateOrderNonAggregated(_) => 3029, // ER_AGGREGATE_ORDER_NON_AGG_QUERY
            Error::Duplicate(DuplicateError::ColumnName, _) => 1060, // ER_DUP_FIELDNAME
            Error::Duplicate(DuplicateError::Entry, _) => 1062, // ER_DUP_ENTRY
            Error::ForeignKey(_) => 1452, // ER_NO_REFERENCED_ROW
            Error::ReferencedRow(_) => 1451, // ER_ROW_IS_REFERENCED_2
            Error::NotNull(_) => 1048,    // ER_BAD_NULL_ERROR
            Error::CheckViolated(_) => 3819, // ER_CHECK_CONSTRAINT_VIOLATED
            Error::DataTruncated(..) => 1265, // WARN_DATA_TRUNCATED
            Error::ReadOnlyTransaction => 1792, // ER_CANT_EXECUTE_IN_READ_ONLY_TRANSACTION
            Error::TransactionInProgress => 1568, // ER_CANT_CHANGE_TX_CHARACTERISTICS
            Error::DatabaseMissing(_) => 1008, // ER_DB_DROP_EXISTS
            Error::IntoColumnCount => 1222, // ER_WRONG_NUMBER_OF_COLUMNS_IN_SELECT
            Error::TooManyRows => 1172,   // ER_TOO_MANY_ROWS
            Error::SubqueryRows => 1242,  // ER_SUBQUERY_NO_1_ROW
            Error::OperandColumns(_) => 1241, // ER_OPERAND_COLUMNS
            Error::InvalidNull => 1138,   // ER_INVALID_USE_OF_NULL
            Error::NoDefault(_) => 1364,  // ER_NO_DEFAULT_FOR_FIELD
            Error::GeneratedColumnValue(..) => 3105, // ER_NON_DEFAULT_VALUE_FOR_GENERATED_COLUMN
            Error::JsonKey(_) => 3152,    // ER_JSON_USED_AS_KEY
            Error::MultiplePrimaryKey => 1068, // ER_MULTIPLE_PRI_KEY
            Error::InvalidDefault(_) => 1067, // ER_INVALID_DEFAULT
            Error::CteRecursionDepth(_) => 3636, // ER_CTE_MAX_RECURSION_DEPTH
            Error::WrongTableName(_) => 1103, // ER_WRONG_TABLE_NAME
            Error::CannotAddForeign => 1215, // ER_CANNOT_ADD_FOREIGN
            Error::ForeignParentMissing(_) => 1824, // ER_FK_CANNOT_OPEN_PARENT
            Error::BadTable(_) => 1051,   // ER_BAD_TABLE_ERROR
            Error::ViewTempTable(_) => 1352, // ER_VIEW_SELECT_TMPTABLE
            Error::TriggerTempTable(_) => 1361, // ER_TRG_ON_VIEW_OR_TEMP_TABLE
            Error::IncorrectValue(_) => 1292, // ER_TRUNCATED_WRONG_VALUE
            Error::ParamCount(_) => 1582, // ER_WRONG_PARAMCOUNT_TO_NATIVE_FCT
            Error::WrongValue(_) => 1525, // ER_WRONG_VALUE
            Error::TargetInSubquery(_) => 1093, // ER_UPDATE_TABLE_USED
            Error::ViewPreventsOperation(..) => 1443, // ER_VIEW_PREVENT_UPDATE
            Error::UndeclaredVariable(_) => 1327, // ER_SP_UNDECLARED_VAR
            Error::RoutineMissing(..) => 1305, // ER_SP_DOES_NOT_EXIST
            Error::AccountOperation(..) => 1396, // ER_CANNOT_USER
            Error::RoleNotGranted(..) => 3530, // ER_ROLE_NOT_GRANTED
            Error::UnknownAuthId(..) => 3523, // ER_UNKNOWN_AUTHID
            Error::NoSuchGrant(..) => 1141, // ER_NONEXISTING_GRANT
            Error::GrantCreatesUser => 1410, // ER_CANT_CREATE_USER_WITH_GRANT
            Error::NoMatchingUser => 1133, // ER_PASSWORD_NO_MATCH
            Error::PasswordHashFormat => 1827, // ER_PASSWORD_FORMAT
            Error::NoSuchDefiner(..) => 1449, // ER_NO_SUCH_USER
            Error::TableAccessDenied(..) => 1142, // ER_TABLEACCESS_DENIED_ERROR
            Error::ColumnAccessDenied(..) => 1143, // ER_COLUMNACCESS_DENIED_ERROR
            Error::DbAccessDenied(..) => 1044, // ER_DBACCESS_DENIED_ERROR
            Error::AccessDeniedGlobalGrant(..) => 1045, // ER_ACCESS_DENIED_ERROR
            Error::SpecificAccessDenied(_) => 1227, // ER_SPECIFIC_ACCESS_DENIED_ERROR
            Error::ViewRights(_) => 1356, // ER_VIEW_INVALID
            Error::TriggerMissing => 1360, // ER_TRG_DOES_NOT_EXIST
            Error::NotView(_) => 1347,    // ER_WRONG_OBJECT
            Error::TableLockedForRead(_) => 1099, // ER_TABLE_NOT_LOCKED_FOR_WRITE
            Error::TableNotLocked(_) => 1100, // ER_TABLE_NOT_LOCKED
            Error::ConflictingReadLock => 1223, // ER_CANT_UPDATE_WITH_READLOCK
            Error::NotUniqueTable(_) => 1066, // ER_NONUNIQ_TABLE
            Error::AmbiguousColumn(_) | Error::AmbiguousColumnIn(..) => 1052, // ER_NON_UNIQ_ERROR
            Error::UnknownColumnIn(..) => 1054, // ER_BAD_FIELD_ERROR
            Error::CantGroupOn(_) => 1056, // ER_WRONG_GROUP_FIELD
            Error::WindowPosition(_) => 3592, // ER_WINDOW_ILLEGAL_ORDER_BY
            Error::NotInGroupBy(..) => 1055, // ER_WRONG_FIELD_WITH_GROUP
            Error::NonAggregatedColumn(..) => 1140, // ER_MIX_OF_GROUP_FUNC_AND_FIELDS
            Error::OrderNotInDistinct(..) => 3065, // ER_FIELD_IN_ORDER_NOT_SELECT
            Error::ColumnNameCount => 1353, // ER_VIEW_WRONG_LIST
            Error::UnknownCollation(_) => 1273, // ER_UNKNOWN_COLLATION
            Error::CollationCharset(_) => 1253, // ER_COLLATION_CHARSET_MISMATCH
            Error::CollationMix(..) => 1267, // ER_CANT_AGGREGATE_2COLLATIONS
            Error::UnknownStmtHandler(..) => 1243, // ER_UNKNOWN_STMT_HANDLER
            Error::WrongArguments(_) => 1210, // ER_WRONG_ARGUMENTS
            Error::MaxPreparedStmts(_) => 1461, // ER_MAX_PREPARED_STMT_COUNT_REACHED
            Error::UnsupportedPs => 1295, // ER_UNSUPPORTED_PS
            Error::EmptyQuery => 1065,    // ER_EMPTY_QUERY
            Error::InvalidYearWidth => 1818, // ER_INVALID_YEAR_COLUMN_LENGTH
            Error::Raised(code, _) => *code,
            _ => 1105,
        }
    }

    /// MySQL SQLSTATE string.
    pub fn sqlstate(&self) -> &'static [u8; 5] {
        match self {
            Error::Parse(_) => b"42000",
            Error::Catalog(kind, _) => match kind {
                CatalogError::UnknownColumn => b"42S22",
                CatalogError::Exists => b"42S01",
                CatalogError::IndexExists | CatalogError::UnknownIndex => b"42000",
                CatalogError::Missing => b"42S02",
            },
            Error::UnknownDatabase(_) => b"42000",
            Error::UnknownTable(_) | Error::BadTable(_) => b"42S02",
            Error::UnknownColumn(_) => b"42S22",
            Error::OutOfRange(_) | Error::ValueOutOfRange(_) => b"22003",
            Error::DataTooLong(_) => b"22001",
            Error::Duplicate(DuplicateError::ColumnName, _) => b"42S21",
            Error::Duplicate(DuplicateError::Entry, _)
            | Error::ForeignKey(_)
            | Error::ReferencedRow(_)
            | Error::NotNull(_) => b"23000",
            Error::DataTruncated(..) => b"01000",
            Error::Json(kind, _) => kind.sqlstate(),
            Error::InvalidNull => b"22004",
            Error::IncorrectValue(_) => b"22007",
            Error::ParamCount(_) => b"42000",
            Error::ReadOnlyTransaction => b"25006",
            Error::TransactionInProgress => b"25001",
            Error::IntoColumnCount | Error::SubqueryRows | Error::OperandColumns(_) => b"21000",
            Error::TooManyRows => b"42000",
            Error::UndeclaredVariable(_) => b"42000",
            Error::RoutineMissing(..) => b"42000",
            Error::NotUniqueTable(_) => b"42000",
            Error::AmbiguousColumn(_) | Error::AmbiguousColumnIn(..) => b"23000",
            Error::UnknownColumnIn(..) => b"42S22",
            Error::CantGroupOn(_) => b"42000",
            Error::NotInGroupBy(..) | Error::NonAggregatedColumn(..) => b"42000",
            Error::CollationCharset(_) => b"42000",
            Error::AccessDeniedGlobalGrant(..) => b"28000",
            Error::MaxPreparedStmts(_)
            | Error::SpecificAccessDenied(_)
            | Error::TableAccessDenied(..)
            | Error::ColumnAccessDenied(..)
            | Error::DbAccessDenied(..)
            | Error::NoSuchGrant(..)
            | Error::GrantCreatesUser
            | Error::NoMatchingUser
            | Error::EmptyQuery
            | Error::JsonKey(_)
            | Error::MultiplePrimaryKey
            | Error::InvalidDefault(_)
            | Error::WrongTableName(_) => b"42000",
            Error::Raised(code, _) => match code {
                1441 => b"22008", // ER_DATETIME_FUNCTION_OVERFLOW
                1365 => b"22012", // ER_DIVISION_BY_ZERO
                1264 => b"22003",
                1292 => b"22007",
                1265 | 1261 | 1262 => b"01000", // truncated; LOAD DATA's too few / many fields
                1425..=1427 => b"42000",        // too big scale/precision, M < D
                1136 => b"21S01",               // ER_WRONG_VALUE_COUNT_ON_ROW
                1146 | 1109 => b"42S02",        // ER_NO_SUCH_TABLE, ER_UNKNOWN_TABLE
                // Stored routines: ER_SP_ALREADY_EXISTS, ER_SP_LILABEL_MISMATCH,
                // ER_SP_LABEL_REDEFINE, ER_SP_LABEL_MISMATCH, ER_SP_BADRETURN,
                // ER_SP_WRONG_NO_OF_ARGS, ER_SP_COND_MISMATCH,
                // ER_SP_CURSOR_MISMATCH, ER_SP_DUP_PARAM .. ER_SP_DUP_CURS,
                // ER_SP_VARCOND_AFTER_CURSHNDLR, ER_SP_CURSOR_AFTER_HANDLER,
                // ER_SP_BAD_SQLSTATE, ER_SP_DUP_HANDLER, ER_SP_NOT_VAR_ARG.
                1304
                | 1308..=1310
                | 1313
                | 1318
                | 1319
                | 1324
                | 1330..=1333
                | 1337
                | 1338
                | 1407
                | 1413
                | 1414 => b"42000",
                1314 => b"0A000",        // ER_SP_BADSTATEMENT
                1303 => b"2F003",        // ER_SP_NO_RECURSIVE_CREATE
                1325 | 1326 => b"24000", // ER_SP_CURSOR_ALREADY_OPEN, _NOT_OPEN
                1329 => b"02000",        // ER_SP_FETCH_NO_DATA
                _ => b"HY000",
            },
            _ => b"HY000",
        }
    }
}

#[cfg(test)]
mod error_code_tests {
    use super::{CatalogError, DuplicateError, Error};

    /// The kind-to-code mapping is the wire contract clients branch on: an ORM
    /// reports 1146 and 1054 very differently, and a migration tool may treat
    /// 1050 as success. These pairs are the same ones the previous
    /// message-prefix matcher produced, so this pins the refactor as
    /// behaviour-preserving as well as pinning the codes.
    #[test]
    fn catalog_kinds_map_to_the_code_clients_branch_on() {
        let of = |kind| Error::Catalog(kind, "message text is irrelevant".into());
        for (kind, code, state) in [
            (CatalogError::Missing, 1146u16, b"42S02"),
            (CatalogError::Exists, 1050, b"42S01"),
            (CatalogError::UnknownColumn, 1054, b"42S22"),
            (CatalogError::IndexExists, 1061, b"42000"),
            (CatalogError::UnknownIndex, 1176, b"42000"),
        ] {
            assert_eq!(of(kind).mysql_code(), code, "{kind:?}");
            assert_eq!(of(kind).sqlstate(), state, "{kind:?}");
        }
    }

    /// Rewording an error must not change the code a client sees. That was the
    /// whole failure mode of deriving it from the message.
    #[test]
    fn the_code_does_not_depend_on_the_message() {
        for message in [
            "",
            "no such table: t",
            "already exists",
            "unknown column: g",
        ] {
            let error = Error::Catalog(CatalogError::Exists, message.into());
            assert_eq!(error.mysql_code(), 1050, "{message:?}");
            assert_eq!(error.sqlstate(), b"42S01", "{message:?}");
        }
        for message in ["duplicate column name 'a'", "anything at all"] {
            let error = Error::Duplicate(DuplicateError::Entry, message.into());
            assert_eq!(error.mysql_code(), 1062, "{message:?}");
        }
    }

    #[test]
    fn duplicate_kinds_separate_data_from_schema_mistakes() {
        let entry = Error::Duplicate(DuplicateError::Entry, "key 'PRIMARY'".into());
        assert_eq!(entry.mysql_code(), 1062);
        // MySQL's class for every integrity-constraint violation, which PDO
        // turns into "Integrity constraint violation".
        assert_eq!(entry.sqlstate(), b"23000");
        let column = Error::Duplicate(DuplicateError::ColumnName, "'a'".into());
        assert_eq!(column.mysql_code(), 1060);
        assert_eq!(column.sqlstate(), b"42S21");
    }

    #[test]
    fn data_too_long_uses_mysqls_string_truncation_error() {
        let error = Error::DataTooLong("Data too long for column 'name' at row 1".into());
        assert_eq!(error.mysql_code(), 1406);
        assert_eq!(error.sqlstate(), b"22001");
    }
}
