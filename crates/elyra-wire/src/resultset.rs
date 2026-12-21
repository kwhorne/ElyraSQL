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

use std::borrow::{Borrow, Cow};
use std::collections::HashMap;
use std::io::{self, Write};

use byteorder::WriteBytesExt;
use mysql_common::constants::{CapabilityFlags, StatusFlags};
use tokio::io::AsyncWrite;

use crate::packet_writer::PacketWriter;
use crate::value::ToMysqlValue;
use crate::{writers, OkResponse};
use crate::{Column, ErrorCode, StatementData};

/// Convenience type for responding to a client `USE <db>` command.
pub struct InitWriter<'a, W> {
    pub(crate) client_capabilities: CapabilityFlags,
    /// The session's status flags, sent in the OK packet.
    pub(crate) status_flags: StatusFlags,
    pub(crate) writer: &'a mut PacketWriter<W>,
}

impl<'a, W: 'a + AsyncWrite + Unpin> InitWriter<'a, W> {
    /// Tell client that database context has been changed
    pub async fn ok(self) -> io::Result<()> {
        let ok = OkResponse {
            status_flags: self.status_flags,
            ..Default::default()
        };
        writers::write_ok_packet(self.writer, self.client_capabilities, ok).await
    }

    /// Tell client that there was a problem changing the database context.
    /// Although you can return any valid MySQL error code you probably want
    /// to keep it similar to the MySQL server and issue either a
    /// `ErrorKind::ER_BAD_DB_ERROR` or a `ErrorKind::ER_DBACCESS_DENIED_ERROR`.
    pub async fn error<E>(self, kind: impl Into<ErrorCode>, msg: &E) -> io::Result<()>
    where
        E: Borrow<[u8]> + ?Sized,
    {
        writers::write_err(kind, msg.borrow(), self.writer).await
    }
}

/// Convenience type for responding to a client `PREPARE` command.
///
/// This type should not be dropped without calling
/// [`reply`](struct.StatementMetaWriter.html#method.reply) or
/// [`error`](struct.StatementMetaWriter.html#method.error).
#[must_use]
pub struct StatementMetaWriter<'a, W> {
    pub(crate) writer: &'a mut PacketWriter<W>,
    pub(crate) stmts: &'a mut HashMap<u32, StatementData>,
    pub(crate) client_capabilities: CapabilityFlags,
}

impl<'a, W: AsyncWrite + Unpin + 'a> StatementMetaWriter<'a, W> {
    /// Reply to the client with the given meta-information.
    ///
    /// `id` is a statement identifier that the client should supply when it later wants to execute
    /// this statement. `params` is a set of [`Column`](struct.Column.html) descriptors for the
    /// parameters the client must provide when executing the prepared statement. `columns` is a
    /// second set of [`Column`](struct.Column.html) descriptors for the values that will be
    /// returned in each row then the statement is later executed.
    pub async fn reply<PI, CI>(self, id: u32, params: PI, columns: CI) -> io::Result<()>
    where
        PI: IntoIterator<Item = &'a Column>,
        CI: IntoIterator<Item = &'a Column>,
        <PI as IntoIterator>::IntoIter: ExactSizeIterator,
        <CI as IntoIterator>::IntoIter: ExactSizeIterator,
    {
        let params = params.into_iter();
        self.stmts.insert(
            id,
            StatementData {
                params: params.len() as u16,
                ..Default::default()
            },
        );
        writers::write_prepare_ok(id, params, columns, self.writer, self.client_capabilities).await
    }

    /// Reply to the client's `PREPARE` with an error.
    pub async fn error<E>(self, kind: impl Into<ErrorCode>, msg: &E) -> io::Result<()>
    where
        E: Borrow<[u8]> + ?Sized,
    {
        writers::write_err(kind, msg.borrow(), self.writer).await
    }
}

enum Finalizer {
    Ok(OkResponse),
    /// The status flags and the warning count.
    Eof(StatusFlags, u16),
}

fn add_status_flags(finalizer: &mut Finalizer, status_flags: StatusFlags) {
    match finalizer {
        Finalizer::Ok(response) => response.status_flags |= status_flags,
        Finalizer::Eof(response_flags, _) => *response_flags |= status_flags,
    }
}

/// Put the statement's warning count in the packet that ends its result set.
fn set_warnings(finalizer: &mut Finalizer, count: u16) {
    match finalizer {
        Finalizer::Ok(response) => response.warnings = count,
        Finalizer::Eof(_, warnings) => *warnings = count,
    }
}

/// Convenience type for providing query results to clients.
///
/// This type should not be dropped without calling
/// [`start`](struct.QueryResultWriter.html#method.start),
/// [`completed`](struct.QueryResultWriter.html#method.completed), or
/// [`error`](struct.QueryResultWriter.html#method.error).
///
/// To send multiple resultsets, use
/// [`RowWriter::finish_one`](struct.RowWriter.html#method.finish_one) and
/// [`complete_one`](struct.QueryResultWriter.html#method.complete_one). These are similar to
/// `RowWriter::finish` and `completed`, but both eventually yield back the `QueryResultWriter` so
/// that another resultset can be sent. To indicate that no more resultset will be sent, call
/// [`no_more_results`](struct.QueryResultWriter.html#method.no_more_results). All methods on
/// `QueryResultWriter` (except `no_more_results`) automatically start a new resultset. The
#[must_use]
pub struct QueryResultWriter<'a, W> {
    // XXX: specialization instead?
    pub(crate) is_bin: bool,
    pub(crate) client_capabilities: CapabilityFlags,
    pub(crate) writer: &'a mut PacketWriter<W>,
    last_end: Option<Finalizer>,
}

impl<'a, W: AsyncWrite + Unpin> QueryResultWriter<'a, W> {
    pub(crate) fn new(
        writer: &'a mut PacketWriter<W>,
        is_bin: bool,
        client_capabilities: CapabilityFlags,
    ) -> Self {
        QueryResultWriter {
            is_bin,
            client_capabilities,
            writer,
            last_end: None,
        }
    }

    async fn finalize(&mut self, more_exists: bool) -> io::Result<()> {
        let mut status = StatusFlags::empty();
        if more_exists {
            status.set(StatusFlags::SERVER_MORE_RESULTS_EXISTS, true);
        }
        match self.last_end.take() {
            None => Ok(()),
            Some(Finalizer::Ok(mut ok_packet)) => {
                ok_packet.status_flags |= status;
                writers::write_ok_packet(self.writer, self.client_capabilities, ok_packet).await
            }
            Some(Finalizer::Eof(mut response_flags, warnings)) => {
                response_flags |= status;
                writers::write_eof_packet(self.writer, response_flags, warnings).await
            }
        }
    }

    /// Start a resultset response to the client that conforms to the given `columns`.
    ///
    /// Note that if no columns are emitted, any written rows are ignored.
    ///
    /// See [`RowWriter`](struct.RowWriter.html).
    pub async fn start(mut self, columns: &'a [Column]) -> io::Result<RowWriter<'a, W>> {
        self.finalize(true).await?;
        RowWriter::new(self, Cow::Borrowed(columns), StatusFlags::empty()).await
    }

    /// [`start`](struct.QueryResultWriter.html#method.start) with `status`
    /// in the EOF packet after the column definitions (for a client without
    /// `CLIENT_DEPRECATE_EOF`): MySQL flags a prepared `CALL`'s OUT
    /// parameters there, `SERVER_PS_OUT_PARAMS | SERVER_MORE_RESULTS_EXISTS`,
    /// and a client reads them as OUT parameters by that flag.
    pub async fn start_with_metadata_status(
        mut self,
        columns: &'a [Column],
        status: StatusFlags,
    ) -> io::Result<RowWriter<'a, W>> {
        self.finalize(true).await?;
        RowWriter::new(self, Cow::Borrowed(columns), status).await
    }

    /// [`start`](struct.QueryResultWriter.html#method.start) with columns the
    /// writer keeps, so the `QueryResultWriter` it yields back for the next
    /// resultset does not borrow them: a server that learns each resultset's
    /// columns only as it runs the statement can loop over several.
    pub async fn start_owned(mut self, columns: Vec<Column>) -> io::Result<RowWriter<'a, W>> {
        self.finalize(true).await?;
        RowWriter::new(self, Cow::Owned(columns), StatusFlags::empty()).await
    }

    /// Send an empty resultset response to the client indicating that `rows` rows were affected by
    /// the query in this resultset. `last_insert_id` may be given to communiate an identifier for
    /// a client's most recent insertion.
    pub async fn complete_one(
        mut self,
        ok_packet: OkResponse,
    ) -> io::Result<QueryResultWriter<'a, W>> {
        self.finalize(true).await?;
        self.last_end = Some(Finalizer::Ok(ok_packet));
        Ok(self)
    }

    /// Send an empty resultset response to the client indicating that `rows` rows were affected by
    /// the query. `last_insert_id` may be given to communiate an identifier for a client's most
    /// recent insertion.
    pub async fn completed(self, ok_packet: OkResponse) -> io::Result<()> {
        self.complete_one(ok_packet).await?.no_more_results().await
    }

    /// Reply to the client's query with an error.
    pub async fn error<E>(mut self, kind: impl Into<ErrorCode>, msg: &E) -> io::Result<()>
    where
        E: Borrow<[u8]> + ?Sized,
    {
        self.finalize(true).await?;
        writers::write_err(kind, msg.borrow(), self.writer).await
    }

    /// Whether the client accepts several result sets for one statement
    /// (`CLIENT_MULTI_RESULTS`), which a `CALL` that returns rows needs.
    pub fn client_multi_results(&self) -> bool {
        self.client_capabilities.intersects(
            CapabilityFlags::CLIENT_MULTI_RESULTS | CapabilityFlags::CLIENT_PS_MULTI_RESULTS,
        )
    }

    /// Whether the client set `CLIENT_MULTI_RESULTS` itself: over the
    /// binary protocol MySQL sends a `CALL`'s result sets only then.
    pub fn client_multi_results_flag(&self) -> bool {
        self.client_capabilities
            .contains(CapabilityFlags::CLIENT_MULTI_RESULTS)
    }

    /// Whether the client reads a prepared `CALL`'s OUT parameters as a
    /// result set of their own (`CLIENT_PS_MULTI_RESULTS`).
    pub fn client_ps_multi_results(&self) -> bool {
        self.client_capabilities
            .contains(CapabilityFlags::CLIENT_PS_MULTI_RESULTS)
    }

    /// Whether the client asked to send several statements in one text
    /// (`CLIENT_MULTI_STATEMENTS`), which implies several results.
    pub fn client_multi_statements(&self) -> bool {
        self.client_capabilities
            .contains(CapabilityFlags::CLIENT_MULTI_STATEMENTS)
    }

    /// Whether the client asked for an UPDATE's matched rows rather than its
    /// changed ones (`CLIENT_FOUND_ROWS`).
    pub fn client_found_rows(&self) -> bool {
        self.client_capabilities
            .contains(CapabilityFlags::CLIENT_FOUND_ROWS)
    }

    /// Send the last bits of the last resultset to the client, and indicate that there are no more
    /// resultsets coming.
    pub async fn no_more_results(mut self) -> io::Result<()> {
        self.finalize(false).await
    }
}

/// Convenience type for sending rows of a resultset to a client.
///
/// Rows can either be written out one column at a time (using
/// [`write_col`](struct.RowWriter.html#method.write_col) and
/// [`end_row`](struct.RowWriter.html#method.end_row)), or one row at a time (using
/// [`write_row`](struct.RowWriter.html#method.write_row)).
///
/// This type *may* be dropped without calling
/// [`write_row`](struct.RowWriter.html#method.write_row) or
/// [`finish`](struct.RowWriter.html#method.finish). However, in this case, the program may panic
/// if an I/O error occurs when sending the end-of-records marker to the client. To avoid this,
/// call [`finish`](struct.RowWriter.html#method.finish) explicitly.
#[must_use]
pub struct RowWriter<'a, W: AsyncWrite + Unpin> {
    client_capabilities: CapabilityFlags,
    result: Option<QueryResultWriter<'a, W>>,
    bitmap_len: usize,
    data: Vec<u8>,
    columns: Cow<'a, [Column]>,

    // next column to write for the current row
    // NOTE: (ab)used to track number of *rows* for a zero-column resultset
    col: usize,
    finished: bool,
}

impl<'a, W> RowWriter<'a, W>
where
    W: 'a + AsyncWrite + Unpin,
{
    async fn new(
        result: QueryResultWriter<'a, W>,
        columns: Cow<'a, [Column]>,
        metadata_status: StatusFlags,
    ) -> io::Result<RowWriter<'a, W>> {
        let bitmap_len = (columns.len() + 7 + 2) / 8;
        let client_capabilities = result.client_capabilities;
        let mut rw = RowWriter {
            client_capabilities,
            result: Some(result),
            columns,
            bitmap_len,
            data: Vec::new(),

            col: 0,

            finished: false,
        };
        rw.start(metadata_status).await?;
        Ok(rw)
    }

    #[inline]
    async fn start(&mut self, metadata_status: StatusFlags) -> io::Result<()> {
        if !self.columns.is_empty() {
            writers::column_definitions(
                &*self.columns,
                self.result.as_mut().unwrap().writer,
                self.client_capabilities,
                metadata_status,
            )
            .await?;
        }

        Ok(())
    }

    /// Write a value to the next column of the current row as a part of this resultset.
    ///
    /// If you do not call [`end_row`](struct.RowWriter.html#method.end_row) after the last row,
    /// any errors that occur when writing out the last row will be returned by
    /// [`finish`](struct.RowWriter.html#method.finish). If you do not call `finish` either, any
    /// errors will cause a panic when the `RowWriter` is dropped.
    ///
    /// Note that the row *must* conform to the column specification provided to
    /// [`QueryResultWriter::start`](struct.QueryResultWriter.html#method.start). If it does not,
    /// this method will return an error indicating that an invalid value type or specification was
    /// provided.
    pub fn write_col<T>(&mut self, v: T) -> io::Result<()>
    where
        T: ToMysqlValue,
    {
        if self.columns.is_empty() {
            return Ok(());
        }

        if self.result.as_mut().unwrap().is_bin {
            if self.col == 0 {
                // Leave space for the NULL bitmap. The row's header byte is
                // written with the row in `end_row`, so a row that fails part
                // way has written nothing yet (see `discard_row`).
                self.data.resize(self.bitmap_len, 0);
            }

            let c = self.columns.get(self.col).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "row has more columns than specification",
                )
            })?;
            if v.is_null() {
                // A NULL is sent as one even in a column described NOT NULL:
                // the description is wrong then, and refusing the row closed
                // the client's connection over it.
                // https://web.archive.org/web/20170404144156/https://dev.mysql.com/doc/internals/en/null-bitmap.html
                // NULL-bitmap-byte = ((field-pos + offset) / 8)
                // NULL-bitmap-bit  = ((field-pos + offset) % 8)
                self.data[(self.col + 2) / 8] |= 1u8 << ((self.col + 2) % 8);
            } else {
                v.to_mysql_bin(&mut self.data, c)?;
            }
        } else {
            v.to_mysql_text(self.result.as_mut().unwrap().writer)?;
        }
        self.col += 1;
        Ok(())
    }

    /// Indicate that no more column data will be written for the current row.
    pub async fn end_row(&mut self) -> io::Result<()> {
        if self.columns.is_empty() {
            self.col += 1;
            return Ok(());
        }

        if self.col != self.columns.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "row has fewer columns than specification",
            ));
        }

        if self.result.as_mut().unwrap().is_bin {
            let writer = &mut self.result.as_mut().unwrap().writer;
            writer.write_u8(0x00)?;
            writer.write_all(&self.data[..])?;
            self.data.clear();
        }
        self.result.as_mut().unwrap().writer.end_packet().await?;
        self.col = 0;

        Ok(())
    }

    /// Drop the row being written, so an error can be sent in its place.
    /// Possible over the binary protocol, which holds a row until it is
    /// complete; a text row is written as it goes, and `false` says so. A
    /// value a column could not be sent as used to end the connection
    /// instead, part way through a row.
    pub fn discard_row(&mut self) -> bool {
        if self.columns.is_empty() || !self.result.as_ref().is_some_and(|r| r.is_bin) {
            return false;
        }
        self.data.clear();
        self.col = 0;
        true
    }

    /// Write a single row as a part of this resultset.
    ///
    /// Note that the row *must* conform to the column specification provided to
    /// [`QueryResultWriter::start`](struct.QueryResultWriter.html#method.start). If it does not,
    /// this method will return an error indicating that an invalid value type or specification was
    /// provided.
    pub async fn write_row<I, E>(&mut self, row: I) -> io::Result<()>
    where
        I: IntoIterator<Item = E>,
        E: ToMysqlValue,
    {
        if !self.columns.is_empty() {
            for v in row {
                self.write_col(v)?;
            }
        }
        self.end_row().await
    }
}

impl<'a, W: AsyncWrite + Unpin + 'a> RowWriter<'a, W> {
    async fn finish_inner(&mut self, extra_info: &str, complete: bool) -> io::Result<()> {
        if self.finished {
            return Ok(());
        }

        self.finished = true;

        if !self.columns.is_empty() && self.col != 0 {
            self.end_row().await?;
        }

        if complete {
            if self.columns.is_empty() {
                // response to no column query is always an OK packet
                let resp = OkResponse {
                    info: extra_info.to_string(),
                    ..Default::default()
                };
                self.result.as_mut().unwrap().last_end = Some(Finalizer::Ok(resp));
            } else if self
                .client_capabilities
                .contains(CapabilityFlags::CLIENT_DEPRECATE_EOF)
            {
                // response to no column query is always an OK packet
                let resp = OkResponse {
                    info: extra_info.to_string(),
                    header: 0xfe,
                    ..Default::default()
                };
                self.result.as_mut().unwrap().last_end = Some(Finalizer::Ok(resp));
            } else {
                // we wrote out at least one row
                self.result.as_mut().unwrap().last_end =
                    Some(Finalizer::Eof(StatusFlags::empty(), 0));
            }
        }

        Ok(())
    }

    /// Indicate to the client that no more rows are coming.
    pub async fn finish(self) -> io::Result<()> {
        self.finish_with_info("").await
    }

    /// Finish the result set with connection status flags and the
    /// statement's warning count on its terminating EOF/OK packet.
    pub async fn finish_with_status_warnings(
        mut self,
        status_flags: StatusFlags,
        warnings: u16,
    ) -> io::Result<()> {
        self.finish_inner("", true).await?;
        if let Some(finalizer) = self.result.as_mut().unwrap().last_end.as_mut() {
            add_status_flags(finalizer, status_flags);
            set_warnings(finalizer, warnings);
        }
        self.result.take().unwrap().no_more_results().await
    }

    /// [`finish_with_status_warnings`](Self::finish_with_status_warnings),
    /// leaving the writer open for another resultset.
    pub async fn finish_one_with_status_warnings(
        mut self,
        status_flags: StatusFlags,
        warnings: u16,
    ) -> io::Result<QueryResultWriter<'a, W>> {
        self.finish_inner("", true).await?;
        if let Some(finalizer) = self.result.as_mut().unwrap().last_end.as_mut() {
            add_status_flags(finalizer, status_flags);
            set_warnings(finalizer, warnings);
        }
        Ok(self.result.take().unwrap())
    }

    /// Finish the result set with connection status flags on its terminating
    /// EOF/OK packet.
    pub async fn finish_with_status(mut self, status_flags: StatusFlags) -> io::Result<()> {
        self.finish_inner("", true).await?;
        if let Some(finalizer) = self.result.as_mut().unwrap().last_end.as_mut() {
            add_status_flags(finalizer, status_flags);
        }
        self.result.take().unwrap().no_more_results().await
    }

    /// End this resultset with connection status flags on its terminating
    /// EOF/OK packet, leaving the writer open for another resultset (which
    /// adds `SERVER_MORE_RESULTS_EXISTS` when it starts).
    pub async fn finish_one_with_status(
        mut self,
        status_flags: StatusFlags,
    ) -> io::Result<QueryResultWriter<'a, W>> {
        self.finish_inner("", true).await?;
        if let Some(finalizer) = self.result.as_mut().unwrap().last_end.as_mut() {
            add_status_flags(finalizer, status_flags);
        }
        Ok(self.result.take().unwrap())
    }

    /// End this resultset response, and indicate to the client that no more rows are coming.
    pub async fn finish_one(self) -> io::Result<QueryResultWriter<'a, W>> {
        self.finish_one_with_info("").await
    }

    /// Indicate to the client that no more rows are coming.
    pub async fn finish_with_info(self, extra_info: &str) -> io::Result<()> {
        self.finish_one_with_info(extra_info)
            .await?
            .no_more_results()
            .await
    }

    /// End this resultset response, and indicate to the client that no more rows are coming.
    pub async fn finish_one_with_info(
        mut self,
        extra_info: &str,
    ) -> io::Result<QueryResultWriter<'a, W>> {
        self.finish_inner(extra_info, true).await?;

        // we know that dropping self will see self.finished == true,
        // and so Drop won't try to use self.result.
        Ok(self.result.take().unwrap())
    }

    /// End this resultset response, and indicate to the client there was an error.
    pub async fn finish_error<E>(mut self, kind: impl Into<ErrorCode>, msg: &E) -> io::Result<()>
    where
        E: Borrow<[u8]>,
    {
        self.finish_inner("", false).await?;

        self.result.take().unwrap().error(kind, msg).await
    }
}

#[cfg(test)]
mod status_tests {
    use super::*;

    #[test]
    fn result_finalizers_preserve_connection_status() {
        let status = StatusFlags::SERVER_STATUS_IN_TRANS;

        let mut eof = Finalizer::Eof(StatusFlags::empty(), 0);
        add_status_flags(&mut eof, status);
        assert!(matches!(
            eof,
            Finalizer::Eof(flags, _) if flags.contains(StatusFlags::SERVER_STATUS_IN_TRANS)
        ));

        let mut ok = Finalizer::Ok(OkResponse::default());
        add_status_flags(&mut ok, status);
        set_warnings(&mut ok, 3);
        assert!(matches!(&ok, Finalizer::Ok(response) if response.warnings == 3));
        assert!(matches!(
            ok,
            Finalizer::Ok(response)
                if response.status_flags.contains(StatusFlags::SERVER_STATUS_IN_TRANS)
        ));
    }
}
