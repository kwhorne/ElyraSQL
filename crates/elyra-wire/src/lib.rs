// Copyright 2021 Datafuse Labs.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

// Note to developers: you can find decent overviews of the protocol at
//
//   https://github.com/cwarden/mysql-proxy/blob/master/doc/protocol.rst
//
// and
//
//   https://mariadb.com/kb/en/library/clientserver-protocol/
//
// Wireshark also does a pretty good job at parsing the MySQL protocol.

// Vendored fork: keep upstream style as-is; we clean incrementally as we extend.
#![allow(clippy::legacy_numeric_constants)]
#![allow(clippy::doc_overindented_list_items)]

extern crate mysql_common as myc;

use std::collections::HashMap;
use std::io;
use std::io::Write;
use std::iter;

use async_trait::async_trait;
use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
#[cfg(feature = "tls")]
use tokio_rustls::rustls::ServerConfig;

pub use crate::myc::constants::{CapabilityFlags, ColumnFlags, ColumnType, StatusFlags};
#[cfg(feature = "tls")]
pub use crate::tls::{plain_run_with_options, secure_run_with_options};

mod commands;
mod errorcodes;
mod packet_reader;
mod packet_writer;
mod params;
mod resultset;
#[cfg(feature = "tls")]
mod tls;
mod value;
mod writers;

/// Exercise network-facing protocol parsers with arbitrary input.
///
/// This is intentionally a no-result API: fuzzers assert that malformed input
/// is rejected without panicking or performing unbounded allocation.
#[doc(hidden)]
pub fn fuzz_parse_protocol(input: &[u8]) {
    let _ = commands::client_handshake(input, false);
    let _ = commands::client_handshake(input, true);
    let _ = commands::parse(input);
    let _ = packet_reader::onepacket(input);
    let _ = packet_reader::packet(input);
}

// max payload size 2^(24-1)
pub const U24_MAX: usize = 16_777_215;

/// Collation id for `utf8mb4_0900_ai_ci`, what MySQL 8 advertises on character
/// result columns.
pub const UTF8MB4_0900_AI_CI: u16 = 255;

/// Collation id for `binary`, advertised on every non-character column.
pub const BINARY_COLLATION: u16 = 63;

/// Meta-information abot a single column, used either to describe a prepared statement parameter
/// or an output column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    /// This column's associated table.
    ///
    /// Note that this is *technically* the table's alias.
    pub table: String,
    /// This column's name.
    ///
    /// Note that this is *technically* the column's alias.
    pub column: String,
    /// This column's type>
    pub coltype: ColumnType,
    /// Any flags associated with this column.
    ///
    /// Of particular interest are `ColumnFlags::UNSIGNED_FLAG` and `ColumnFlags::NOT_NULL_FLAG`.
    pub colflags: ColumnFlags,
    /// Maximum display width for this result column.
    pub column_length: u32,
    /// Collation id advertised for this column. Character columns use
    /// `UTF8MB4_0900_AI_CI`; everything else uses `BINARY_COLLATION`, which is
    /// what MySQL does and what clients divide `column_length` by to recover a
    /// character count.
    pub charset: u16,
    /// Decimal scale advertised by this result column.
    pub decimals: u8,
}

/// QueryStatusInfo represents the status of a query.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OkResponse {
    /// header
    pub header: u8,
    /// affected rows in update/insert
    pub affected_rows: u64,
    /// insert_id in update/insert
    pub last_insert_id: u64,
    /// StatusFlags associated with this query
    pub status_flags: StatusFlags,
    /// Warnings
    pub warnings: u16,
    /// Extra infomation
    pub info: String,
    /// session state change information
    pub session_state_info: String,
}

pub use crate::errorcodes::ErrorKind;

/// What an ERR packet names its error by: a code and an SQLSTATE. One of
/// MySQL's own errors ([`ErrorKind`]) has both; `SIGNAL` raises any code with
/// any SQLSTATE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorCode {
    pub code: u16,
    pub sqlstate: [u8; 5],
}

impl From<ErrorKind> for ErrorCode {
    fn from(kind: ErrorKind) -> Self {
        ErrorCode {
            code: kind as u16,
            sqlstate: *kind.sqlstate(),
        }
    }
}
pub use crate::params::{ParamParser, ParamValue, Params};
pub use crate::resultset::{InitWriter, QueryResultWriter, RowWriter, StatementMetaWriter};
pub use crate::value::{decode::to_naive_datetime, ToMysqlValue, Value, ValueInner};
use crate::{commands::ClientHandshake, packet_reader::PacketReader, packet_writer::PacketWriter};

/// Refuse a connection *before* the handshake by writing a single MySQL ERR
/// packet, then flushing.
///
/// This is how MySQL reports a connection it will not serve at all (notably
/// `ER_CON_COUNT_ERROR`, "Too many connections"): instead of the usual initial
/// handshake, the very first packet the client receives is the error, with
/// sequence id 0. Clients recognise it and report the real reason rather than a
/// bare connection reset.
pub async fn write_initial_error<W: AsyncWrite + Unpin>(
    stream: W,
    kind: ErrorKind,
    msg: &[u8],
) -> io::Result<()> {
    let mut w = PacketWriter::new(stream);
    writers::write_err(kind, msg, &mut w).await?;
    w.flush_all().await
}

const SCRAMBLE_SIZE: usize = 20;
const MYSQL_NATIVE_PASSWORD: &str = "mysql_native_password";
const CACHING_SHA2_PASSWORD: &str = "caching_sha2_password";

#[async_trait]
/// Implementors of this async-trait can be used to drive a MySQL-compatible database backend.
pub trait AsyncMysqlShim<W: Send> {
    /// The error type produced by operations on this shim.
    ///
    /// Must implement `From<io::Error>` so that transport-level errors can be lifted.
    type Error: From<io::Error>;

    /// Server version
    fn version(&self) -> String {
        // 5.1.10 because that's what Ruby's ActiveRecord requires
        "5.1.10-alpha-msql-proxy".to_string()
    }

    /// The client's host as a refused login (1045) names it, MySQL's
    /// `'u'@'host'`: `localhost` for a loopback client. `None` names the
    /// user alone.
    fn login_host(&self) -> Option<String> {
        None
    }

    /// Connection id
    fn connect_id(&self) -> u32 {
        u32::from_le_bytes([0x08, 0x00, 0x00, 0x00])
    }

    /// get auth plugin
    fn default_auth_plugin(&self) -> &str {
        MYSQL_NATIVE_PASSWORD
    }

    /// get auth plugin
    async fn auth_plugin_for_username(&self, _user: &[u8]) -> &str {
        MYSQL_NATIVE_PASSWORD
    }

    /// Default salt(scramble) for auth plugin
    fn salt(&self) -> [u8; SCRAMBLE_SIZE] {
        let bs = ";X,po_k}>o6^Wz!/kM}N".as_bytes();
        let mut scramble: [u8; SCRAMBLE_SIZE] = [0; SCRAMBLE_SIZE];
        for i in 0..SCRAMBLE_SIZE {
            scramble[i] = bs[i];
            if scramble[i] == b'\0' || scramble[i] == b'$' {
                scramble[i] += 1;
            }
        }
        scramble
    }

    /// authenticate method for the specified plugin
    async fn authenticate(
        &self,
        _auth_plugin: &str,
        _username: &[u8],
        _salt: &[u8],
        _auth_data: &[u8],
    ) -> bool {
        true
    }

    /// Last chance to refuse a session *after* the credentials checked out but
    /// before the connection is acknowledged.
    ///
    /// Returning `Some((kind, message))` sends that error instead of the OK packet
    /// and ends the connection. This exists because some admission decisions can
    /// only be made once the account is known — notably a connection slot reserved
    /// for administrators, which MySQL also grants only after authentication.
    /// Reporting the real reason (e.g. "too many connections") matters: refusing
    /// during authentication instead would mislead the client into thinking the
    /// credentials were wrong.
    async fn post_auth_check(&self, _username: &[u8]) -> Option<(ErrorKind, String)> {
        None
    }

    /// The error for a refused authentication, when it is not MySQL's plain
    /// 1045: a locked account whose password was right is 3118, as in MySQL.
    /// Asked only after the authentication failed; it never lets a client in.
    async fn login_refusal(&self, _username: &[u8]) -> Option<(ErrorKind, String)> {
        None
    }

    /// `caching_sha2_password`: whether this account needs a password, so the
    /// full-authentication exchange must run (false for open mode / no-password
    /// accounts, which succeed immediately).
    async fn caching_sha2_requires_password(&self, _username: &[u8]) -> bool {
        true
    }

    /// `caching_sha2_password`: whether any password is accepted (a server
    /// without accounts). Otherwise a password sent for an account that has
    /// none is refused, as in MySQL.
    fn caching_sha2_open(&self) -> bool {
        false
    }

    /// `caching_sha2_password`: verify a cleartext password (obtained over TLS,
    /// or decrypted from the RSA exchange on a plaintext connection).
    async fn caching_sha2_verify(&self, _username: &[u8], _password: &[u8]) -> bool {
        false
    }

    /// `caching_sha2_password`: PEM of the RSA public key clients use to encrypt
    /// the password on a non-TLS connection.
    fn caching_sha2_public_key(&self) -> Vec<u8> {
        Vec::new()
    }

    /// `caching_sha2_password`: RSA-decrypt a full-auth ciphertext, yielding
    /// `password XOR nonce` (the caller un-XORs with the scramble).
    fn caching_sha2_decrypt(&self, _ciphertext: &[u8]) -> Option<Vec<u8>> {
        None
    }

    /// Called when the client issues a request to prepare `query` for later execution.
    ///
    /// The provided [`StatementMetaWriter`](struct.StatementMetaWriter.html) should be used to
    /// notify the client of the statement id assigned to the prepared statement, as well as to
    /// give metadata about the types of parameters and returned columns.
    async fn on_prepare<'a>(
        &'a mut self,
        query: &'a str,
        info: StatementMetaWriter<'a, W>,
    ) -> Result<(), Self::Error>;

    /// Called when the client executes a previously prepared statement.
    ///
    /// Any parameters included with the client's command is given in `params`.
    /// A response to the query should be given using the provided
    /// [`QueryResultWriter`](struct.QueryResultWriter.html).
    async fn on_execute<'a>(
        &'a mut self,
        id: u32,
        params: ParamParser<'a>,
        results: QueryResultWriter<'a, W>,
    ) -> Result<(), Self::Error>;

    /// Called when the client wishes to deallocate resources associated with a previously prepared
    /// statement.
    async fn on_close<'a>(&'a mut self, stmt: u32)
    where
        W: 'async_trait;

    /// `COM_RESET_CONNECTION` (`change_user` false), or the start of a
    /// `COM_CHANGE_USER` before its authentication (true): drop the session's
    /// state -- transaction, locks, variables, prepared statements -- as a new
    /// connection has none. A reset keeps the user and the database; a change
    /// of user keeps neither (the authentication that follows sets the user).
    async fn on_reset<'a>(&'a mut self, _change_user: bool)
    where
        W: 'async_trait,
    {
    }

    /// The session's server status flags -- `SERVER_STATUS_IN_TRANS` while a
    /// transaction is open, `SERVER_STATUS_AUTOCOMMIT` as autocommit is set --
    /// for an OK packet the protocol layer writes itself: for `COM_PING`,
    /// `COM_INIT_DB`, `COM_RESET_CONNECTION` and the end of authentication.
    /// MySQL sends the real flags there as in any other OK packet, and a
    /// client may ping only to read them.
    fn status_flags(&self) -> StatusFlags {
        StatusFlags::empty()
    }

    /// `COM_SET_OPTION`: the client turns multi-statements on (`true`,
    /// `MYSQL_OPTION_MULTI_STATEMENTS_ON`) or off. A text of several
    /// statements is refused while they are off, as in MySQL.
    async fn on_set_option<'a>(&'a mut self, _multi_statements: bool)
    where
        W: 'async_trait,
    {
    }

    /// `COM_STATISTICS`: MySQL's one line of server status, as `mysqladmin
    /// status` prints it.
    fn statistics(&self) -> String {
        "Uptime: 0  Threads: 0  Questions: 0  Slow queries: 0  Opens: 0  \
         Flush tables: 0  Open tables: 0  Queries per second avg: 0.000"
            .to_string()
    }

    /// `COM_DEBUG`: whether the user may ask for it -- MySQL's `SUPER`.
    /// Asynchronous, so an implementor can look the account's privileges up
    /// when the command arrives.
    async fn may_debug(&self) -> bool {
        true
    }

    /// Called when the client issues a query for immediate execution.
    ///
    /// Results should be returned using the given
    /// [`QueryResultWriter`](struct.QueryResultWriter.html).
    async fn on_query<'a>(
        &'a mut self,
        query: &'a str,
        results: QueryResultWriter<'a, W>,
    ) -> Result<(), Self::Error>;

    /// Called for a query whose text is not UTF-8. The default ends the
    /// connection, as every such query used to.
    async fn on_query_bytes<'a>(
        &'a mut self,
        _query: &'a [u8],
        _results: QueryResultWriter<'a, W>,
    ) -> Result<(), Self::Error> {
        Err(io::Error::new(io::ErrorKind::InvalidData, "query text is not valid UTF-8").into())
    }

    /// Called when client switches database.
    async fn on_init<'a>(
        &'a mut self,
        _: &'a str,
        _: InitWriter<'a, W>,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// The options which passed to AsyncMysqlIntermediary struct
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IntermediaryOptions {
    /// process use statement on the on_query handler
    pub process_use_statement_on_query: bool,
    /// reject connection if dbname not provided
    pub reject_connection_on_dbname_absence: bool,
}

/// Budget for one client-facing payload, mirroring MySQL's `max_allowed_packet`
/// (same default, 64 MiB). Used here to bound parameter data streamed with
/// `COM_STMT_SEND_LONG_DATA`. Configurable via `ELYRASQL_MAX_ALLOWED_PACKET`.
pub(crate) fn max_allowed_packet() -> usize {
    use std::sync::OnceLock;
    static CACHE: OnceLock<usize> = OnceLock::new();
    *CACHE.get_or_init(|| {
        std::env::var("ELYRASQL_MAX_ALLOWED_PACKET")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n >= 1024)
            .unwrap_or(64 << 20)
    })
}

#[derive(Debug, Default)]
struct StatementData {
    long_data: HashMap<u16, Vec<u8>>,
    bound_types: Vec<(myc::constants::ColumnType, bool)>,
    params: u16,
    /// Bytes currently buffered across all `long_data` parameters.
    long_data_bytes: usize,
    /// Set once streamed parameter data passed the budget. `COM_STMT_SEND_LONG_DATA`
    /// has no reply, so the failure is reported at execute time instead (as MySQL
    /// does), and nothing further is buffered for this statement.
    long_data_overflow: bool,
}

impl StatementData {
    /// Buffer one `COM_STMT_SEND_LONG_DATA` chunk, enforcing `limit` across all
    /// parameters of this statement.
    ///
    /// Once the budget is passed the already-buffered data is released
    /// immediately (rather than held until the client happens to execute) and
    /// every later chunk is discarded. The command has no reply, so the caller
    /// reports the failure at execute time.
    fn push_long_data(&mut self, param: u16, data: &[u8], limit: usize) {
        if self.long_data_overflow {
            return;
        }
        if self.long_data_bytes.saturating_add(data.len()) > limit {
            self.long_data_overflow = true;
            self.long_data = HashMap::new();
            self.long_data_bytes = 0;
            return;
        }
        self.long_data_bytes += data.len();
        self.long_data.entry(param).or_default().extend(data);
    }

    /// Drop any buffered parameter data and clear the overflow flag, so the
    /// statement can be reused. Called after every execute, successful or not.
    fn reset_long_data(&mut self) {
        self.long_data.clear();
        self.long_data_bytes = 0;
        self.long_data_overflow = false;
    }
}

const AUTH_PLUGIN_DATA_PART_1_LENGTH: usize = 8;

/// A server that speaks the MySQL/MariaDB protocol, and can delegate client commands to a backend
/// that implements [`AsyncMysqlShim`](trait.AsyncMysqlShim.html).
pub struct AsyncMysqlIntermediary<B, S: AsyncRead + Unpin, W> {
    pub(crate) client_capabilities: CapabilityFlags,
    process_use_statement_on_query: bool,
    reject_connection_on_dbname_absence: bool,
    shim: B,
    reader: packet_reader::PacketReader<S>,
    writer: packet_writer::PacketWriter<W>,
}

/// Whether to ask the client to answer again with the account's plugin (an
/// Auth Switch Request). MySQL asks whenever the client answered with another
/// plugin. It was asked only when the client sent no answer, so a client
/// whose own plugin differs -- most often in a `COM_CHANGE_USER` -- had its
/// answer checked as the wrong plugin's, and was refused. A client that names
/// no plugin answered with `mysql_native_password`'s and cannot be asked.
fn needs_auth_switch(expected: &str, client_plugin: &[u8], no_answer: bool) -> bool {
    !expected.is_empty()
        && client_plugin != expected.as_bytes()
        && (no_answer || !client_plugin.is_empty())
}

/// MySQL's text for a refused login (1045).
fn access_denied(username: &[u8], host: Option<String>, with_password: bool) -> String {
    let host = host.map(|h| format!("@'{h}'")).unwrap_or_default();
    format!(
        "Access denied for user '{}'{host} (using password: {})",
        String::from_utf8_lossy(username),
        if with_password { "YES" } else { "NO" }
    )
}

impl<B, R, W> AsyncMysqlIntermediary<B, R, W>
where
    W: AsyncWrite + Send + Unpin,
    B: AsyncMysqlShim<W> + Send + Sync,
    R: AsyncRead + Send + Unpin,
{
    /// Create a new server over two one-way channels and process client commands until the client
    /// disconnects or an error occurs.
    pub async fn run_on(shim: B, stream: R, output_stream: W) -> Result<(), B::Error> {
        Self::run_with_options(shim, stream, output_stream, &Default::default()).await
    }

    /// Finish a `COM_CHANGE_USER` whose session the shim has reset:
    /// authenticate the new user as the handshake does (with the
    /// connection's scramble, the one the client answered), then make its
    /// database current. A failed authentication ends the connection, as the
    /// session it had is gone.
    async fn change_user(
        &mut self,
        change: commands::ChangeUser,
        mut seq: u8,
    ) -> Result<(), B::Error> {
        let scramble = self.shim.salt();
        let authenticated = self
            .authenticate_client(
                &change.username,
                &change.auth_plugin,
                change.auth_response,
                &scramble,
                &mut seq,
            )
            .await?;
        if !authenticated {
            let (kind, msg) = match self.shim.login_refusal(&change.username).await {
                Some(refusal) => refusal,
                None => (
                    ErrorKind::ER_ACCESS_DENIED_ERROR,
                    access_denied(&change.username, self.shim.login_host(), true),
                ),
            };
            writers::write_err(kind, msg.as_bytes(), &mut self.writer).await?;
            self.writer.flush_all().await?;
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, msg).into());
        }
        if let Some((kind, msg)) = self.shim.post_auth_check(&change.username).await {
            writers::write_err(kind, msg.as_bytes(), &mut self.writer).await?;
            self.writer.flush_all().await?;
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, msg).into());
        }
        match change.db.as_deref().map(std::str::from_utf8) {
            Some(Ok(db)) => {
                let w = InitWriter {
                    client_capabilities: self.client_capabilities,
                    status_flags: self.shim.status_flags(),
                    writer: &mut self.writer,
                };
                self.shim.on_init(db, w).await?;
            }
            _ => {
                writers::write_ok_packet(
                    &mut self.writer,
                    self.client_capabilities,
                    OkResponse {
                        status_flags: self.shim.status_flags(),
                        ..Default::default()
                    },
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Authenticate `username` with what the client sent -- in the handshake,
    /// or in a `COM_CHANGE_USER` -- as the account's plugin requires: when the
    /// client used another plugin and sent no response, switch it to the
    /// account's (an Auth Switch Request with `scramble`), then verify.
    /// Leaves the writer positioned for the OK or error that follows.
    async fn authenticate_client(
        &mut self,
        username: &[u8],
        client_plugin: &[u8],
        mut auth_response: Vec<u8>,
        scramble: &[u8; SCRAMBLE_SIZE],
        seq: &mut u8,
    ) -> Result<bool, B::Error> {
        let auth_plugin_expect = self
            .shim
            .auth_plugin_for_username(username)
            .await
            .to_string();

        // auth switch
        if needs_auth_switch(&auth_plugin_expect, client_plugin, auth_response.is_empty()) {
            self.writer.set_seq(*seq + 1);
            self.writer.write_all(&[0xfe])?;
            self.writer.write_all(auth_plugin_expect.as_bytes())?;
            self.writer.write_all(&[0x00])?;
            self.writer.write_all(scramble)?;
            self.writer.write_all(&[0x00])?;

            self.writer.end_packet().await?;
            self.writer.flush_all().await?;

            let (rseq, auth_response_data) = self.reader.next_async().await?.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "peer terminated connection",
                )
            })?;
            *seq = rseq;
            auth_response = auth_response_data.to_vec();
        }

        self.writer.set_seq(*seq + 1);

        let is_secure = self
            .client_capabilities
            .contains(CapabilityFlags::CLIENT_SSL);
        Ok(if auth_plugin_expect == CACHING_SHA2_PASSWORD {
            self.caching_sha2_auth(username, scramble, &auth_response, is_secure, seq)
                .await?
        } else {
            self.shim
                .authenticate(&auth_plugin_expect, username, scramble, &auth_response)
                .await
        })
    }

    /// Drive the `caching_sha2_password` authentication exchange. We keep no
    /// SHA-256 password cache, so we always run *full* authentication, obtaining
    /// the cleartext password over TLS or via the RSA exchange on a plaintext
    /// connection, then verifying it through the shim. Empty-password / open
    /// accounts short-circuit to fast success. Leaves the writer positioned for
    /// the following OK/init packet.
    async fn caching_sha2_auth(
        &mut self,
        username: &[u8],
        scramble: &[u8],
        initial: &[u8],
        is_secure: bool,
        seq: &mut u8,
    ) -> Result<bool, B::Error> {
        let aborted = || {
            io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "peer terminated connection",
            )
        };

        // An empty password is sent as nothing, or as one NUL (as MySQL reads it).
        let no_password = initial.is_empty() || initial == [0];
        let requires = self.shim.caching_sha2_requires_password(username).await;
        // No password required (open mode / empty-password account).
        if no_password || !requires {
            // A password sent for an account that has none is wrong, as in
            // MySQL. It used to be let in: any password opened such an account.
            if !no_password && !self.shim.caching_sha2_open() {
                return Ok(false);
            }
            // No password: skip fast_auth_success and let the caller send OK
            // directly (the writer is already positioned at seq+1). Only the
            // verification lets the client in: `requires` was read before
            // it, and the account may have got a password, or gone, since.
            // It used to count as success on its own (`|| !requires`), and
            // such a login ran with no account at all, which reads everything.
            return Ok(self.shim.caching_sha2_verify(username, b"").await);
        }

        // Request full authentication.
        self.writer.set_seq(*seq + 1);
        self.writer.write_all(&[0x01, 0x04])?; // AuthMoreData: perform_full_authentication
        self.writer.end_packet().await?;
        self.writer.flush_all().await?;

        let (rseq, data) = self.reader.next_async().await?.ok_or_else(aborted)?;
        *seq = rseq;
        let data = data.to_vec();

        let strip_nul = |b: &[u8]| -> Vec<u8> {
            let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
            b[..end].to_vec()
        };
        let unxor = |enc: Vec<u8>| -> Vec<u8> {
            if scramble.is_empty() {
                return enc;
            }
            enc.iter()
                .enumerate()
                .map(|(i, b)| b ^ scramble[i % scramble.len()])
                .collect()
        };

        let cleartext: Vec<u8> = if is_secure {
            // Over TLS the client sends the cleartext password (null-terminated).
            strip_nul(&data)
        } else if data == [0x02] {
            // Plaintext: client requested the RSA public key.
            let pem = self.shim.caching_sha2_public_key();
            self.writer.set_seq(*seq + 1);
            self.writer.write_all(&[0x01])?; // AuthMoreData
            self.writer.write_all(&pem)?;
            self.writer.end_packet().await?;
            self.writer.flush_all().await?;
            let (rseq, enc) = self.reader.next_async().await?.ok_or_else(aborted)?;
            *seq = rseq;
            match self.shim.caching_sha2_decrypt(&enc) {
                Some(xored) => strip_nul(&unxor(xored)),
                None => return Ok(false),
            }
        } else {
            // Client encrypted with a cached public key (no request first).
            match self.shim.caching_sha2_decrypt(&data) {
                Some(xored) => strip_nul(&unxor(xored)),
                None => return Ok(false),
            }
        };

        let ok = self.shim.caching_sha2_verify(username, &cleartext).await;
        self.writer.set_seq(*seq + 1);
        Ok(ok)
    }

    /// Create a new server over two one-way channels and process client commands until the client
    /// disconnects or an error occurs, with config options.
    pub async fn run_with_options(
        mut shim: B,
        input_stream: R,
        mut output_stream: W,
        opts: &IntermediaryOptions,
    ) -> Result<(), B::Error> {
        let process_use_statement_on_query = opts.process_use_statement_on_query;
        let reject_connection_on_dbname_absence = opts.reject_connection_on_dbname_absence;
        let (_, (handshake, seq, client_capabilities, input_stream)) =
            AsyncMysqlIntermediary::init_before_ssl(
                &mut shim,
                input_stream,
                &mut output_stream,
                #[cfg(feature = "tls")]
                &None,
            )
            .await?;

        let reader = PacketReader::new(input_stream);
        let writer = PacketWriter::new(output_stream);

        let mut mi = AsyncMysqlIntermediary {
            client_capabilities,
            process_use_statement_on_query,
            reject_connection_on_dbname_absence,
            shim,
            reader,
            writer,
        };
        mi.init_after_ssl(handshake, seq).await?;
        mi.run().await
    }

    pub async fn init_before_ssl(
        shim: &mut B,
        input_stream: R,
        output_stream: &mut W,
        #[cfg(feature = "tls")] tls_conf: &Option<std::sync::Arc<ServerConfig>>,
    ) -> Result<
        (
            bool,
            (ClientHandshake, u8, CapabilityFlags, PacketReader<R>),
        ),
        B::Error,
    > {
        let mut reader = PacketReader::new(input_stream);
        let mut writer = PacketWriter::new(output_stream);
        // https://dev.mysql.com/doc/internals/en/connection-phase-packets.html#packet-Protocol::HandshakeV10
        writer.write_all(&[10])?; // protocol 10

        writer.write_all(shim.version().as_bytes())?;
        writer.write_all(&[0x00])?;

        // connection_id (4 bytes)
        writer.write_all(&shim.connect_id().to_le_bytes())?;

        let server_capabilities = CapabilityFlags::CLIENT_PROTOCOL_41
            | CapabilityFlags::CLIENT_SECURE_CONNECTION
            | CapabilityFlags::CLIENT_PLUGIN_AUTH
            | CapabilityFlags::CLIENT_PLUGIN_AUTH_LENENC_CLIENT_DATA
            | CapabilityFlags::CLIENT_CONNECT_WITH_DB
            | CapabilityFlags::CLIENT_DEPRECATE_EOF
            // A CALL answers with one result set per SELECT in the procedure,
            // over the text and the binary protocol, as MySQL's does. A client
            // only asks for what the server offers.
            | CapabilityFlags::CLIENT_MULTI_RESULTS
            | CapabilityFlags::CLIENT_PS_MULTI_RESULTS
            // Several statements in one query, for a client that asks, as
            // MySQL offers it. A client that masks its flags with the
            // server's (mysql_async does) would otherwise never ask, and be
            // refused every such query.
            | CapabilityFlags::CLIENT_MULTI_STATEMENTS
            // An UPDATE counts the rows it matched rather than changed, for a
            // client that asks: Django, Rails' mysql2 and Connector/J do.
            // Clients that mask their flags with the server's would not ask
            // if it were not offered.
            | CapabilityFlags::CLIENT_FOUND_ROWS;

        #[cfg(feature = "tls")]
        let server_capabilities = if tls_conf.is_some() {
            server_capabilities | CapabilityFlags::CLIENT_SSL
        } else {
            server_capabilities
        };

        let server_capabilities_vec = server_capabilities.bits().to_le_bytes();
        let default_auth_plugin = shim.default_auth_plugin();
        let scramble = shim.salt();

        writer.write_all(&scramble[0..AUTH_PLUGIN_DATA_PART_1_LENGTH])?; // auth-plugin-data-part-1
        writer.write_all(&[0x00])?;

        writer.write_all(&server_capabilities_vec[..2])?; // The lower 2 bytes of the Capabilities Flags, 0x42
                                                          // self.writer.write_all(&[0x00, 0x42])?;
        writer.write_all(&[0x21])?; // UTF8_GENERAL_CI
                                    // status_flags: SERVER_STATUS_AUTOCOMMIT, as a new session has it.
        writer.write_all(&StatusFlags::SERVER_STATUS_AUTOCOMMIT.bits().to_le_bytes())?;
        writer.write_all(&server_capabilities_vec[2..4])?; // The upper 2 bytes of the Capabilities Flags

        if default_auth_plugin.is_empty() {
            // no plugins
            writer.write_all(&[0x00])?;
        } else {
            writer.write_all(&((scramble.len() + 1) as u8).to_le_bytes())?; // length of the combined auth_plugin_data(scramble), if auth_plugin_data_len is > 0
        }
        writer.write_all(&[0x00; 10][..])?; // 10 bytes filler

        // Part2 of the auth_plugin_data
        // $len=MAX(13, length of auth-plugin-data - 8)
        writer.write_all(&scramble[AUTH_PLUGIN_DATA_PART_1_LENGTH..])?; // 12 bytes
        writer.write_all(&[0x00])?;

        // Plugin name
        writer.write_all(default_auth_plugin.as_bytes())?;
        writer.write_all(&[0x00])?;
        writer.end_packet().await?;
        writer.flush_all().await?;

        let (seq, handshake) = reader.next_async().await?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "peer terminated connection",
            )
        })?;

        let handshake = commands::client_handshake(&handshake, false)
            .map_err(|e| match e {
                nom::Err::Incomplete(_) => io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "client sent incomplete handshake",
                ),
                nom::Err::Failure(nom_error) | nom::Err::Error(nom_error) => {
                    if let nom::error::ErrorKind::Eof = nom_error.code {
                        io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            format!(
                                "client did not complete handshake; got {:?}",
                                nom_error.input
                            ),
                        )
                    } else {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "bad client handshake; got {:?} ({:?})",
                                nom_error.input, nom_error.code
                            ),
                        )
                    }
                }
            })?
            .1;

        writer.set_seq(seq + 1);

        #[cfg(not(feature = "tls"))]
        if handshake.capabilities.contains(CapabilityFlags::CLIENT_SSL) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "client requested SSL despite us not advertising support for it",
            )
            .into());
        }

        #[cfg(feature = "tls")]
        if handshake.capabilities.contains(CapabilityFlags::CLIENT_SSL) {
            return Ok((true, (handshake, seq, server_capabilities, reader)));
        }

        Ok((false, (handshake, seq, server_capabilities, reader)))
    }

    pub async fn init_after_ssl(
        &mut self,
        #[cfg(feature = "tls")] mut handshake: ClientHandshake,
        #[cfg(not(feature = "tls"))] handshake: ClientHandshake,
        mut seq: u8,
    ) -> Result<(), B::Error> {
        #[cfg(feature = "tls")]
        if handshake.capabilities.contains(CapabilityFlags::CLIENT_SSL) {
            let (_seq, hs) = self.reader.next_async().await?.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "peer terminated connection",
                )
            })?;
            seq = _seq;

            handshake = commands::client_handshake(&hs, true)
                .map_err(|e| match e {
                    nom::Err::Incomplete(_) => io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "client sent incomplete handshake",
                    ),
                    nom::Err::Failure(nom_error) | nom::Err::Error(nom_error) => {
                        if let nom::error::ErrorKind::Eof = nom_error.code {
                            io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                format!(
                                    "client did not complete handshake; got {:?}",
                                    nom_error.input
                                ),
                            )
                        } else {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!(
                                    "bad client handshake; got {:?} ({:?})",
                                    nom_error.input, nom_error.code
                                ),
                            )
                        }
                    }
                })?
                .1;

            self.writer.set_seq(seq + 1);
        }

        let scramble = self.shim.salt();
        {
            if !handshake
                .capabilities
                .contains(CapabilityFlags::CLIENT_PROTOCOL_41)
            {
                let err = io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "Required capability: CLIENT_PROTOCOL_41, please upgrade your MySQL client version",
                );
                return Err(err.into());
            }

            self.client_capabilities = handshake.capabilities;
            // A handshake without a user name is never let in unauthenticated.
            let Some(username) = &handshake.username else {
                let msg = access_denied(b"", self.shim.login_host(), false);
                writers::write_err(
                    ErrorKind::ER_ACCESS_DENIED_ERROR,
                    msg.as_bytes(),
                    &mut self.writer,
                )
                .await?;
                self.writer.flush_all().await?;
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, msg).into());
            };
            {
                let authenticated = self
                    .authenticate_client(
                        username,
                        &handshake.auth_plugin,
                        handshake.auth_response.clone(),
                        &scramble,
                        &mut seq,
                    )
                    .await?;
                if !authenticated {
                    // MySQL's 1045. It was 1698, MySQL's error for an
                    // account that logs in without a password (`auth_socket`),
                    // which clients do not take for a wrong password.
                    let (kind, err_msg) = match self.shim.login_refusal(username).await {
                        Some(refusal) => refusal,
                        None => (
                            ErrorKind::ER_ACCESS_DENIED_ERROR,
                            access_denied(
                                username,
                                self.shim.login_host(),
                                !handshake.auth_response.is_empty(),
                            ),
                        ),
                    };
                    writers::write_err(kind, err_msg.as_bytes(), &mut self.writer).await?;
                    self.writer.flush_all().await?;
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, err_msg).into());
                }

                // The credentials are good, but the backend may still decline the
                // session now that it knows who is connecting (e.g. a connection
                // slot reserved for administrators).
                if let Some((kind, msg)) = self.shim.post_auth_check(username).await {
                    writers::write_err(kind, msg.as_bytes(), &mut self.writer).await?;
                    self.writer.flush_all().await?;
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, msg).into());
                }

                if let Some(Ok(db)) = handshake.db.as_ref().map(|x| std::str::from_utf8(x)) {
                    let w = InitWriter {
                        client_capabilities: self.client_capabilities,
                        status_flags: self.shim.status_flags(),
                        writer: &mut self.writer,
                    };
                    self.shim.on_init(db, w).await?;
                } else if self.reject_connection_on_dbname_absence {
                    writers::write_err(
                        ErrorKind::ER_DATABASE_NAME,
                        "database required on connection".as_bytes(),
                        &mut self.writer,
                    )
                    .await?;
                } else {
                    writers::write_ok_packet(
                        &mut self.writer,
                        self.client_capabilities,
                        OkResponse {
                            status_flags: self.shim.status_flags(),
                            ..Default::default()
                        },
                    )
                    .await?;
                }
            }

            self.writer.flush_all().await?;
        };

        Ok(())
    }

    async fn run(mut self) -> Result<(), B::Error> {
        use crate::commands::Command;

        let mut stmts: HashMap<u32, _> = HashMap::new();
        while let Some((seq, packet)) = self.reader.next_async().await? {
            self.writer.set_seq(seq + 1);
            let res = commands::parse(&packet);
            match res {
                Ok(cmd) => {
                    match cmd.1 {
                        Command::Query(q) => {
                            if q.starts_with(b"SELECT @@") || q.starts_with(b"select @@") {
                                let status = self.shim.status_flags();
                                let w = QueryResultWriter::new(
                                    &mut self.writer,
                                    false,
                                    self.client_capabilities,
                                );

                                let var = &q[b"SELECT @@".len()..];
                                let var_with_at = &q[b"SELECT ".len()..];
                                let cols = &[Column {
                                    table: String::new(),
                                    column: String::from_utf8_lossy(var_with_at).to_string(),
                                    coltype: myc::constants::ColumnType::MYSQL_TYPE_LONG,
                                    colflags: myc::constants::ColumnFlags::UNSIGNED_FLAG,
                                    column_length: 10,
                                    charset: crate::BINARY_COLLATION,
                                    decimals: 0,
                                }];

                                match var {
                                    b"max_allowed_packet" => {
                                        let mut w = w.start(cols).await?;
                                        w.write_row(iter::once(67108864u32)).await?;
                                        w.finish_with_status(status).await?;
                                    }
                                    _ => match ::std::str::from_utf8(q) {
                                        Ok(query) => self.shim.on_query(query, w).await?,
                                        Err(_) => self.shim.on_query_bytes(q, w).await?,
                                    },
                                }
                            } else if !self.process_use_statement_on_query
                                && (q.starts_with(b"USE ") || q.starts_with(b"use "))
                            {
                                let w = InitWriter {
                                    client_capabilities: self.client_capabilities,
                                    status_flags: self.shim.status_flags(),
                                    writer: &mut self.writer,
                                };
                                let schema = ::std::str::from_utf8(&q[b"USE ".len()..])
                                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                                let schema = schema.trim().trim_end_matches(';').trim_matches('`');
                                self.shim.on_init(schema, w).await?;
                            } else {
                                let w = QueryResultWriter::new(
                                    &mut self.writer,
                                    false,
                                    self.client_capabilities,
                                );
                                match ::std::str::from_utf8(q) {
                                    Ok(query) => self.shim.on_query(query, w).await?,
                                    // mysqldump writes BLOB values as raw bytes.
                                    Err(_) => self.shim.on_query_bytes(q, w).await?,
                                }
                            }
                        }
                        Command::Prepare(q) => {
                            let w = StatementMetaWriter {
                                writer: &mut self.writer,
                                stmts: &mut stmts,
                                client_capabilities: self.client_capabilities,
                            };

                            self.shim
                                .on_prepare(
                                    ::std::str::from_utf8(q).map_err(|e| {
                                        io::Error::new(io::ErrorKind::InvalidData, e)
                                    })?,
                                    w,
                                )
                                .await?;
                        }
                        Command::Execute { stmt, params } => {
                            // An id the client never prepared, or closed, is
                            // MySQL's 1243; it used to drop the connection.
                            let Some(state) = stmts.get_mut(&stmt) else {
                                writers::write_err(
                                    ErrorKind::ER_UNKNOWN_STMT_HANDLER,
                                    unknown_statement(stmt).as_bytes(),
                                    &mut self.writer,
                                )
                                .await?;
                                self.writer.flush_all().await?;
                                continue;
                            };
                            if state.long_data_overflow {
                                // Streamed parameter data went over
                                // `max_allowed_packet`. COM_STMT_SEND_LONG_DATA has
                                // no reply, so this is the first chance to tell the
                                // client -- which is also where MySQL reports it.
                                state.reset_long_data();
                                writers::write_err(
                                    ErrorKind::ER_NET_PACKET_TOO_LARGE,
                                    b"Got a packet bigger than 'max_allowed_packet' bytes",
                                    &mut self.writer,
                                )
                                .await?;
                            } else {
                                {
                                    let params = params::ParamParser::new(params, state);
                                    let w = QueryResultWriter::new(
                                        &mut self.writer,
                                        true,
                                        self.client_capabilities,
                                    );
                                    self.shim.on_execute(stmt, params, w).await?;
                                }
                                state.reset_long_data();
                            }
                        }
                        Command::SendLongData { stmt, param, data } => {
                            // No reply, as in MySQL: data for an unknown id is
                            // dropped. It used to drop the connection.
                            let Some(state) = stmts.get_mut(&stmt) else {
                                continue;
                            };
                            // Bound the accumulated parameter data. This command
                            // has no reply and the buffer is only cleared by an
                            // execute, so an unbounded stream that never executes
                            // would otherwise grow memory without limit.
                            state.push_long_data(param, data, max_allowed_packet());
                        }
                        Command::Close(stmt) => {
                            self.shim.on_close(stmt).await;
                            stmts.remove(&stmt);
                            // NOTE: spec dictates no response from server
                        }
                        Command::ListFields(_) => {
                            // mysql_list_fields (CommandByte::COM_FIELD_LIST / 0x04) has been deprecated in mysql 5.7
                            // and will be removed in a future version.
                            // The mysql command line tool issues one of these commands after switching databases with USE <DB>.
                            // Return a invalid column definitions lead to incorrect mariadb-client behaviour,
                            // see https://github.com/datafuselabs/databend/issues/4439
                            let ok_packet = OkResponse {
                                header: 0xfe,
                                status_flags: self.shim.status_flags(),
                                ..Default::default()
                            };
                            writers::write_ok_packet(
                                &mut self.writer,
                                self.client_capabilities,
                                ok_packet,
                            )
                            .await?;
                        }
                        Command::Init(schema) => {
                            let w = InitWriter {
                                client_capabilities: self.client_capabilities,
                                status_flags: self.shim.status_flags(),
                                writer: &mut self.writer,
                            };
                            self.shim
                                .on_init(
                                    ::std::str::from_utf8(schema).map_err(|e| {
                                        io::Error::new(io::ErrorKind::InvalidData, e)
                                    })?,
                                    w,
                                )
                                .await?;
                        }
                        Command::Ping => {
                            writers::write_ok_packet(
                                &mut self.writer,
                                self.client_capabilities,
                                OkResponse {
                                    status_flags: self.shim.status_flags(),
                                    ..Default::default()
                                },
                            )
                            .await?;
                        }
                        Command::Quit => {
                            break;
                        }
                        Command::ResetConnection => {
                            stmts.clear();
                            self.shim.on_reset(false).await;
                            writers::write_ok_packet(
                                &mut self.writer,
                                self.client_capabilities,
                                OkResponse {
                                    status_flags: self.shim.status_flags(),
                                    ..Default::default()
                                },
                            )
                            .await?;
                        }
                        Command::ChangeUser(payload) => {
                            let Some(change) =
                                commands::change_user(payload, self.client_capabilities)
                            else {
                                writers::write_err(
                                    ErrorKind::ER_MALFORMED_PACKET,
                                    b"Malformed COM_CHANGE_USER packet",
                                    &mut self.writer,
                                )
                                .await?;
                                self.writer.flush_all().await?;
                                continue;
                            };
                            stmts.clear();
                            self.shim.on_reset(true).await;
                            self.change_user(change, seq).await?;
                        }
                        Command::SetOption(payload) => {
                            // MySQL reads the option from the first two bytes and
                            // answers an EOF packet; a shorter payload is malformed
                            // and an option other than on (0) or off (1) unknown.
                            match payload.get(..2).map(|b| u16::from_le_bytes([b[0], b[1]])) {
                                Some(option @ (0 | 1)) => {
                                    self.shim.on_set_option(option == 0).await;
                                    writers::write_eof_reply(
                                        &mut self.writer,
                                        self.client_capabilities,
                                        self.shim.status_flags(),
                                    )
                                    .await?;
                                }
                                Some(_) => {
                                    writers::write_err(
                                        ErrorKind::ER_UNKNOWN_COM_ERROR,
                                        b"Unknown command",
                                        &mut self.writer,
                                    )
                                    .await?;
                                }
                                None => {
                                    writers::write_err(
                                        ErrorKind::ER_MALFORMED_PACKET,
                                        b"Malformed communication packet.",
                                        &mut self.writer,
                                    )
                                    .await?;
                                }
                            }
                        }
                        Command::StmtReset(payload) => {
                            // Drops the parameter data sent with
                            // COM_STMT_SEND_LONG_DATA, as MySQL's does.
                            match statement_id(payload, 4) {
                                None => {
                                    writers::write_err(
                                        ErrorKind::ER_MALFORMED_PACKET,
                                        b"Malformed communication packet.",
                                        &mut self.writer,
                                    )
                                    .await?;
                                }
                                Some(stmt) => match stmts.get_mut(&stmt) {
                                    Some(state) => {
                                        state.reset_long_data();
                                        writers::write_ok_packet(
                                            &mut self.writer,
                                            self.client_capabilities,
                                            OkResponse {
                                                status_flags: self.shim.status_flags(),
                                                ..Default::default()
                                            },
                                        )
                                        .await?;
                                    }
                                    None => {
                                        writers::write_err(
                                            ErrorKind::ER_UNKNOWN_STMT_HANDLER,
                                            unknown_statement(stmt).as_bytes(),
                                            &mut self.writer,
                                        )
                                        .await?;
                                    }
                                },
                            }
                        }
                        Command::StmtFetch(payload) => {
                            // No statement is executed with a cursor here, so a
                            // fetch finds none open: MySQL's 1421.
                            match statement_id(payload, 8) {
                                None => {
                                    writers::write_err(
                                        ErrorKind::ER_MALFORMED_PACKET,
                                        b"Malformed communication packet.",
                                        &mut self.writer,
                                    )
                                    .await?;
                                }
                                Some(stmt) if stmts.contains_key(&stmt) => {
                                    writers::write_err(
                                        ErrorKind::ER_STMT_HAS_NO_OPEN_CURSOR,
                                        format!("The statement ({stmt}) has no open cursor.")
                                            .as_bytes(),
                                        &mut self.writer,
                                    )
                                    .await?;
                                }
                                Some(stmt) => {
                                    writers::write_err(
                                        ErrorKind::ER_UNKNOWN_STMT_HANDLER,
                                        unknown_statement(stmt).as_bytes(),
                                        &mut self.writer,
                                    )
                                    .await?;
                                }
                            }
                        }
                        Command::Statistics => {
                            // A bare string, no packet header byte.
                            let line = self.shim.statistics();
                            self.writer.write_all(line.as_bytes())?;
                            self.writer.end_packet().await?;
                        }
                        Command::Debug => {
                            if self.shim.may_debug().await {
                                writers::write_eof_reply(
                                    &mut self.writer,
                                    self.client_capabilities,
                                    self.shim.status_flags(),
                                )
                                .await?;
                            } else {
                                writers::write_err(
                                    ErrorKind::ER_SPECIFIC_ACCESS_DENIED_ERROR,
                                    b"Access denied; you need (at least one of) the SUPER \
                                      privilege(s) for this operation",
                                    &mut self.writer,
                                )
                                .await?;
                            }
                        }
                    }
                    self.writer.flush_all().await?;
                }
                Err(_) => {
                    // A statement command too short for its fields is
                    // malformed, any other command unknown -- MySQL's 1835 and
                    // 1047, the connection kept. An unknown command used to get
                    // an OK packet, as though it had been carried out.
                    let malformed = packet.first().is_some_and(|&b| {
                        b == crate::myc::constants::Command::COM_STMT_EXECUTE as u8
                            || b == crate::myc::constants::Command::COM_STMT_SEND_LONG_DATA as u8
                            || b == crate::myc::constants::Command::COM_STMT_CLOSE as u8
                    });
                    if malformed {
                        writers::write_err(
                            ErrorKind::ER_MALFORMED_PACKET,
                            b"Malformed communication packet.",
                            &mut self.writer,
                        )
                        .await?;
                    } else {
                        writers::write_err(
                            ErrorKind::ER_UNKNOWN_COM_ERROR,
                            b"Unknown command",
                            &mut self.writer,
                        )
                        .await?;
                    }
                    self.writer.flush_all().await?;
                }
            }
        }
        Ok(())
    }
}

/// The statement id at the head of a statement command's payload, if the
/// payload holds the `min` bytes the command needs.
fn statement_id(payload: &[u8], min: usize) -> Option<u32> {
    (payload.len() >= min)
        .then(|| u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]))
}

/// MySQL's 1243 message for a statement id it does not know.
fn unknown_statement(stmt: u32) -> String {
    format!("Unknown prepared statement handler ({stmt}) given to mysql_stmt_precheck")
}

#[cfg(test)]
mod long_data_tests {
    use super::StatementData;

    #[test]
    fn buffers_parameter_data_within_budget() {
        let mut s = StatementData::default();
        s.push_long_data(0, b"hello ", 1024);
        s.push_long_data(0, b"world", 1024);
        s.push_long_data(1, b"second", 1024);
        assert!(!s.long_data_overflow);
        assert_eq!(s.long_data_bytes, 17);
        assert_eq!(s.long_data.get(&0).unwrap().as_slice(), b"hello world");
        assert_eq!(s.long_data.get(&1).unwrap().as_slice(), b"second");
    }

    // The budget spans all parameters of the statement, and passing it must free
    // the buffer immediately rather than hold it until the client executes.
    #[test]
    fn overflow_releases_the_buffer_and_latches() {
        let mut s = StatementData::default();
        s.push_long_data(0, &[b'x'; 600], 1000);
        assert!(!s.long_data_overflow);
        s.push_long_data(1, &[b'y'; 600], 1000);
        assert!(s.long_data_overflow, "combined size must exceed the budget");
        assert_eq!(s.long_data_bytes, 0, "buffer must be released at once");
        assert!(s.long_data.is_empty());
        // Later chunks are discarded rather than accumulating.
        s.push_long_data(0, &[b'z'; 10], 1000);
        assert!(s.long_data.is_empty());
        assert_eq!(s.long_data_bytes, 0);
        assert!(s.long_data_overflow);
    }

    // After an execute (which reports any overflow) the statement is reusable and
    // must not carry the previous payload or the error flag forward.
    #[test]
    fn reset_makes_the_statement_reusable() {
        let mut s = StatementData::default();
        s.push_long_data(0, &[b'x'; 2000], 1000);
        assert!(s.long_data_overflow);
        s.reset_long_data();
        assert!(!s.long_data_overflow);
        assert_eq!(s.long_data_bytes, 0);
        s.push_long_data(0, b"fresh", 1000);
        assert_eq!(s.long_data.get(&0).unwrap().as_slice(), b"fresh");
        assert_eq!(s.long_data_bytes, 5);
    }

    // A single chunk larger than the whole budget must not be buffered at all.
    #[test]
    fn oversized_single_chunk_is_rejected() {
        let mut s = StatementData::default();
        s.push_long_data(0, &[b'x'; 5000], 1000);
        assert!(s.long_data_overflow);
        assert!(s.long_data.is_empty());
        assert_eq!(s.long_data_bytes, 0);
    }
}

#[cfg(test)]
mod auth_switch_tests {
    use super::needs_auth_switch;

    /// A client that answered with another plugin is asked to answer again
    /// with the account's, whether or not it sent an answer, as in MySQL.
    #[test]
    fn a_client_with_another_plugin_is_switched() {
        let native = "mysql_native_password";
        let sha2 = "caching_sha2_password";
        assert!(needs_auth_switch(native, sha2.as_bytes(), false));
        assert!(needs_auth_switch(native, sha2.as_bytes(), true));
        assert!(needs_auth_switch(sha2, native.as_bytes(), false));
        assert!(!needs_auth_switch(sha2, sha2.as_bytes(), false));
        assert!(!needs_auth_switch(sha2, sha2.as_bytes(), true));
        // A client naming no plugin answered with mysql_native_password's.
        assert!(!needs_auth_switch(native, b"", false));
        assert!(needs_auth_switch(sha2, b"", true));
        assert!(!needs_auth_switch("", sha2.as_bytes(), true));
    }
}

#[cfg(test)]
mod login_tests {
    //! What a login gets when the shim's answers disagree. No MySQL value is
    //! involved: these pin that only a successful verification lets a client in.
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A `caching_sha2_password` shim whose account needed no password when
    /// asked (`requires` false) but whose verification then fails: the account
    /// got a password, or was dropped, between the two calls.
    struct Raced;

    #[async_trait]
    impl<W: AsyncWrite + Send + Unpin + 'static> AsyncMysqlShim<W> for Raced {
        type Error = io::Error;
        fn default_auth_plugin(&self) -> &str {
            CACHING_SHA2_PASSWORD
        }
        async fn auth_plugin_for_username(&self, _user: &[u8]) -> &str {
            CACHING_SHA2_PASSWORD
        }
        async fn caching_sha2_requires_password(&self, _username: &[u8]) -> bool {
            false
        }
        async fn caching_sha2_verify(&self, _username: &[u8], _password: &[u8]) -> bool {
            false
        }
        async fn on_prepare<'a>(
            &'a mut self,
            _query: &'a str,
            _info: StatementMetaWriter<'a, W>,
        ) -> io::Result<()> {
            Ok(())
        }
        async fn on_execute<'a>(
            &'a mut self,
            _id: u32,
            _params: ParamParser<'a>,
            _results: QueryResultWriter<'a, W>,
        ) -> io::Result<()> {
            Ok(())
        }
        async fn on_close<'a>(&'a mut self, _stmt: u32)
        where
            W: 'async_trait,
        {
        }
        async fn on_query<'a>(
            &'a mut self,
            _query: &'a str,
            results: QueryResultWriter<'a, W>,
        ) -> io::Result<()> {
            results.completed(OkResponse::default()).await
        }
    }

    async fn read_packet(r: &mut (impl AsyncReadExt + Unpin)) -> Vec<u8> {
        let mut head = [0u8; 4];
        r.read_exact(&mut head).await.unwrap();
        let len = u32::from_le_bytes([head[0], head[1], head[2], 0]) as usize;
        let mut payload = vec![0u8; len];
        r.read_exact(&mut payload).await.unwrap();
        payload
    }

    /// The handshake response of a client that logs in as `user` with
    /// `caching_sha2_password` and no password.
    fn handshake_response(user: &[u8]) -> Vec<u8> {
        let caps = CapabilityFlags::CLIENT_PROTOCOL_41
            | CapabilityFlags::CLIENT_SECURE_CONNECTION
            | CapabilityFlags::CLIENT_PLUGIN_AUTH
            | CapabilityFlags::CLIENT_LONG_PASSWORD;
        let mut p = Vec::new();
        p.extend_from_slice(&caps.bits().to_le_bytes());
        p.extend_from_slice(&16_777_216u32.to_le_bytes());
        p.push(255);
        p.extend_from_slice(&[0u8; 23]);
        p.extend_from_slice(user);
        p.push(0);
        p.push(0); // no auth response
        p.extend_from_slice(CACHING_SHA2_PASSWORD.as_bytes());
        p.push(0);
        let mut packet = (p.len() as u32).to_le_bytes()[..3].to_vec();
        packet.push(1);
        packet.extend(p);
        packet
    }

    /// A failed verification is a refused login, whatever `requires` said.
    /// It used to be let in, as no account: the session read every table.
    #[tokio::test]
    async fn a_login_whose_verification_fails_is_refused() {
        let (client, server) = tokio::io::duplex(1 << 16);
        let (sr, sw) = tokio::io::split(server);
        let task = tokio::spawn(AsyncMysqlIntermediary::run_on(Raced, sr, sw));
        let (mut cr, mut cw) = tokio::io::split(client);
        read_packet(&mut cr).await; // the server's handshake
        cw.write_all(&handshake_response(b"e")).await.unwrap();
        let answer = read_packet(&mut cr).await;
        assert_eq!(answer.first(), Some(&0xff), "{answer:?}");
        assert_eq!(u16::from_le_bytes([answer[1], answer[2]]), 1045);
        drop(cw);
        let _ = task.await;
    }
}
