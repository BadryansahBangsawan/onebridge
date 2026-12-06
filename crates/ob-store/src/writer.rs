//! The single writer thread: batched request/event rows plus every other write.

use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

use ob_core::{Event, Level};
use rusqlite::{Connection, params};

use crate::{RequestLog, Result};

/// Capacity of the fire-and-forget queue. Full means a log row is dropped, never a blocked
/// request.
pub(crate) const QUEUE_CAPACITY: usize = 10_000;

const BATCH_ROWS: usize = 500;
const BATCH_WINDOW: Duration = Duration::from_secs(1);

pub(crate) type WriteFn = Box<dyn FnOnce(&mut Connection) -> Result<()> + Send>;

pub(crate) struct WriteOp {
    pub(crate) run: WriteFn,
    pub(crate) done: SyncSender<Result<()>>,
}

pub(crate) enum Msg {
    Request(RequestLog),
    Event(Event),
    Write(WriteOp),
    TouchKey { id: String, at: i64 },
    Shutdown(SyncSender<()>),
}

enum Row {
    Request(RequestLog),
    Event(Event),
}

pub(crate) fn run(receiver: Receiver<Msg>, mut conn: Connection) {
    loop {
        let first = match receiver.recv() {
            Ok(msg) => msg,
            Err(_) => return,
        };
        match first {
            Msg::Shutdown(done) => {
                drain(&receiver, &mut conn);
                let _ = done.send(());
                return;
            }
            Msg::Write(op) => execute_write(&mut conn, op),
            Msg::TouchKey { id, at } => touch_key(&mut conn, &id, at),
            Msg::Request(row) => run_batch(&receiver, &mut conn, Row::Request(row)),
            Msg::Event(event) => run_batch(&receiver, &mut conn, Row::Event(event)),
        }
    }
}

/// Commits at most 500 rows or one second after the first row of the batch arrived.
fn run_batch(receiver: &Receiver<Msg>, conn: &mut Connection, first: Row) {
    let mut rows = vec![first];
    let deadline = Instant::now() + BATCH_WINDOW;
    loop {
        if rows.len() >= BATCH_ROWS {
            flush(conn, &mut rows);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match receiver.recv_timeout(remaining) {
            Ok(Msg::Request(row)) => rows.push(Row::Request(row)),
            Ok(Msg::Event(event)) => rows.push(Row::Event(event)),
            Ok(Msg::Write(op)) => {
                flush(conn, &mut rows);
                execute_write(conn, op);
            }
            Ok(Msg::TouchKey { id, at }) => {
                flush(conn, &mut rows);
                touch_key(conn, &id, at);
            }
            Ok(Msg::Shutdown(done)) => {
                flush(conn, &mut rows);
                drain(receiver, conn);
                let _ = done.send(());
                return;
            }
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => {
                flush(conn, &mut rows);
                return;
            }
        }
    }
    flush(conn, &mut rows);
}

/// Everything still queued at shutdown is committed before the thread acknowledges.
fn drain(receiver: &Receiver<Msg>, conn: &mut Connection) {
    let mut rows = Vec::new();
    while let Ok(msg) = receiver.try_recv() {
        match msg {
            Msg::Request(row) => rows.push(Row::Request(row)),
            Msg::Event(event) => rows.push(Row::Event(event)),
            Msg::Write(op) => {
                flush(conn, &mut rows);
                execute_write(conn, op);
            }
            Msg::TouchKey { id, at } => {
                flush(conn, &mut rows);
                touch_key(conn, &id, at);
            }
            Msg::Shutdown(done) => {
                flush(conn, &mut rows);
                let _ = done.send(());
            }
        }
        if rows.len() >= BATCH_ROWS {
            flush(conn, &mut rows);
        }
    }
    flush(conn, &mut rows);
}

fn execute_write(conn: &mut Connection, op: WriteOp) {
    let result = in_transaction(conn, op.run);
    let _ = op.done.send(result);
}

fn in_transaction(conn: &mut Connection, run: WriteFn) -> Result<()> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    match run(conn) {
        Ok(()) => match conn.execute_batch("COMMIT") {
            Ok(()) => Ok(()),
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(err.into())
            }
        },
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

fn touch_key(conn: &mut Connection, id: &str, at: i64) {
    let _ = conn.execute(
        "UPDATE api_keys SET last_used_at = ?1 WHERE id = ?2",
        params![at, id],
    );
}

fn flush(conn: &mut Connection, rows: &mut Vec<Row>) {
    if rows.is_empty() {
        return;
    }
    if let Err(err) = write_rows(conn, rows) {
        tracing::warn!(%err, rows = rows.len(), "request log batch dropped");
    }
    rows.clear();
}

fn write_rows(conn: &mut Connection, rows: &[Row]) -> Result<()> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    for row in rows {
        let result = match row {
            Row::Request(request) => insert_request(conn, request),
            Row::Event(event) => insert_event(conn, event),
        };
        if let Err(err) = result {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(err);
        }
    }
    conn.execute_batch("COMMIT")?;
    Ok(())
}

fn insert_request(conn: &Connection, row: &RequestLog) -> Result<()> {
    conn.execute(
        "INSERT INTO requests (
            id, ts, key_id, model, served_model, provider, account_id, prompt_id,
            prompt_version, status, error_code, ttft_ms, duration_ms, tokens_in, tokens_out,
            tokens_cached, tokens_reasoning, failovers, routed_model
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        params![
            row.id,
            row.ts_ms,
            row.key_id,
            row.model,
            row.served_model,
            row.provider,
            row.account_id.as_ref().map(|id| &id.0),
            row.prompt_id,
            row.prompt_version,
            i64::from(row.status),
            row.error_code,
            row.ttft_ms.map(i64::from),
            i64::from(row.duration_ms),
            row.tokens_in as i64,
            row.tokens_out as i64,
            row.tokens_cached as i64,
            row.tokens_reasoning as i64,
            i64::from(row.failovers),
            row.routed_model,
        ],
    )?;
    Ok(())
}

fn insert_event(conn: &Connection, event: &Event) -> Result<()> {
    conn.execute(
        "INSERT INTO events (ts, level, kind, provider, account_id, request_id, message, data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            event.ts_ms,
            level_str(event.level),
            event.kind,
            event.provider,
            event.account_id.as_ref().map(|id| &id.0),
            event.request_id,
            event.message,
            event.data.to_string(),
        ],
    )?;
    Ok(())
}

pub(crate) fn level_str(level: Level) -> &'static str {
    match level {
        Level::Info => "info",
        Level::Warn => "warn",
        Level::Error => "error",
    }
}

pub(crate) fn level_from_str(level: &str) -> Level {
    match level {
        "warn" => Level::Warn,
        "error" => Level::Error,
        _ => Level::Info,
    }
}
