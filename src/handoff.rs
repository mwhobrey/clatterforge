//! Handoffs: reports, verdicts and notes that agents and reviewers leave on an existing task.
//!
//! A handoff is inert text. It lives in its own table and files, never in a task record, so
//! attaching one cannot change the task's status, revision, assignment digest or evidence
//! digest, and a pending decision stays valid. Nothing here interprets the text or runs it.
//!
//! The store is append-only: there is no edit or delete for one handoff. All of a task's
//! handoffs go away together when the task is deleted (`TaskService::delete_task`).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use clatterforge_protocol::{HandoffKind, HandoffVerdict};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use uuid::Uuid;

use crate::{digest, now, open_sqlite_with_retry, runner};

pub const MAX_TEXT_BYTES: usize = 65_536;
pub const MAX_PER_TASK: usize = 50;
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 256;
/// `conductor_get_artifact` labels are this prefix and the handoff id.
pub const ARTIFACT_PREFIX: &str = "handoff:";
/// Under the state root, one directory per task and one file per handoff.
pub(crate) const DIRECTORY: &str = "handoff-artifacts";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handoff {
    pub id: String,
    pub task_id: String,
    pub kind: HandoffKind,
    pub verdict: Option<HandoffVerdict>,
    /// The task's evidence digest the author says they looked at.
    pub evidence_digest: Option<String>,
    pub in_reply_to: Option<String>,
    pub author: String,
    pub at: u64,
    pub sha256: String,
    pub bytes: u64,
}

impl Handoff {
    /// The label `conductor_get_artifact` names this handoff by.
    pub fn artifact_label(&self) -> String {
        format!("{ARTIFACT_PREFIX}{}", self.id)
    }

    /// What readers see in a listing: everything but the text.
    pub fn listing(&self, evidence_digest: Option<&str>) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "kind": self.kind,
            "verdict": self.verdict,
            "author": self.author,
            "at": self.at,
            "bytes": self.bytes,
            "sha256": self.sha256,
            "in_reply_to": self.in_reply_to,
            "evidence_digest": self.evidence_digest,
            "current": self.current(evidence_digest),
        })
    }

    /// Whether a verdict still describes the task's current evidence. `None` when there is
    /// nothing to compare: not a verdict, or one that named no digest.
    pub fn current(&self, evidence_digest: Option<&str>) -> Option<bool> {
        (self.kind == HandoffKind::Verdict)
            .then_some(self.evidence_digest.as_deref())
            .flatten()
            .map(|reviewed| evidence_digest == Some(reviewed))
    }
}

#[derive(Debug, Clone)]
pub struct NewHandoff {
    /// The resolved task id, never a prefix.
    pub task_id: String,
    pub kind: HandoffKind,
    pub text: String,
    pub verdict: Option<HandoffVerdict>,
    pub evidence_digest: Option<String>,
    pub in_reply_to: Option<String>,
    pub idempotency_key: Option<String>,
    pub author: String,
}

impl NewHandoff {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.author.trim().is_empty(),
            "a handoff needs an author principal"
        );
        ensure!(!self.text.trim().is_empty(), "handoff text is empty");
        ensure!(
            self.text.len() <= MAX_TEXT_BYTES,
            "handoff text is {} bytes; the limit is {MAX_TEXT_BYTES}",
            self.text.len()
        );
        match (self.kind, self.verdict) {
            (HandoffKind::Verdict, None) => {
                bail!("a handoff of kind verdict needs verdict: pass, needs_work or blocked")
            }
            (HandoffKind::Report | HandoffKind::Note, Some(_)) => {
                bail!("only a handoff of kind verdict can carry a verdict")
            }
            _ => {}
        }
        if let Some(value) = &self.evidence_digest {
            ensure!(
                value.len() == 64
                    && value
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "evidence_digest must be a digest exactly as the task reported it"
            );
        }
        if let Some(key) = &self.idempotency_key {
            ensure!(
                !key.trim().is_empty() && key.len() <= MAX_IDEMPOTENCY_KEY_BYTES,
                "idempotency_key must be 1 to {MAX_IDEMPOTENCY_KEY_BYTES} bytes"
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct Attached {
    pub handoff: Handoff,
    /// True when the idempotency key matched an existing handoff and nothing was written.
    pub replayed: bool,
}

pub struct Handoffs {
    connection: Connection,
    root: PathBuf,
}

const COLUMNS: &str =
    "id, task_id, kind, verdict, evidence_digest, in_reply_to, author, at, sha256, bytes";

impl Handoffs {
    pub fn open(root: &Path) -> Result<Self> {
        let connection =
            open_sqlite_with_retry(&root.join("state.sqlite"), 1).context("open handoff store")?;
        crate::ensure_table_schema(
            &connection,
            "handoffs",
            "CREATE TABLE IF NOT EXISTS handoffs(
                sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                id TEXT NOT NULL UNIQUE,
                task_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                verdict TEXT,
                evidence_digest TEXT,
                in_reply_to TEXT,
                author TEXT NOT NULL,
                at INTEGER NOT NULL,
                sha256 TEXT NOT NULL,
                bytes INTEGER NOT NULL,
                idempotency_key TEXT,
                UNIQUE(task_id, author, idempotency_key)
            );",
        )?;
        Ok(Self {
            connection,
            root: root.to_path_buf(),
        })
    }

    fn path(&self, task_id: &str, id: &str) -> PathBuf {
        self.root
            .join(DIRECTORY)
            .join(task_id)
            .join(format!("{id}.txt"))
    }

    /// Stores one handoff. The task check, the cap, the text file and the row all happen
    /// under one write lock, so a concurrent task deletion cannot leave an orphan behind.
    pub fn attach(&mut self, new: NewHandoff) -> Result<Attached> {
        new.validate()?;
        let sha256 = digest(new.text.as_bytes());
        let id = Uuid::new_v4().to_string();
        let path = self.path(&new.task_id, &id);
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            crate::service::task_exists(&tx, &new.task_id)?,
            "no task id matches '{}'",
            new.task_id
        );
        if let Some(key) = &new.idempotency_key {
            let existing = tx
                .query_row(
                    &format!(
                        "SELECT {COLUMNS} FROM handoffs
                         WHERE task_id=?1 AND author=?2 AND idempotency_key=?3"
                    ),
                    params![new.task_id, new.author, key],
                    read_row,
                )
                .optional()?;
            if let Some(handoff) = existing {
                ensure!(
                    handoff.sha256 == sha256
                        && handoff.kind == new.kind
                        && handoff.verdict == new.verdict
                        && handoff.evidence_digest == new.evidence_digest
                        && handoff.in_reply_to == new.in_reply_to,
                    "idempotency_key already names a different handoff on this task"
                );
                return Ok(Attached {
                    handoff,
                    replayed: true,
                });
            }
        }
        if let Some(parent) = &new.in_reply_to {
            let known: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM handoffs WHERE task_id=?1 AND id=?2)",
                params![new.task_id, parent],
                |r| r.get(0),
            )?;
            ensure!(known, "in_reply_to names no handoff on this task: {parent}");
        }
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM handoffs WHERE task_id=?1",
            [&new.task_id],
            |r| r.get(0),
        )?;
        ensure!(
            (count as usize) < MAX_PER_TASK,
            "this task already has {MAX_PER_TASK} handoffs, the limit"
        );
        let handoff = Handoff {
            id,
            task_id: new.task_id,
            kind: new.kind,
            verdict: new.verdict,
            evidence_digest: new.evidence_digest,
            in_reply_to: new.in_reply_to,
            author: new.author,
            at: now(),
            sha256,
            bytes: new.text.len() as u64,
        };
        std::fs::create_dir_all(path.parent().context("handoff path has no parent")?)?;
        runner::artifact(&path, new.text.as_bytes()).context("write handoff text")?;
        let stored = tx
            .execute(
                &format!(
                    "INSERT INTO handoffs({COLUMNS}, idempotency_key)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)"
                ),
                params![
                    handoff.id,
                    handoff.task_id,
                    handoff.kind.as_str(),
                    handoff.verdict.map(|v| v.as_str()),
                    handoff.evidence_digest,
                    handoff.in_reply_to,
                    handoff.author,
                    handoff.at as i64,
                    handoff.sha256,
                    handoff.bytes as i64,
                    new.idempotency_key,
                ],
            )
            .and_then(|_| tx.commit());
        if let Err(error) = stored {
            let _ = std::fs::remove_file(&path);
            return Err(error.into());
        }
        Ok(Attached {
            handoff,
            replayed: false,
        })
    }

    /// Every handoff on one task, oldest first.
    pub fn list(&self, task_id: &str) -> Result<Vec<Handoff>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {COLUMNS} FROM handoffs WHERE task_id=?1 ORDER BY sequence"
        ))?;
        let rows = statement.query_map([task_id], read_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The stored text, refused if the file no longer matches its recorded hash. Handoffs
    /// are looked up within their own task, so an id from another task is unknown here.
    pub fn text(&self, task_id: &str, id: &str) -> Result<Vec<u8>> {
        let handoff = self
            .connection
            .query_row(
                &format!("SELECT {COLUMNS} FROM handoffs WHERE task_id=?1 AND id=?2"),
                params![task_id, id],
                read_row,
            )
            .optional()?
            .with_context(|| format!("no handoff '{id}' on this task"))?;
        let bytes = std::fs::read(self.path(task_id, id)).context("read handoff text")?;
        ensure!(
            bytes.len() as u64 == handoff.bytes && digest(&bytes) == handoff.sha256,
            "handoff text changed on disk: {id}"
        );
        Ok(bytes)
    }
}

fn read_row(row: &Row<'_>) -> rusqlite::Result<Handoff> {
    let unreadable = |column: usize, value: String| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            format!("unknown handoff value '{value}'").into(),
        )
    };
    let kind: String = row.get(2)?;
    let verdict: Option<String> = row.get(3)?;
    Ok(Handoff {
        id: row.get(0)?,
        task_id: row.get(1)?,
        kind: HandoffKind::parse(&kind).ok_or_else(|| unreadable(2, kind))?,
        verdict: verdict
            .map(|v| HandoffVerdict::parse(&v).ok_or_else(|| unreadable(3, v)))
            .transpose()?,
        evidence_digest: row.get(4)?,
        in_reply_to: row.get(5)?,
        author: row.get(6)?,
        at: row.get::<_, i64>(7)? as u64,
        sha256: row.get(8)?,
        bytes: row.get::<_, i64>(9)? as u64,
    })
}
