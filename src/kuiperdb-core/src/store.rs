use crate::index::{IndexMap, VectorIndex};
use crate::models::*;
use crate::search::distance;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePoolOptions, SqliteRow,
    SqliteSynchronous,
};
use sqlx::{QueryBuilder, Row, Sqlite, SqlitePool};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS records (
    id TEXT PRIMARY KEY,
    payload TEXT,
    metadata TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS vector_spaces (
    name TEXT PRIMARY KEY,
    dimensions INTEGER NOT NULL CHECK (dimensions > 0),
    distance_metric TEXT NOT NULL,
    normalization TEXT NOT NULL,
    index_config TEXT NOT NULL,
    generation INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS vectors (
    record_id TEXT NOT NULL REFERENCES records(id) ON DELETE CASCADE,
    space TEXT NOT NULL REFERENCES vector_spaces(name) ON DELETE CASCADE,
    values_blob BLOB NOT NULL,
    PRIMARY KEY (record_id, space)
);
CREATE TABLE IF NOT EXISTS record_metadata (
    record_id TEXT NOT NULL REFERENCES records(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    value_json TEXT NOT NULL,
    PRIMARY KEY (record_id, key)
);
CREATE TABLE IF NOT EXISTS relations (
    id TEXT PRIMARY KEY,
    source_id TEXT NOT NULL REFERENCES records(id) ON DELETE CASCADE,
    target_id TEXT NOT NULL REFERENCES records(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    metadata TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vectors_space ON vectors(space);
CREATE INDEX IF NOT EXISTS idx_record_metadata_lookup ON record_metadata(key, value_json, record_id);
CREATE INDEX IF NOT EXISTS idx_relations_source ON relations(source_id);
CREATE INDEX IF NOT EXISTS idx_relations_target ON relations(target_id);
CREATE TRIGGER IF NOT EXISTS vectors_generation_insert AFTER INSERT ON vectors BEGIN
  UPDATE vector_spaces SET generation = generation + 1 WHERE name = NEW.space;
END;
CREATE TRIGGER IF NOT EXISTS vectors_generation_update AFTER UPDATE ON vectors BEGIN
  UPDATE vector_spaces SET generation = generation + 1 WHERE name = NEW.space;
  UPDATE vector_spaces SET generation = generation + 1 WHERE name = OLD.space AND OLD.space <> NEW.space;
END;
CREATE TRIGGER IF NOT EXISTS vectors_generation_delete AFTER DELETE ON vectors BEGIN
  UPDATE vector_spaces SET generation = generation + 1 WHERE name = OLD.space;
END;
PRAGMA user_version = 2;
CREATE TABLE IF NOT EXISTS store_revision (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
    revision INTEGER NOT NULL
);
INSERT OR IGNORE INTO store_revision VALUES (1, 0);
CREATE TRIGGER IF NOT EXISTS records_revision_insert AFTER INSERT ON records BEGIN
  UPDATE store_revision SET revision = revision + 1;
END;
CREATE TRIGGER IF NOT EXISTS records_revision_update AFTER UPDATE ON records BEGIN
  UPDATE store_revision SET revision = revision + 1;
END;
CREATE TRIGGER IF NOT EXISTS records_revision_delete AFTER DELETE ON records BEGIN
  UPDATE store_revision SET revision = revision + 1;
END;
CREATE TRIGGER IF NOT EXISTS relations_revision_insert AFTER INSERT ON relations BEGIN
  UPDATE store_revision SET revision = revision + 1;
END;
CREATE TRIGGER IF NOT EXISTS relations_revision_update AFTER UPDATE ON relations BEGIN
  UPDATE store_revision SET revision = revision + 1;
END;
CREATE TRIGGER IF NOT EXISTS relations_revision_delete AFTER DELETE ON relations BEGIN
  UPDATE store_revision SET revision = revision + 1;
END;
CREATE TRIGGER IF NOT EXISTS vectors_revision_insert AFTER INSERT ON vectors BEGIN
  UPDATE store_revision SET revision = revision + 1;
END;
CREATE TRIGGER IF NOT EXISTS vectors_revision_update AFTER UPDATE ON vectors BEGIN
  UPDATE store_revision SET revision = revision + 1;
END;
CREATE TRIGGER IF NOT EXISTS vectors_revision_delete AFTER DELETE ON vectors BEGIN
  UPDATE store_revision SET revision = revision + 1;
END;
-- An INTEGER PRIMARY KEY keeps FTS5 external-content rowids stable across VACUUM.
CREATE TABLE IF NOT EXISTS record_text (
    id INTEGER PRIMARY KEY,
    record_id TEXT NOT NULL UNIQUE REFERENCES records(id) ON DELETE CASCADE,
    text TEXT NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS record_text_fts USING fts5(
    text,
    content = 'record_text',
    content_rowid = 'id',
    tokenize = 'porter unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS record_text_fts_insert AFTER INSERT ON record_text BEGIN
  INSERT INTO record_text_fts(rowid, text) VALUES (NEW.id, NEW.text);
END;
CREATE TRIGGER IF NOT EXISTS record_text_fts_delete AFTER DELETE ON record_text BEGIN
  INSERT INTO record_text_fts(record_text_fts, rowid, text) VALUES ('delete', OLD.id, OLD.text);
END;
CREATE TRIGGER IF NOT EXISTS record_text_fts_update AFTER UPDATE ON record_text BEGIN
  INSERT INTO record_text_fts(record_text_fts, rowid, text) VALUES ('delete', OLD.id, OLD.text);
  INSERT INTO record_text_fts(rowid, text) VALUES (NEW.id, NEW.text);
END;
CREATE TABLE IF NOT EXISTS target_versions (
    target_kind TEXT NOT NULL,
    target_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version > 0),
    PRIMARY KEY (target_kind, target_id)
);
CREATE TABLE IF NOT EXISTS history_events (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id TEXT NOT NULL UNIQUE,
    target_kind TEXT NOT NULL,
    target_id TEXT NOT NULL,
    target_version INTEGER NOT NULL,
    operation TEXT NOT NULL,
    scope TEXT,
    provenance TEXT NOT NULL,
    recorded_at TEXT NOT NULL,
    effective_at TEXT,
    before_json TEXT,
    after_json TEXT,
    UNIQUE (target_kind, target_id, target_version)
);
CREATE INDEX IF NOT EXISTS idx_history_target ON history_events(target_kind, target_id, target_version);
CREATE INDEX IF NOT EXISTS idx_history_recorded ON history_events(recorded_at, sequence);
CREATE INDEX IF NOT EXISTS idx_history_scope ON history_events(scope, sequence);
CREATE TABLE IF NOT EXISTS history_idempotency (
    idempotency_key TEXT PRIMARY KEY,
    fingerprint TEXT NOT NULL
);
"#;

const RECORD_COLUMNS: &str = "r.id, r.payload, r.metadata, r.created_at, r.updated_at, t.text";
const RECORDS_WITH_TEXT: &str = "records r LEFT JOIN record_text t ON t.record_id = r.id";

pub use crate::models::WriteBatch;

/// A cloneable handle to one embedded KuiperDB database.
///
/// SQLite is authoritative. ANN indexes are process-local derived state and are
/// automatically rebuilt when their persistent generation changes.
#[derive(Clone)]
pub struct Database {
    pool: SqlitePool,
    indexes: Arc<RwLock<IndexMap>>,
}

impl Database {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with(path, OpenOptions::default()).await
    }

    pub async fn open_with(path: impl AsRef<Path>, settings: OpenOptions) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            tokio::fs::create_dir_all(parent).await?;
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(settings.busy_timeout);
        let pool = SqlitePoolOptions::new()
            .max_connections(settings.max_connections)
            .connect_with(options)
            .await
            .with_context(|| format!("failed to open KuiperDB at {}", path.display()))?;
        let prior_schema: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&pool)
            .await?;
        sqlx::raw_sql(SCHEMA).execute(&pool).await?;
        if prior_schema == 1 {
            backfill_history(&pool).await?;
        }
        Ok(Self {
            pool,
            indexes: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn create_vector_space(&self, space: VectorSpace) -> Result<()> {
        validate_space(&space)?;
        if let Some(existing) = self.get_vector_space(&space.name).await? {
            if existing == space {
                return Ok(());
            }
            anyhow::bail!(
                "vector space '{}' already exists with a different contract",
                space.name
            );
        }
        sqlx::query(
            "INSERT INTO vector_spaces(name, dimensions, distance_metric, normalization, index_config) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&space.name)
        .bind(space.dimensions as i64)
        .bind(space.distance_metric.as_str())
        .bind(space.normalization.as_str())
        .bind(serde_json::to_string(&space.index)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_vector_space(&self, name: &str) -> Result<Option<VectorSpace>> {
        let row = sqlx::query(
            "SELECT name, dimensions, distance_metric, normalization, index_config FROM vector_spaces WHERE name = ?",
        )
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;
        row.map(vector_space_from_row).transpose()
    }

    pub async fn list_vector_spaces(&self) -> Result<Vec<VectorSpace>> {
        sqlx::query("SELECT name, dimensions, distance_metric, normalization, index_config FROM vector_spaces ORDER BY name")
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(vector_space_from_row)
            .collect()
    }

    /// Changes ANN tuning without changing the mathematical vector-space contract.
    /// Advancing the generation invalidates indexes loaded by every process.
    pub async fn update_index_config(
        &self,
        space_name: &str,
        config: crate::IndexConfig,
    ) -> Result<()> {
        validate_index_config(&config)?;
        let result = sqlx::query(
            "UPDATE vector_spaces SET index_config = ?, generation = generation + 1 WHERE name = ?",
        )
        .bind(serde_json::to_string(&config)?)
        .bind(space_name)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            anyhow::bail!("unknown vector space '{space_name}'");
        }
        self.indexes.write().await.remove(space_name);
        Ok(())
    }

    /// Removes a vector space and its vectors; records and relations are retained.
    pub async fn delete_vector_space(&self, name: &str) -> Result<bool> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("UPDATE store_revision SET revision = revision WHERE singleton = 1")
            .execute(&mut *transaction)
            .await?;
        let record_ids: Vec<String> =
            sqlx::query_scalar("SELECT record_id FROM vectors WHERE space = ? ORDER BY record_id")
                .bind(name)
                .fetch_all(&mut *transaction)
                .await?;
        let mut before = HashMap::new();
        for id in &record_ids {
            before.insert(id.clone(), record_snapshot(&mut transaction, id).await?);
        }
        let result = sqlx::query("DELETE FROM vector_spaces WHERE name = ?")
            .bind(name)
            .execute(&mut *transaction)
            .await?;
        if result.rows_affected() == 0 {
            transaction.rollback().await?;
            return Ok(false);
        }
        let recorded_at = Utc::now();
        let provenance = serde_json::json!({"actor": "system/unknown"});
        for id in record_ids {
            let before = before.remove(&id).flatten();
            let after = record_snapshot(&mut transaction, &id).await?;
            if before != after {
                append_history_event(
                    &mut transaction,
                    HistoryEventDraft {
                        target_kind: "record",
                        target_id: &id,
                        operation: HistoryOperation::Update,
                        scope: snapshot_scope(before.as_ref())
                            .or_else(|| snapshot_scope(after.as_ref())),
                        provenance: &provenance,
                        recorded_at,
                        effective_at: None,
                        before,
                        after,
                    },
                )
                .await?;
            }
        }
        transaction.commit().await?;
        self.indexes.write().await.remove(name);
        Ok(true)
    }

    pub async fn put_record(&self, input: RecordInput) -> Result<Record> {
        let mut records = self.put_records(vec![input]).await?;
        Ok(records.remove(0))
    }

    /// Atomically upserts a batch. Existing vectors in spaces omitted from an input are retained.
    pub async fn put_records(&self, inputs: Vec<RecordInput>) -> Result<Vec<Record>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::with_capacity(inputs.len());
        let inputs = inputs
            .into_iter()
            .map(|mut input| {
                let id = input.id.get_or_insert_with(|| Uuid::new_v4().to_string());
                ids.push(id.clone());
                input
            })
            .collect();
        self.commit_batch(
            None,
            WriteBatch {
                records: inputs,
                ..Default::default()
            },
        )
        .await?;
        let mut records = Vec::with_capacity(ids.len());
        for id in ids {
            records.push(
                self.get_record(&id)
                    .await?
                    .context("record disappeared after commit")?,
            );
        }
        Ok(records)
    }

    /// Persistent token advanced by record, vector, and relation mutations.
    ///
    /// Treat this as an opaque equality token, not a transaction count. It can
    /// advance several times per commit and is shared by all database handles.
    /// Vector-space configuration and process-local index changes are not tracked.
    pub async fn revision(&self) -> Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT revision FROM store_revision WHERE singleton = 1")
                .fetch_one(&self.pool)
                .await?,
        )
    }

    pub async fn target_version(&self, target_kind: &str, target_id: &str) -> Result<Option<i64>> {
        Ok(sqlx::query_scalar(
            "SELECT version FROM target_versions WHERE target_kind = ? AND target_id = ?",
        )
        .bind(target_kind)
        .bind(target_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn records_as_of(
        &self,
        scope: Option<&str>,
        recorded_at: Option<DateTime<Utc>>,
        effective_at: Option<DateTime<Utc>>,
    ) -> Result<Vec<VersionedRecord>> {
        ensure_time_basis(recorded_at, effective_at)?;
        let mut statement = QueryBuilder::<Sqlite>::new(
            "WITH ranked AS (SELECT target_id, target_version, after_json, \
             ROW_NUMBER() OVER (PARTITION BY target_id ORDER BY ",
        );
        push_history_order(&mut statement, recorded_at, effective_at);
        statement.push(") AS rank FROM history_events WHERE target_kind = 'record'");
        push_history_filters(&mut statement, scope, recorded_at, effective_at);
        statement.push(
            ") SELECT target_id, target_version, after_json FROM ranked \
             WHERE rank = 1 AND after_json IS NOT NULL ORDER BY target_id",
        );
        let rows = statement.build().fetch_all(&self.pool).await?;
        rows.into_iter()
            .map(|row| {
                let id: String = row.try_get("target_id")?;
                let version: i64 = row.try_get("target_version")?;
                let snapshot: String = row.try_get("after_json")?;
                let value: serde_json::Value = serde_json::from_str(&snapshot)?;
                let record = serde_json::from_value(value["record"].clone())
                    .with_context(|| format!("invalid historical record snapshot for '{id}'"))?;
                Ok(VersionedRecord { record, version })
            })
            .collect()
    }

    pub async fn relations_as_of(
        &self,
        scope: Option<&str>,
        recorded_at: Option<DateTime<Utc>>,
        effective_at: Option<DateTime<Utc>>,
    ) -> Result<Vec<VersionedRelation>> {
        ensure_time_basis(recorded_at, effective_at)?;
        let mut statement = QueryBuilder::<Sqlite>::new(
            "WITH ranked AS (SELECT target_id, target_version, after_json, \
             ROW_NUMBER() OVER (PARTITION BY target_id ORDER BY ",
        );
        push_history_order(&mut statement, recorded_at, effective_at);
        statement.push(") AS rank FROM history_events WHERE target_kind = 'relation'");
        push_history_filters(&mut statement, scope, recorded_at, effective_at);
        statement.push(
            ") SELECT target_id, target_version, after_json FROM ranked \
             WHERE rank = 1 AND after_json IS NOT NULL ORDER BY target_id",
        );
        let rows = statement.build().fetch_all(&self.pool).await?;
        rows.into_iter()
            .map(|row| {
                let id: String = row.try_get("target_id")?;
                let version: i64 = row.try_get("target_version")?;
                let snapshot: String = row.try_get("after_json")?;
                let relation = serde_json::from_str(&snapshot)
                    .with_context(|| format!("invalid historical relation snapshot for '{id}'"))?;
                Ok(VersionedRelation { relation, version })
            })
            .collect()
    }

    /// Atomically apply a batch, optionally conditioned on [`Self::revision`].
    ///
    /// Read the revision before reading the state used to prepare the batch.
    /// `Some(revision)` returns `Ok(false)` without writes if that token is stale;
    /// reread state and prepare a fresh batch before retrying. `None` applies the
    /// batch unconditionally. `Ok(true)` means committed, including an empty batch.
    /// Validation errors can be returned before the revision is checked.
    ///
    /// SQLite serializes writers across handles and processes. Errors before
    /// commit roll back all changes, including revision and index generations.
    /// Cancellation before commit rolls back through SQLx's transaction; once
    /// commit is in flight, cancellation does not establish whether it committed.
    pub async fn commit_batch(
        &self,
        expected_revision: Option<i64>,
        batch: WriteBatch,
    ) -> Result<bool> {
        self.commit_versioned_batch(
            expected_revision,
            VersionedWriteBatch {
                batch,
                scope: None,
                provenance: serde_json::json!({"actor": "system/unknown"}),
                operation: None,
                effective_at: None,
                idempotency_key: None,
            },
        )
        .await
    }

    /// Atomically writes records/relations and appends one history event per changed target.
    ///
    /// Idempotency keys are scoped to this database. Replaying a key with identical
    /// input is a no-op; reusing it for different input is an error.
    pub async fn commit_versioned_batch(
        &self,
        expected_revision: Option<i64>,
        mut versioned: VersionedWriteBatch,
    ) -> Result<bool> {
        if versioned.provenance.is_null() {
            versioned.provenance = serde_json::json!({"actor": "system/unknown"});
        }
        if versioned
            .idempotency_key
            .as_deref()
            .is_some_and(|key| key.trim().is_empty())
        {
            anyhow::bail!("idempotency key cannot be empty");
        }
        let fingerprint = versioned
            .idempotency_key
            .as_ref()
            .map(|_| digest_json(&versioned))
            .transpose()?;
        let mut batch = versioned.batch;
        let spaces = self.space_map().await?;
        let mut prepared = Vec::with_capacity(batch.records.len());
        for input in batch.records.drain(..) {
            let id = input.id.unwrap_or_else(|| Uuid::new_v4().to_string());
            if id.is_empty() {
                anyhow::bail!("record id cannot be empty");
            }
            let mut seen = HashSet::new();
            for vector in &input.vectors {
                if !seen.insert(&vector.space) {
                    anyhow::bail!(
                        "record '{id}' supplies vector space '{}' more than once",
                        vector.space
                    );
                }
                let space = spaces
                    .get(&vector.space)
                    .with_context(|| format!("unknown vector space '{}'", vector.space))?;
                validate_vector(space, &vector.values)?;
            }
            prepared.push((id, input.payload, input.metadata, input.text, input.vectors));
        }

        let mut record_ids: HashSet<String> = prepared.iter().map(|(id, ..)| id.clone()).collect();
        record_ids.extend(batch.delete_records.iter().cloned());
        record_ids.extend(
            batch
                .delete_vectors
                .iter()
                .map(|item| item.record_id.clone()),
        );
        let mut relation_inserts = prepare_relations(batch.relations.drain(..))?;
        let relation_upserts = prepare_relations(batch.upsert_relations.drain(..))?;
        let mut relation_ids: HashSet<String> = relation_inserts
            .iter()
            .chain(&relation_upserts)
            .map(|(id, _)| id.clone())
            .collect();
        if relation_ids.len() != relation_inserts.len() + relation_upserts.len() {
            anyhow::bail!("relation IDs must be unique within a batch");
        }
        if batch
            .delete_relations
            .iter()
            .any(|id| relation_ids.contains(id))
        {
            anyhow::bail!("a relation cannot be written and deleted in the same batch");
        }

        let mut transaction = self.pool.begin().await?;
        // Obtain the SQLite writer reservation before reading the revision.
        // This also avoids a deferred read-to-write upgrade race across pools.
        sqlx::query("UPDATE store_revision SET revision = revision WHERE singleton = 1")
            .execute(&mut *transaction)
            .await?;
        if let (Some(key), Some(fingerprint)) = (&versioned.idempotency_key, &fingerprint) {
            let existing: Option<String> = sqlx::query_scalar(
                "SELECT fingerprint FROM history_idempotency WHERE idempotency_key = ?",
            )
            .bind(key)
            .fetch_optional(&mut *transaction)
            .await?;
            if let Some(existing) = existing {
                transaction.rollback().await?;
                if existing == *fingerprint {
                    return Ok(true);
                }
                anyhow::bail!("idempotency key was already used for a different batch");
            }
        }
        let revision: i64 =
            sqlx::query_scalar("SELECT revision FROM store_revision WHERE singleton = 1")
                .fetch_one(&mut *transaction)
                .await?;
        if expected_revision.is_some_and(|expected| expected != revision) {
            transaction.rollback().await?;
            return Ok(false);
        }

        for id in &batch.delete_records {
            let rows = sqlx::query("SELECT id FROM relations WHERE source_id = ? OR target_id = ?")
                .bind(id)
                .bind(id)
                .fetch_all(&mut *transaction)
                .await?;
            for row in rows {
                relation_ids.insert(row.try_get("id")?);
            }
        }
        for id in &batch.delete_relations {
            relation_ids.insert(id.clone());
        }
        let mut before_records = HashMap::new();
        for id in &record_ids {
            before_records.insert(id.clone(), record_snapshot(&mut transaction, id).await?);
        }
        let mut before_relations = HashMap::new();
        for id in &relation_ids {
            before_relations.insert(id.clone(), relation_snapshot(&mut transaction, id).await?);
        }

        let now = Utc::now();
        for (id, payload, metadata, text, vectors) in &prepared {
            sqlx::query(
                "INSERT INTO records(id, payload, metadata, created_at, updated_at) VALUES (?, ?, ?, ?, ?) \
                 ON CONFLICT(id) DO UPDATE SET payload=excluded.payload, metadata=excluded.metadata, updated_at=excluded.updated_at",
            )
            .bind(id)
            .bind(payload.as_ref().map(serde_json::to_string).transpose()?)
            .bind(serde_json::to_string(metadata)?)
            .bind(now)
            .bind(now)
            .execute(&mut *transaction)
            .await?;
            sqlx::query("DELETE FROM record_metadata WHERE record_id = ?")
                .bind(id)
                .execute(&mut *transaction)
                .await?;
            for (key, value) in metadata {
                sqlx::query(
                    "INSERT INTO record_metadata(record_id, key, value_json) VALUES (?, ?, ?)",
                )
                .bind(id)
                .bind(key)
                .bind(serde_json::to_string(value)?)
                .execute(&mut *transaction)
                .await?;
            }
            if let Some(text) = text {
                sqlx::query(
                    "INSERT INTO record_text(record_id, text) VALUES (?, ?) \
                     ON CONFLICT(record_id) DO UPDATE SET text=excluded.text",
                )
                .bind(id)
                .bind(text)
                .execute(&mut *transaction)
                .await?;
            } else {
                sqlx::query("DELETE FROM record_text WHERE record_id = ?")
                    .bind(id)
                    .execute(&mut *transaction)
                    .await?;
            }
            for vector in vectors {
                sqlx::query(
                    "INSERT INTO vectors(record_id, space, values_blob) VALUES (?, ?, ?) \
                     ON CONFLICT(record_id, space) DO UPDATE SET values_blob=excluded.values_blob",
                )
                .bind(id)
                .bind(&vector.space)
                .bind(serialize_vector(&vector.values))
                .execute(&mut *transaction)
                .await?;
            }
        }
        for (id, relation) in relation_inserts.drain(..) {
            insert_relation(&mut transaction, &id, &relation, now, false).await?;
        }
        for (id, relation) in relation_upserts {
            insert_relation(&mut transaction, &id, &relation, now, true).await?;
        }
        for id in &batch.delete_relations {
            sqlx::query("DELETE FROM relations WHERE id = ?")
                .bind(id)
                .execute(&mut *transaction)
                .await?;
        }
        for vector in &batch.delete_vectors {
            sqlx::query("DELETE FROM vectors WHERE record_id = ? AND space = ?")
                .bind(&vector.record_id)
                .bind(&vector.space)
                .execute(&mut *transaction)
                .await?;
        }
        for id in &batch.delete_records {
            sqlx::query("DELETE FROM records WHERE id = ?")
                .bind(id)
                .execute(&mut *transaction)
                .await?;
        }

        let recorded_at = Utc::now();
        for id in &record_ids {
            let before = before_records.remove(id).flatten();
            let after = record_snapshot(&mut transaction, id).await?;
            if before != after {
                let scope = versioned
                    .scope
                    .clone()
                    .or_else(|| snapshot_scope(before.as_ref()))
                    .or_else(|| snapshot_scope(after.as_ref()));
                append_history_event(
                    &mut transaction,
                    HistoryEventDraft {
                        target_kind: "record",
                        target_id: id,
                        operation: history_operation(
                            versioned.operation,
                            before.is_none(),
                            after.is_none(),
                        ),
                        scope,
                        provenance: &versioned.provenance,
                        recorded_at,
                        effective_at: versioned.effective_at,
                        before,
                        after,
                    },
                )
                .await?;
            }
        }
        for id in &relation_ids {
            let before = before_relations.remove(id).flatten();
            let after = relation_snapshot(&mut transaction, id).await?;
            if before != after {
                let scope = versioned
                    .scope
                    .clone()
                    .or_else(|| snapshot_scope(before.as_ref()))
                    .or_else(|| snapshot_scope(after.as_ref()));
                append_history_event(
                    &mut transaction,
                    HistoryEventDraft {
                        target_kind: "relation",
                        target_id: id,
                        operation: history_operation(
                            versioned.operation,
                            before.is_none(),
                            after.is_none(),
                        ),
                        scope,
                        provenance: &versioned.provenance,
                        recorded_at,
                        effective_at: versioned.effective_at,
                        before,
                        after,
                    },
                )
                .await?;
            }
        }
        if let (Some(key), Some(fingerprint)) = (&versioned.idempotency_key, fingerprint) {
            sqlx::query(
                "INSERT INTO history_idempotency(idempotency_key, fingerprint) VALUES (?, ?)",
            )
            .bind(key)
            .bind(fingerprint)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(true)
    }

    pub async fn get_record(&self, id: &str) -> Result<Option<Record>> {
        let mut statement = QueryBuilder::<Sqlite>::new(format!(
            "SELECT {RECORD_COLUMNS} FROM {RECORDS_WITH_TEXT} WHERE r.id = "
        ));
        statement.push_bind(id);
        statement
            .build()
            .fetch_optional(&self.pool)
            .await?
            .map(|row| record_from_row(&row))
            .transpose()
    }

    /// Reads append-only change events. `effective_before` selects events valid
    /// by the supplied world-time; `recorded_before` selects what was known then.
    pub async fn history(&self, query: HistoryQuery) -> Result<Vec<HistoryEvent>> {
        if query.limit == 0 {
            return Ok(Vec::new());
        }
        let mut statement = QueryBuilder::<Sqlite>::new(
            "SELECT event_id, target_kind, target_id, target_version, operation, scope, provenance, \
             recorded_at, effective_at, before_json, after_json FROM history_events WHERE 1 = 1",
        );
        if let Some(target_kind) = &query.target_kind {
            statement.push(" AND target_kind = ").push_bind(target_kind);
        }
        if let Some(target_id) = &query.target_id {
            statement.push(" AND target_id = ").push_bind(target_id);
        }
        if let Some(scope) = &query.scope {
            statement.push(" AND scope = ").push_bind(scope);
        }
        if let Some(recorded_before) = query.recorded_before {
            statement
                .push(" AND recorded_at <= ")
                .push_bind(recorded_before);
        }
        if let Some(effective_before) = query.effective_before {
            statement
                .push(" AND COALESCE(effective_at, recorded_at) <= ")
                .push_bind(effective_before);
        }
        statement
            .push(" ORDER BY sequence LIMIT ")
            .push_bind(query.limit as i64);
        statement
            .build()
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(history_from_row)
            .collect()
    }

    /// Returns the target snapshot known at a recorded time or effective at a world-time.
    ///
    /// A returned `None` means the target did not yet exist or had been deleted.
    pub async fn target_state_at(
        &self,
        target_kind: &str,
        target_id: &str,
        scope: Option<&str>,
        recorded_at: Option<DateTime<Utc>>,
        effective_at: Option<DateTime<Utc>>,
    ) -> Result<Option<serde_json::Value>> {
        if recorded_at.is_some() && effective_at.is_some() {
            anyhow::bail!("choose either recorded_at or effective_at, not both");
        }
        let mut statement = QueryBuilder::<Sqlite>::new(
            "SELECT after_json FROM history_events WHERE target_kind = ",
        );
        statement
            .push_bind(target_kind)
            .push(" AND target_id = ")
            .push_bind(target_id);
        if let Some(scope) = scope {
            statement.push(" AND scope = ").push_bind(scope);
        }
        if let Some(recorded_at) = recorded_at {
            statement
                .push(" AND recorded_at <= ")
                .push_bind(recorded_at);
            statement.push(" ORDER BY sequence DESC");
        } else if let Some(effective_at) = effective_at {
            statement
                .push(" AND COALESCE(effective_at, recorded_at) <= ")
                .push_bind(effective_at);
            statement.push(" ORDER BY COALESCE(effective_at, recorded_at) DESC, sequence DESC");
        } else {
            statement.push(" ORDER BY sequence DESC");
        }
        statement.push(" LIMIT 1");
        let state: Option<Option<String>> = statement
            .build_query_scalar()
            .fetch_optional(&self.pool)
            .await?;
        state
            .flatten()
            .map(|json| serde_json::from_str(&json))
            .transpose()
            .map_err(Into::into)
    }

    pub async fn get_vector(&self, record_id: &str, space: &str) -> Result<Option<Vec<f32>>> {
        let blob: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT values_blob FROM vectors WHERE record_id = ? AND space = ?")
                .bind(record_id)
                .bind(space)
                .fetch_optional(&self.pool)
                .await?;
        blob.map(|blob| deserialize_vector(&blob)).transpose()
    }

    pub async fn list_records(&self, limit: usize, offset: usize) -> Result<Vec<Record>> {
        self.query_records(RecordQuery {
            filter: MetadataFilter::default(),
            text: None,
            limit,
            offset,
        })
        .await
    }

    /// Queries records by exact metadata equality and optional case-insensitive substring match
    /// over record ID and JSON payload, including records with zero vectors.
    pub async fn query_records(&self, query: RecordQuery) -> Result<Vec<Record>> {
        if query.limit == 0 {
            return Ok(Vec::new());
        }
        let mut statement = QueryBuilder::<Sqlite>::new(format!(
            "SELECT {RECORD_COLUMNS} FROM {RECORDS_WITH_TEXT} WHERE 1 = 1"
        ));
        push_metadata_filter(&mut statement, "r.id", &query.filter)?;
        // shortcut: SQLite LOWER/LIKE covers ASCII/code terms up to ~50k records; upgrade to FTS5 if tokenized Unicode ranking is needed.
        if let Some(needle) = query
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let pattern = format!("%{}%", escape_like(&needle.to_lowercase()));
            statement
                .push(" AND (LOWER(r.id) LIKE ")
                .push_bind(pattern.clone())
                .push(" ESCAPE '\\' OR LOWER(COALESCE(r.payload, '')) LIKE ")
                .push_bind(pattern)
                .push(" ESCAPE '\\')");
        }
        statement
            .push(" ORDER BY r.id LIMIT ")
            .push_bind(query.limit as i64)
            .push(" OFFSET ")
            .push_bind(query.offset as i64);
        statement
            .build()
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|row| record_from_row(&row))
            .collect()
    }

    pub async fn delete_record(&self, id: &str) -> Result<bool> {
        if self.get_record(id).await?.is_none() {
            return Ok(false);
        }
        self.commit_batch(
            None,
            WriteBatch {
                delete_records: vec![id.to_owned()],
                ..Default::default()
            },
        )
        .await
    }

    pub async fn delete_vector(&self, record_id: &str, space: &str) -> Result<bool> {
        if self.get_vector(record_id, space).await?.is_none() {
            return Ok(false);
        }
        self.commit_batch(
            None,
            WriteBatch {
                delete_vectors: vec![VectorRef {
                    record_id: record_id.to_owned(),
                    space: space.to_owned(),
                }],
                ..Default::default()
            },
        )
        .await
    }

    /// Vector-first nearest-neighbor retrieval. Filters are exact metadata equality constraints.
    pub async fn search(&self, query: VectorQuery) -> Result<Vec<SearchResult>> {
        let space = self
            .get_vector_space(&query.space)
            .await?
            .with_context(|| format!("unknown vector space '{}'", query.space))?;
        validate_vector(&space, &query.vector)?;
        if query.limit == 0 {
            return Ok(Vec::new());
        }

        // Filtering must be correct even when ANN candidate expansion would be insufficient.
        if !query.filter.is_empty()
            || !space.index.enabled
            || space.distance_metric != DistanceMetric::Cosine
        {
            return self.search_exact_with_space(&space, &query).await;
        }

        self.ensure_fresh_index(&space).await?;
        let neighbors = {
            let indexes = self.indexes.read().await;
            indexes
                .get(&space.name)
                .context("index was not loaded")?
                .search(&query.vector, query.limit)
        };
        let mut results = Vec::with_capacity(neighbors.len());
        for (id, ann_distance) in neighbors {
            if let Some(record) = self.get_record(&id).await? {
                results.push(SearchResult {
                    record,
                    distance: ann_distance,
                });
            }
        }
        Ok(results)
    }

    /// Exhaustive retrieval, useful for correctness checks and filtered queries.
    pub async fn search_exact(&self, query: VectorQuery) -> Result<Vec<SearchResult>> {
        let space = self
            .get_vector_space(&query.space)
            .await?
            .with_context(|| format!("unknown vector space '{}'", query.space))?;
        validate_vector(&space, &query.vector)?;
        self.search_exact_with_space(&space, &query).await
    }

    async fn search_exact_with_space(
        &self,
        space: &VectorSpace,
        query: &VectorQuery,
    ) -> Result<Vec<SearchResult>> {
        let mut statement = QueryBuilder::<Sqlite>::new(format!(
            "SELECT {RECORD_COLUMNS}, v.values_blob FROM vectors v \
             JOIN records r ON r.id = v.record_id \
             LEFT JOIN record_text t ON t.record_id = r.id WHERE v.space = "
        ));
        statement.push_bind(&space.name);
        push_metadata_filter(&mut statement, "v.record_id", &query.filter)?;
        let rows = statement.build().fetch_all(&self.pool).await?;
        let mut results = Vec::new();
        for row in rows {
            let record = record_from_row(&row)?;
            if !query.filter.matches(&record.metadata) {
                continue;
            }
            let blob: Vec<u8> = row.try_get("values_blob")?;
            let vector = deserialize_vector(&blob)?;
            results.push(SearchResult {
                distance: distance(space.distance_metric, &query.vector, &vector),
                record,
            });
        }
        results.sort_by(|left, right| {
            left.distance
                .total_cmp(&right.distance)
                .then_with(|| left.record.id.cmp(&right.record.id))
        });
        results.truncate(query.limit);
        Ok(results)
    }

    /// BM25-ranked full-text retrieval over record text. See [`TextQuery`].
    pub async fn text_search(&self, query: TextQuery) -> Result<Vec<TextSearchResult>> {
        let Some(expression) = fts_match_expression(&query.query) else {
            return Ok(Vec::new());
        };
        if query.limit == 0 {
            return Ok(Vec::new());
        }
        let mut statement = QueryBuilder::<Sqlite>::new(format!(
            "SELECT {RECORD_COLUMNS}, bm25(record_text_fts) AS rank \
             FROM record_text_fts JOIN record_text t ON t.id = record_text_fts.rowid \
             JOIN records r ON r.id = t.record_id WHERE record_text_fts MATCH "
        ));
        statement.push_bind(expression);
        push_metadata_filter(&mut statement, "r.id", &query.filter)?;
        statement
            .push(" ORDER BY rank, r.id LIMIT ")
            .push_bind(query.limit as i64);
        statement
            .build()
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|row| {
                let rank: f64 = row.try_get("rank")?;
                Ok(TextSearchResult {
                    record: record_from_row(&row)?,
                    score: -rank as f32,
                })
            })
            .collect()
    }

    /// Full-text plus vector retrieval fused with RRF. See [`HybridQuery`].
    pub async fn hybrid_search(&self, query: HybridQuery) -> Result<Vec<HybridSearchResult>> {
        if !(query.rrf_k.is_finite() && query.rrf_k > 0.0) {
            anyhow::bail!("rrf_k must be a positive finite number");
        }
        for weight in [query.text_weight, query.vector_weight] {
            if !(weight.is_finite() && weight >= 0.0) {
                anyhow::bail!("hybrid weights must be non-negative finite numbers");
            }
        }
        if query.text_weight == 0.0 && query.vector_weight == 0.0 {
            anyhow::bail!("at least one hybrid weight must be positive");
        }
        let vector_query = VectorQuery {
            space: query.space,
            vector: query.vector,
            limit: 0,
            filter: query.filter,
        };
        // Validate the vector even when the result limit makes the query empty.
        let space = self
            .get_vector_space(&vector_query.space)
            .await?
            .with_context(|| format!("unknown vector space '{}'", vector_query.space))?;
        validate_vector(&space, &vector_query.vector)?;
        if query.limit == 0 {
            return Ok(Vec::new());
        }
        let candidates = query
            .candidates
            .unwrap_or_else(|| query.limit.saturating_mul(4))
            .max(query.limit);
        let text_hits = if query.text_weight > 0.0 {
            self.text_search(TextQuery {
                query: query.text,
                limit: candidates,
                filter: vector_query.filter.clone(),
            })
            .await?
        } else {
            Vec::new()
        };
        let vector_hits = if query.vector_weight > 0.0 {
            self.search(VectorQuery {
                limit: candidates,
                ..vector_query
            })
            .await?
        } else {
            Vec::new()
        };

        let mut fused: HashMap<String, HybridSearchResult> = HashMap::new();
        for (index, hit) in text_hits.into_iter().enumerate() {
            let rank = index + 1;
            let entry = fused
                .entry(hit.record.id.clone())
                .or_insert_with(|| empty_hybrid_result(hit.record));
            entry.score += query.text_weight / (query.rrf_k + rank as f32);
            entry.text_rank = Some(rank);
            entry.text_score = Some(hit.score);
        }
        for (index, hit) in vector_hits.into_iter().enumerate() {
            let rank = index + 1;
            let entry = fused
                .entry(hit.record.id.clone())
                .or_insert_with(|| empty_hybrid_result(hit.record));
            entry.score += query.vector_weight / (query.rrf_k + rank as f32);
            entry.vector_rank = Some(rank);
            entry.distance = Some(hit.distance);
        }
        let mut results: Vec<_> = fused.into_values().collect();
        results.sort_by(|left, right| {
            right
                .score
                .total_cmp(&left.score)
                .then_with(|| left.record.id.cmp(&right.record.id))
        });
        results.truncate(query.limit);
        Ok(results)
    }

    /// Rebuilds derived ANN state and atomically swaps it into use when complete.
    pub async fn rebuild_index(&self, space_name: &str) -> Result<IndexStatus> {
        let space = self
            .get_vector_space(space_name)
            .await?
            .with_context(|| format!("unknown vector space '{space_name}'"))?;
        if !space.index.enabled {
            anyhow::bail!("indexing is disabled for vector space '{space_name}'");
        }
        if space.distance_metric != DistanceMetric::Cosine {
            anyhow::bail!(
                "HNSW currently supports cosine vector spaces; exact search remains available"
            );
        }
        self.build_current_index(&space).await?;
        self.index_status(space_name).await
    }

    /// Drops only process-local derived state. Persisted records and vectors are untouched.
    pub async fn drop_index(&self, space_name: &str) {
        self.indexes.write().await.remove(space_name);
    }

    pub async fn index_status(&self, space_name: &str) -> Result<IndexStatus> {
        let database_generation = self.generation(space_name).await?;
        let indexes = self.indexes.read().await;
        let loaded = indexes.get(space_name);
        let loaded_generation = loaded.map(VectorIndex::generation);
        Ok(IndexStatus {
            space: space_name.to_owned(),
            database_generation,
            loaded_generation,
            indexed_vectors: loaded.map_or(0, VectorIndex::len),
            stale: loaded_generation.is_some_and(|generation| generation != database_generation),
        })
    }

    pub async fn create_relation(&self, input: RelationInput) -> Result<Relation> {
        let relation = Relation {
            id: input.id.unwrap_or_else(|| Uuid::new_v4().to_string()),
            source_id: input.source_id.clone(),
            target_id: input.target_id.clone(),
            kind: input.kind.clone(),
            metadata: input.metadata.clone(),
            created_at: Utc::now(),
        };
        if relation.id.is_empty() || relation.kind.is_empty() {
            anyhow::bail!("relation id and kind cannot be empty");
        }
        self.commit_batch(
            None,
            WriteBatch {
                relations: vec![RelationInput {
                    id: Some(relation.id.clone()),
                    source_id: input.source_id,
                    target_id: input.target_id,
                    kind: input.kind,
                    metadata: input.metadata,
                }],
                ..Default::default()
            },
        )
        .await?;
        self.relations_for(&relation.source_id)
            .await?
            .into_iter()
            .find(|created| created.id == relation.id)
            .context("relation disappeared after commit")
    }

    pub async fn delete_relation(&self, id: &str) -> Result<bool> {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM relations WHERE id = ?)")
                .bind(id)
                .fetch_one(&self.pool)
                .await?;
        if !exists {
            return Ok(false);
        }
        self.commit_batch(
            None,
            WriteBatch {
                delete_relations: vec![id.to_owned()],
                ..Default::default()
            },
        )
        .await
    }

    pub async fn relations_for(&self, record_id: &str) -> Result<Vec<Relation>> {
        sqlx::query("SELECT id, source_id, target_id, kind, metadata, created_at FROM relations WHERE source_id = ? OR target_id = ? ORDER BY created_at, id")
            .bind(record_id)
            .bind(record_id)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(relation_from_row)
            .collect()
    }

    pub async fn all_relations(&self) -> Result<Vec<Relation>> {
        self.query_relations(RelationQuery::default()).await
    }

    /// Queries relations whose source and target records both satisfy `record_filter`,
    /// optionally restricted to specific relation `kinds`.
    pub async fn query_relations(&self, query: RelationQuery) -> Result<Vec<Relation>> {
        if query.limit == Some(0) {
            return Ok(Vec::new());
        }
        let mut statement = QueryBuilder::<Sqlite>::new(
            "SELECT id, source_id, target_id, kind, metadata, created_at FROM relations WHERE 1 = 1",
        );
        push_metadata_filter(&mut statement, "source_id", &query.record_filter)?;
        push_metadata_filter(&mut statement, "target_id", &query.record_filter)?;
        if !query.kinds.is_empty() {
            statement.push(" AND kind IN (");
            let mut separated = statement.separated(", ");
            for kind in &query.kinds {
                separated.push_bind(kind);
            }
            separated.push_unseparated(")");
        }
        statement.push(" ORDER BY created_at, id");
        if let Some(limit) = query.limit {
            statement.push(" LIMIT ").push_bind(limit as i64);
        }
        statement
            .build()
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(relation_from_row)
            .collect()
    }

    async fn ensure_fresh_index(&self, space: &VectorSpace) -> Result<()> {
        let generation = self.generation(&space.name).await?;
        if self
            .indexes
            .read()
            .await
            .get(&space.name)
            .is_some_and(|index| index.generation() == generation)
        {
            return Ok(());
        }
        self.build_current_index(space).await
    }

    async fn build_current_index(&self, space: &VectorSpace) -> Result<()> {
        // If another process writes during a rebuild, retry rather than publishing stale state.
        for _ in 0..3 {
            let generation = self.generation(&space.name).await?;
            let vectors = self.load_vectors(&space.name).await?;
            let index = VectorIndex::build(space.dimensions, &space.index, generation, vectors)?;
            if self.generation(&space.name).await? == generation {
                self.indexes.write().await.insert(space.name.clone(), index);
                return Ok(());
            }
        }
        anyhow::bail!(
            "vector space '{}' changed repeatedly while rebuilding its index",
            space.name
        )
    }

    async fn load_vectors(&self, space: &str) -> Result<Vec<(String, Vec<f32>)>> {
        let rows = sqlx::query(
            "SELECT record_id, values_blob FROM vectors WHERE space = ? ORDER BY record_id",
        )
        .bind(space)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let id: String = row.try_get("record_id")?;
                let blob: Vec<u8> = row.try_get("values_blob")?;
                Ok((id, deserialize_vector(&blob)?))
            })
            .collect()
    }

    async fn generation(&self, space: &str) -> Result<i64> {
        sqlx::query_scalar("SELECT generation FROM vector_spaces WHERE name = ?")
            .bind(space)
            .fetch_optional(&self.pool)
            .await?
            .with_context(|| format!("unknown vector space '{space}'"))
    }

    async fn space_map(&self) -> Result<HashMap<String, VectorSpace>> {
        Ok(self
            .list_vector_spaces()
            .await?
            .into_iter()
            .map(|space| (space.name.clone(), space))
            .collect())
    }
}

fn prepare_relations(
    inputs: impl Iterator<Item = RelationInput>,
) -> Result<Vec<(String, RelationInput)>> {
    inputs
        .map(|mut relation| {
            let id = relation
                .id
                .take()
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            if id.is_empty()
                || relation.kind.is_empty()
                || relation.source_id.is_empty()
                || relation.target_id.is_empty()
            {
                anyhow::bail!("relation ID, kind, source, and target cannot be empty");
            }
            relation.id = Some(id.clone());
            Ok((id, relation))
        })
        .collect()
}

async fn insert_relation(
    connection: &mut SqliteConnection,
    id: &str,
    relation: &RelationInput,
    now: DateTime<Utc>,
    upsert: bool,
) -> Result<()> {
    let sql = if upsert {
        "INSERT INTO relations(id, source_id, target_id, kind, metadata, created_at) VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET source_id=excluded.source_id, target_id=excluded.target_id, \
         kind=excluded.kind, metadata=excluded.metadata"
    } else {
        "INSERT INTO relations(id, source_id, target_id, kind, metadata, created_at) VALUES (?, ?, ?, ?, ?, ?)"
    };
    sqlx::query(sql)
        .bind(id)
        .bind(&relation.source_id)
        .bind(&relation.target_id)
        .bind(&relation.kind)
        .bind(serde_json::to_string(&relation.metadata)?)
        .bind(now)
        .execute(&mut *connection)
        .await?;
    Ok(())
}

async fn record_snapshot(
    connection: &mut SqliteConnection,
    id: &str,
) -> Result<Option<serde_json::Value>> {
    let row = sqlx::query(
        "SELECT id, payload, metadata, created_at, updated_at FROM records WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *connection)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let payload: Option<String> = row.try_get("payload")?;
    let metadata: String = row.try_get("metadata")?;
    let mut vectors = serde_json::Map::new();
    for vector in
        sqlx::query("SELECT space, values_blob FROM vectors WHERE record_id = ? ORDER BY space")
            .bind(id)
            .fetch_all(&mut *connection)
            .await?
    {
        let space: String = vector.try_get("space")?;
        let blob: Vec<u8> = vector.try_get("values_blob")?;
        vectors.insert(space, serde_json::json!({"sha256": digest_bytes(&blob)}));
    }
    let text: Option<String> =
        sqlx::query_scalar("SELECT text FROM record_text WHERE record_id = ?")
            .bind(id)
            .fetch_optional(&mut *connection)
            .await?;
    Ok(Some(serde_json::json!({
        "record": {
            "id": row.try_get::<String, _>("id")?,
            "payload": payload.map(|value| serde_json::from_str::<serde_json::Value>(&value)).transpose()?,
            "metadata": serde_json::from_str::<serde_json::Value>(&metadata)?,
            "text": text,
            "created_at": row.try_get::<String, _>("created_at")?,
            "updated_at": row.try_get::<String, _>("updated_at")?,
        },
        "vector_digests": vectors,
    })))
}

async fn relation_snapshot(
    connection: &mut SqliteConnection,
    id: &str,
) -> Result<Option<serde_json::Value>> {
    let row = sqlx::query(
        "SELECT id, source_id, target_id, kind, metadata, created_at FROM relations WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *connection)
    .await?;
    row.map(|row| {
        let metadata: String = row.try_get("metadata")?;
        Ok(serde_json::json!({
            "id": row.try_get::<String, _>("id")?,
            "source_id": row.try_get::<String, _>("source_id")?,
            "target_id": row.try_get::<String, _>("target_id")?,
            "kind": row.try_get::<String, _>("kind")?,
            "metadata": serde_json::from_str::<serde_json::Value>(&metadata)?,
            "created_at": row.try_get::<String, _>("created_at")?,
        }))
    })
    .transpose()
}

struct HistoryEventDraft<'a> {
    target_kind: &'a str,
    target_id: &'a str,
    operation: HistoryOperation,
    scope: Option<String>,
    provenance: &'a serde_json::Value,
    recorded_at: DateTime<Utc>,
    effective_at: Option<DateTime<Utc>>,
    before: Option<serde_json::Value>,
    after: Option<serde_json::Value>,
}

async fn append_history_event(
    connection: &mut SqliteConnection,
    event: HistoryEventDraft<'_>,
) -> Result<()> {
    let target_version: i64 = sqlx::query_scalar(
        "INSERT INTO target_versions(target_kind, target_id, version) VALUES (?, ?, 1) \
         ON CONFLICT(target_kind, target_id) DO UPDATE SET version = target_versions.version + 1 \
         RETURNING version",
    )
    .bind(event.target_kind)
    .bind(event.target_id)
    .fetch_one(&mut *connection)
    .await?;
    sqlx::query(
        "INSERT INTO history_events(event_id, target_kind, target_id, target_version, operation, scope, \
         provenance, recorded_at, effective_at, before_json, after_json) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(event.target_kind)
    .bind(event.target_id)
    .bind(target_version)
    .bind(operation_name(event.operation))
    .bind(event.scope)
    .bind(serde_json::to_string(event.provenance)?)
    .bind(event.recorded_at)
    .bind(event.effective_at)
    .bind(event.before.as_ref().map(serde_json::to_string).transpose()?)
    .bind(event.after.as_ref().map(serde_json::to_string).transpose()?)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

async fn backfill_history(pool: &SqlitePool) -> Result<()> {
    let mut transaction = pool.begin().await?;
    sqlx::query("UPDATE store_revision SET revision = revision WHERE singleton = 1")
        .execute(&mut *transaction)
        .await?;
    let recorded_at = Utc::now();
    let provenance = serde_json::json!({"actor": "system/unknown"});
    let record_ids: Vec<String> = sqlx::query_scalar("SELECT id FROM records ORDER BY id")
        .fetch_all(&mut *transaction)
        .await?;
    for id in record_ids {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM history_events WHERE target_kind = 'record' AND target_id = ?)",
        )
        .bind(&id)
        .fetch_one(&mut *transaction)
        .await?;
        if !exists {
            let snapshot = record_snapshot(&mut transaction, &id).await?;
            append_history_event(
                &mut transaction,
                HistoryEventDraft {
                    target_kind: "record",
                    target_id: &id,
                    operation: HistoryOperation::Create,
                    scope: snapshot_scope(snapshot.as_ref()),
                    provenance: &provenance,
                    recorded_at,
                    effective_at: None,
                    before: None,
                    after: snapshot,
                },
            )
            .await?;
        }
    }
    let relation_ids: Vec<String> = sqlx::query_scalar("SELECT id FROM relations ORDER BY id")
        .fetch_all(&mut *transaction)
        .await?;
    for id in relation_ids {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM history_events WHERE target_kind = 'relation' AND target_id = ?)",
        )
        .bind(&id)
        .fetch_one(&mut *transaction)
        .await?;
        if !exists {
            let snapshot = relation_snapshot(&mut transaction, &id).await?;
            append_history_event(
                &mut transaction,
                HistoryEventDraft {
                    target_kind: "relation",
                    target_id: &id,
                    operation: HistoryOperation::Create,
                    scope: snapshot_scope(snapshot.as_ref()),
                    provenance: &provenance,
                    recorded_at,
                    effective_at: None,
                    before: None,
                    after: snapshot,
                },
            )
            .await?;
        }
    }
    transaction.commit().await?;
    Ok(())
}

fn history_operation(
    requested: Option<HistoryOperation>,
    before_missing: bool,
    after_missing: bool,
) -> HistoryOperation {
    requested.unwrap_or(match (before_missing, after_missing) {
        (true, false) => HistoryOperation::Create,
        (false, true) => HistoryOperation::Delete,
        _ => HistoryOperation::Update,
    })
}

fn operation_name(operation: HistoryOperation) -> &'static str {
    match operation {
        HistoryOperation::Create => "create",
        HistoryOperation::Update => "update",
        HistoryOperation::Correct => "correct",
        HistoryOperation::Supersede => "supersede",
        HistoryOperation::Retract => "retract",
        HistoryOperation::Delete => "delete",
    }
}

fn parse_operation(value: &str) -> Result<HistoryOperation> {
    match value {
        "create" => Ok(HistoryOperation::Create),
        "update" => Ok(HistoryOperation::Update),
        "correct" => Ok(HistoryOperation::Correct),
        "supersede" => Ok(HistoryOperation::Supersede),
        "retract" => Ok(HistoryOperation::Retract),
        "delete" => Ok(HistoryOperation::Delete),
        _ => anyhow::bail!("unknown history operation '{value}'"),
    }
}

fn snapshot_scope(snapshot: Option<&serde_json::Value>) -> Option<String> {
    snapshot?
        .pointer("/record/metadata/scope")
        .or_else(|| snapshot?.pointer("/metadata/scope"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

fn digest_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut encoded = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut encoded, "{byte:02x}").expect("writing to a string cannot fail");
    }
    encoded
}

fn digest_json(value: &impl serde::Serialize) -> Result<String> {
    Ok(digest_bytes(&serde_json::to_vec(value)?))
}

fn history_from_row(row: &SqliteRow) -> Result<HistoryEvent> {
    let provenance: String = row.try_get("provenance")?;
    let before: Option<String> = row.try_get("before_json")?;
    let after: Option<String> = row.try_get("after_json")?;
    Ok(HistoryEvent {
        event_id: row.try_get("event_id")?,
        target_kind: row.try_get("target_kind")?,
        target_id: row.try_get("target_id")?,
        target_version: row.try_get("target_version")?,
        operation: parse_operation(&row.try_get::<String, _>("operation")?)?,
        scope: row.try_get("scope")?,
        provenance: serde_json::from_str(&provenance)?,
        recorded_at: row.try_get("recorded_at")?,
        effective_at: row.try_get("effective_at")?,
        before: before.map(|json| serde_json::from_str(&json)).transpose()?,
        after: after.map(|json| serde_json::from_str(&json)).transpose()?,
    })
}

fn push_metadata_filter(
    statement: &mut QueryBuilder<Sqlite>,
    id_column: &str,
    filter: &MetadataFilter,
) -> Result<()> {
    if filter.is_empty() {
        return Ok(());
    }
    statement
        .push(" AND ")
        .push(id_column)
        .push(" IN (SELECT record_id FROM record_metadata WHERE ");
    for (position, (key, value)) in filter.equals.iter().enumerate() {
        if position != 0 {
            statement.push(" OR ");
        }
        statement
            .push("(key = ")
            .push_bind(key.clone())
            .push(" AND value_json = ")
            .push_bind(serde_json::to_string(value)?)
            .push(")");
    }
    statement
        .push(" GROUP BY record_id HAVING COUNT(*) = ")
        .push_bind(filter.equals.len() as i64)
        .push(")");
    Ok(())
}

fn ensure_time_basis(
    recorded_at: Option<DateTime<Utc>>,
    effective_at: Option<DateTime<Utc>>,
) -> Result<()> {
    if recorded_at.is_some() && effective_at.is_some() {
        anyhow::bail!("choose either recorded_at or effective_at, not both");
    }
    Ok(())
}

fn push_history_order(
    statement: &mut QueryBuilder<Sqlite>,
    recorded_at: Option<DateTime<Utc>>,
    effective_at: Option<DateTime<Utc>>,
) {
    if recorded_at.is_some() {
        statement.push("sequence DESC");
    } else if effective_at.is_some() {
        statement.push("COALESCE(effective_at, recorded_at) DESC, sequence DESC");
    } else {
        statement.push("sequence DESC");
    }
}

fn push_history_filters(
    statement: &mut QueryBuilder<Sqlite>,
    scope: Option<&str>,
    recorded_at: Option<DateTime<Utc>>,
    effective_at: Option<DateTime<Utc>>,
) {
    if let Some(scope) = scope {
        statement.push(" AND scope = ").push_bind(scope);
    }
    if let Some(recorded_at) = recorded_at {
        statement
            .push(" AND recorded_at <= ")
            .push_bind(recorded_at);
    }
    if let Some(effective_at) = effective_at {
        statement
            .push(" AND COALESCE(effective_at, recorded_at) <= ")
            .push_bind(effective_at);
    }
}

fn empty_hybrid_result(record: Record) -> HybridSearchResult {
    HybridSearchResult {
        record,
        score: 0.0,
        text_rank: None,
        text_score: None,
        vector_rank: None,
        distance: None,
    }
}

/// Converts plain text into a safe FTS5 OR query of quoted letter/digit terms.
fn fts_match_expression(text: &str) -> Option<String> {
    const MAX_TERMS: usize = 64;
    let mut seen = HashSet::new();
    let terms: Vec<_> = text
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .map(str::to_lowercase)
        .filter(|term| seen.insert(term.clone()))
        .take(MAX_TERMS)
        .map(|term| format!("\"{term}\""))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" OR "))
}

fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

fn validate_space(space: &VectorSpace) -> Result<()> {
    if space.name.is_empty() {
        anyhow::bail!("vector space name cannot be empty");
    }
    if space.dimensions == 0 {
        anyhow::bail!("vector space dimensions must be greater than zero");
    }
    validate_index_config(&space.index)?;
    Ok(())
}

fn validate_index_config(config: &crate::IndexConfig) -> Result<()> {
    if !(2..=64).contains(&config.hnsw_m) {
        anyhow::bail!("hnsw_m must be between 2 and 64");
    }
    if config.hnsw_ef_construction == 0 || config.hnsw_ef_search == 0 {
        anyhow::bail!("HNSW ef values must be greater than zero");
    }
    Ok(())
}

fn validate_vector(space: &VectorSpace, values: &[f32]) -> Result<()> {
    if values.len() != space.dimensions {
        anyhow::bail!(
            "vector for space '{}' has {} dimensions; expected {}",
            space.name,
            values.len(),
            space.dimensions
        );
    }
    if values.iter().any(|value| !value.is_finite()) {
        anyhow::bail!("vectors must contain only finite values");
    }
    if space.normalization == Normalization::Unit {
        let norm = values.iter().map(|value| value * value).sum::<f32>().sqrt();
        if (norm - 1.0).abs() > 1e-3 {
            anyhow::bail!("vector for space '{}' must have unit norm", space.name);
        }
    }
    Ok(())
}

fn serialize_vector(values: &[f32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

fn deserialize_vector(blob: &[u8]) -> Result<Vec<f32>> {
    let (chunks, remainder) = blob.as_chunks::<4>();
    if !remainder.is_empty() {
        anyhow::bail!("corrupt persisted vector: byte length is not divisible by four");
    }
    Ok(chunks
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect())
}

fn vector_space_from_row(row: SqliteRow) -> Result<VectorSpace> {
    let dimensions: i64 = row.try_get("dimensions")?;
    Ok(VectorSpace {
        name: row.try_get("name")?,
        dimensions: usize::try_from(dimensions).context("invalid persisted vector dimensions")?,
        distance_metric: DistanceMetric::parse(row.try_get("distance_metric")?)?,
        normalization: Normalization::parse(row.try_get("normalization")?)?,
        index: serde_json::from_str(row.try_get("index_config")?)?,
    })
}

fn record_from_row(row: &SqliteRow) -> Result<Record> {
    let payload: Option<String> = row.try_get("payload")?;
    let metadata: String = row.try_get("metadata")?;
    Ok(Record {
        id: row.try_get("id")?,
        payload: payload
            .map(|value| serde_json::from_str(&value))
            .transpose()?,
        metadata: serde_json::from_str(&metadata)?,
        text: row.try_get("text")?,
        created_at: row.try_get::<DateTime<Utc>, _>("created_at")?,
        updated_at: row.try_get::<DateTime<Utc>, _>("updated_at")?,
    })
}

fn relation_from_row(row: SqliteRow) -> Result<Relation> {
    let metadata: String = row.try_get("metadata")?;
    Ok(Relation {
        id: row.try_get("id")?,
        source_id: row.try_get("source_id")?,
        target_id: row.try_get("target_id")?,
        kind: row.try_get("kind")?,
        metadata: serde_json::from_str(&metadata)?,
        created_at: row.try_get("created_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn database() -> (tempfile::TempDir, Database) {
        let directory = tempfile::tempdir().unwrap();
        let database = Database::open(directory.path().join("test.db"))
            .await
            .unwrap();
        database
            .create_vector_space(VectorSpace {
                name: "semantic".into(),
                dimensions: 3,
                distance_metric: DistanceMetric::Cosine,
                normalization: Normalization::Unit,
                index: Default::default(),
            })
            .await
            .unwrap();
        (directory, database)
    }

    fn input(id: &str, vector: [f32; 3], category: &str) -> RecordInput {
        RecordInput {
            id: Some(id.into()),
            payload: Some(json!({"text": id})),
            metadata: HashMap::from([("category".into(), json!(category))]),
            text: None,
            vectors: vec![NamedVector {
                space: "semantic".into(),
                values: vector.to_vec(),
            }],
        }
    }

    #[tokio::test]
    async fn exact_search_and_filtering_are_correct() {
        let (_directory, database) = database().await;
        database
            .put_records(vec![
                input("a", [1.0, 0.0, 0.0], "x"),
                input("b", [0.0, 1.0, 0.0], "y"),
            ])
            .await
            .unwrap();
        let results = database
            .search(VectorQuery {
                space: "semantic".into(),
                vector: vec![1.0, 0.0, 0.0],
                limit: 10,
                filter: MetadataFilter {
                    equals: HashMap::from([("category".into(), json!("x"))]),
                },
            })
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].record.id, "a");
        assert!(results[0].distance.abs() < 1e-6);
    }

    #[tokio::test]
    async fn query_records_and_scoped_relations_work_without_vectors() {
        let (_directory, database) = database().await;
        database
            .put_records(vec![
                RecordInput {
                    id: Some("term:p1:run_mode".into()),
                    payload: Some(
                        json!({"name": "run_mode", "synonyms": ["artifact_mode", "100% ready"]}),
                    ),
                    metadata: HashMap::from([
                        ("project_id".into(), json!("p1")),
                        ("kind".into(), json!("term")),
                    ]),
                    text: None,
                    vectors: vec![],
                },
                RecordInput {
                    id: Some("term:p1:runXmode".into()),
                    payload: Some(json!({"name": "runXmode"})),
                    metadata: HashMap::from([
                        ("project_id".into(), json!("p1")),
                        ("kind".into(), json!("term")),
                    ]),
                    text: None,
                    vectors: vec![],
                },
                RecordInput {
                    id: Some("spec:p1:v2".into()),
                    payload: Some(json!({"title": "Design Spec v2"})),
                    metadata: HashMap::from([
                        ("project_id".into(), json!("p1")),
                        ("kind".into(), json!("spec")),
                    ]),
                    text: None,
                    vectors: vec![],
                },
                RecordInput {
                    id: Some("term:p2:run_mode".into()),
                    payload: Some(json!({"name": "run_mode"})),
                    metadata: HashMap::from([
                        ("project_id".into(), json!("p2")),
                        ("kind".into(), json!("term")),
                    ]),
                    text: None,
                    vectors: vec![],
                },
            ])
            .await
            .unwrap();

        let p1_filter = MetadataFilter {
            equals: HashMap::from([("project_id".into(), json!("p1"))]),
        };

        // Escaped '_' and '%' must match literals rather than SQL LIKE wildcards.
        let literal_underscore = database
            .query_records(RecordQuery {
                filter: p1_filter.clone(),
                text: Some("RUN_MODE".into()),
                limit: 10,
                offset: 0,
            })
            .await
            .unwrap();
        assert_eq!(literal_underscore.len(), 1);
        assert_eq!(literal_underscore[0].id, "term:p1:run_mode");

        let literal_percent = database
            .query_records(RecordQuery {
                filter: p1_filter.clone(),
                text: Some("100%".into()),
                limit: 10,
                offset: 0,
            })
            .await
            .unwrap();
        assert_eq!(literal_percent.len(), 1);
        assert_eq!(literal_percent[0].id, "term:p1:run_mode");

        let paged = database
            .query_records(RecordQuery {
                filter: p1_filter.clone(),
                text: None,
                limit: 1,
                offset: 1,
            })
            .await
            .unwrap();
        assert_eq!(paged.len(), 1);
        assert_eq!(paged[0].id, "term:p1:runXmode");

        database
            .create_relation(RelationInput {
                id: Some("rel-p1-internal".into()),
                source_id: "spec:p1:v2".into(),
                target_id: "term:p1:run_mode".into(),
                kind: "defines".into(),
                metadata: Default::default(),
            })
            .await
            .unwrap();
        database
            .create_relation(RelationInput {
                id: Some("rel-p1-other-kind".into()),
                source_id: "spec:p1:v2".into(),
                target_id: "term:p1:runXmode".into(),
                kind: "mentions".into(),
                metadata: Default::default(),
            })
            .await
            .unwrap();
        database
            .create_relation(RelationInput {
                id: Some("rel-cross-project".into()),
                source_id: "spec:p1:v2".into(),
                target_id: "term:p2:run_mode".into(),
                kind: "defines".into(),
                metadata: Default::default(),
            })
            .await
            .unwrap();

        let scoped_relations = database
            .query_relations(RelationQuery {
                record_filter: p1_filter,
                kinds: vec!["defines".into()],
                limit: None,
            })
            .await
            .unwrap();
        assert_eq!(scoped_relations.len(), 1);
        assert_eq!(scoped_relations[0].id, "rel-p1-internal");
    }

    #[tokio::test]
    async fn updates_deletes_and_rebuilds_keep_stable_ids() {
        let (_directory, database) = database().await;
        database
            .put_record(input("stable", [1.0, 0.0, 0.0], "old"))
            .await
            .unwrap();
        database.rebuild_index("semantic").await.unwrap();
        database
            .put_record(input("stable", [0.0, 1.0, 0.0], "new"))
            .await
            .unwrap();
        assert!(database.index_status("semantic").await.unwrap().stale);
        let results = database
            .search(VectorQuery {
                space: "semantic".into(),
                vector: vec![0.0, 1.0, 0.0],
                limit: 1,
                filter: Default::default(),
            })
            .await
            .unwrap();
        assert_eq!(results[0].record.id, "stable");
        assert!(!database.index_status("semantic").await.unwrap().stale);
        database.drop_index("semantic").await;
        assert!(database.get_record("stable").await.unwrap().is_some());
        assert!(database.delete_record("stable").await.unwrap());
        assert!(database
            .search(VectorQuery {
                space: "semantic".into(),
                vector: vec![0.0, 1.0, 0.0],
                limit: 1,
                filter: Default::default()
            })
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn separate_process_handles_detect_stale_indexes_and_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("shared.db");
        let first = Database::open(&path).await.unwrap();
        first
            .create_vector_space(VectorSpace {
                name: "semantic".into(),
                dimensions: 3,
                distance_metric: DistanceMetric::Cosine,
                normalization: Normalization::Unit,
                index: Default::default(),
            })
            .await
            .unwrap();
        first
            .put_record(input("a", [1.0, 0.0, 0.0], "x"))
            .await
            .unwrap();
        first.rebuild_index("semantic").await.unwrap();
        let second = Database::open(&path).await.unwrap();
        second
            .put_record(input("b", [0.0, 1.0, 0.0], "x"))
            .await
            .unwrap();
        assert!(first.index_status("semantic").await.unwrap().stale);
        let found = first
            .search(VectorQuery {
                space: "semantic".into(),
                vector: vec![0.0, 1.0, 0.0],
                limit: 1,
                filter: Default::default(),
            })
            .await
            .unwrap();
        assert_eq!(found[0].record.id, "b");
        drop(first);
        let reopened = Database::open(&path).await.unwrap();
        assert_eq!(reopened.get_record("a").await.unwrap().unwrap().id, "a");
    }

    #[tokio::test]
    async fn competing_writers_complete_under_wal() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("writers.db");
        let first = Database::open(&path).await.unwrap();
        first
            .create_vector_space(VectorSpace {
                name: "semantic".into(),
                dimensions: 3,
                distance_metric: DistanceMetric::Cosine,
                normalization: Normalization::Unit,
                index: Default::default(),
            })
            .await
            .unwrap();
        let second = Database::open(&path).await.unwrap();
        let left = tokio::spawn(async move {
            for n in 0..25 {
                first
                    .put_record(input(&format!("left-{n}"), [1.0, 0.0, 0.0], "x"))
                    .await
                    .unwrap();
            }
        });
        let right = tokio::spawn(async move {
            for n in 0..25 {
                second
                    .put_record(input(&format!("right-{n}"), [0.0, 1.0, 0.0], "x"))
                    .await
                    .unwrap();
            }
        });
        left.await.unwrap();
        right.await.unwrap();
        let reopened = Database::open(&path).await.unwrap();
        assert_eq!(reopened.list_records(100, 0).await.unwrap().len(), 50);
    }

    #[tokio::test]
    async fn invalid_batch_rolls_back_before_writing() {
        let (_directory, database) = database().await;
        let error = database
            .put_records(vec![
                input("ok", [1.0, 0.0, 0.0], "x"),
                input("bad", [2.0, 0.0, 0.0], "x"),
            ])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("unit norm"));
        assert!(database.get_record("ok").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn vector_space_contracts_and_metrics_are_enforced() {
        let (_directory, database) = database().await;
        let invalid = input("wrong-dimensions", [1.0, 0.0, 0.0], "x");
        let mut invalid = invalid;
        invalid.vectors[0].values.pop();
        assert!(database
            .put_record(invalid)
            .await
            .unwrap_err()
            .to_string()
            .contains("dimensions"));

        database
            .create_vector_space(VectorSpace {
                name: "euclidean".into(),
                dimensions: 2,
                distance_metric: DistanceMetric::Euclidean,
                normalization: Normalization::None,
                index: Default::default(),
            })
            .await
            .unwrap();
        database
            .put_records(vec![
                RecordInput {
                    id: Some("near".into()),
                    vectors: vec![NamedVector {
                        space: "euclidean".into(),
                        values: vec![1.0, 1.0],
                    }],
                    ..Default::default()
                },
                RecordInput {
                    id: Some("far".into()),
                    vectors: vec![NamedVector {
                        space: "euclidean".into(),
                        values: vec![9.0, 9.0],
                    }],
                    ..Default::default()
                },
            ])
            .await
            .unwrap();
        let result = database
            .search(VectorQuery {
                space: "euclidean".into(),
                vector: vec![0.0, 0.0],
                limit: 1,
                filter: Default::default(),
            })
            .await
            .unwrap();
        assert_eq!(result[0].record.id, "near");
    }

    #[tokio::test]
    async fn index_configuration_changes_invalidate_derived_state() {
        let (_directory, database) = database().await;
        database
            .put_record(input("a", [1.0, 0.0, 0.0], "x"))
            .await
            .unwrap();
        database.rebuild_index("semantic").await.unwrap();
        let generation = database
            .index_status("semantic")
            .await
            .unwrap()
            .database_generation;
        database
            .update_index_config(
                "semantic",
                crate::IndexConfig {
                    hnsw_ef_search: 200,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let status = database.index_status("semantic").await.unwrap();
        assert!(status.database_generation > generation);
        assert_eq!(status.loaded_generation, None);
        database
            .search(VectorQuery {
                space: "semantic".into(),
                vector: vec![1.0, 0.0, 0.0],
                limit: 1,
                filter: Default::default(),
            })
            .await
            .unwrap();
        assert!(!database.index_status("semantic").await.unwrap().stale);
    }

    #[tokio::test]
    async fn hnsw_recall_tracks_exact_neighbors() {
        let (_directory, database) = database().await;
        let records = (0..200)
            .map(|number| {
                let angle = number as f32 * std::f32::consts::TAU / 200.0;
                input(
                    &format!("point-{number}"),
                    [angle.cos(), angle.sin(), 0.0],
                    "x",
                )
            })
            .collect();
        database.put_records(records).await.unwrap();
        let query = VectorQuery {
            space: "semantic".into(),
            vector: vec![0.0, 1.0, 0.0],
            limit: 10,
            filter: Default::default(),
        };
        let exact: HashSet<_> = database
            .search_exact(query.clone())
            .await
            .unwrap()
            .into_iter()
            .map(|result| result.record.id)
            .collect();
        let approximate = database.search(query).await.unwrap();
        let recalled = approximate
            .iter()
            .filter(|result| exact.contains(&result.record.id))
            .count();
        assert!(recalled >= 9, "Recall@10 was {recalled}/10");
    }

    #[tokio::test]
    async fn process_writer_helper() {
        let Ok(path) = std::env::var("KUIPERDB_TEST_WRITER_PATH") else {
            return;
        };
        let mode = std::env::var("KUIPERDB_TEST_WRITER_MODE").unwrap();
        let database = Database::open(path).await.unwrap();
        if mode == "crash" {
            let mut connection = database.pool().acquire().await.unwrap();
            sqlx::query("BEGIN IMMEDIATE")
                .execute(&mut *connection)
                .await
                .unwrap();
            sqlx::query("INSERT INTO records(id, metadata, created_at, updated_at) VALUES ('uncommitted', '{}', datetime('now'), datetime('now'))")
                .execute(&mut *connection).await.unwrap();
            std::process::exit(17);
        }
        for number in 0..20 {
            database
                .put_record(input(
                    &format!("{mode}-{number}"),
                    [1.0, 0.0, 0.0],
                    "process",
                ))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn competing_process_writers_and_crash_recovery() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("processes.db");
        let database = Database::open(&path).await.unwrap();
        database
            .create_vector_space(VectorSpace {
                name: "semantic".into(),
                dimensions: 3,
                distance_metric: DistanceMetric::Cosine,
                normalization: Normalization::Unit,
                index: Default::default(),
            })
            .await
            .unwrap();
        let executable = std::env::current_exe().unwrap();
        let spawn = |mode: &str| {
            std::process::Command::new(&executable)
                .args([
                    "--exact",
                    "store::tests::process_writer_helper",
                    "--nocapture",
                ])
                .env("KUIPERDB_TEST_WRITER_PATH", &path)
                .env("KUIPERDB_TEST_WRITER_MODE", mode)
                .spawn()
                .unwrap()
        };
        let left = spawn("left");
        let right = spawn("right");
        assert!(left.wait_with_output().unwrap().status.success());
        assert!(right.wait_with_output().unwrap().status.success());
        assert_eq!(database.list_records(100, 0).await.unwrap().len(), 40);

        let crashed = spawn("crash").wait_with_output().unwrap();
        assert_eq!(crashed.status.code(), Some(17));
        let reopened = Database::open(&path).await.unwrap();
        assert!(reopened.get_record("uncommitted").await.unwrap().is_none());
        reopened
            .put_record(input("after-crash", [1.0, 0.0, 0.0], "process"))
            .await
            .unwrap();
    }
}
