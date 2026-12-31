use anyhow::Result;
use chrono::{DateTime, Utc};
use kuiperdb_core::{
    Database, DistanceMetric, HistoryOperation, HistoryQuery, NamedVector, Normalization,
    RecordInput, RelationInput, VectorSpace, VersionedWriteBatch, WriteBatch,
};
use serde_json::json;

fn timestamp(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(&format!("{value}Z"))
        .unwrap()
        .with_timezone(&Utc)
}

fn record(id: &str, value: &str) -> RecordInput {
    RecordInput {
        id: Some(id.into()),
        payload: Some(json!({"value": value})),
        metadata: [("scope".into(), json!("workspace-a"))].into(),
        text: Some(value.into()),
        ..Default::default()
    }
}

fn versioned(batch: WriteBatch) -> VersionedWriteBatch {
    VersionedWriteBatch {
        batch,
        scope: Some("workspace-a".into()),
        provenance: json!({"actor": "test-client", "method": "fixture"}),
        operation: None,
        effective_at: None,
        idempotency_key: None,
    }
}

#[tokio::test]
async fn versioned_batches_keep_scoped_snapshots_and_idempotent_replays() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("db")).await?;
    let mut initial = versioned(WriteBatch {
        records: vec![record("claim:one", "old")],
        ..Default::default()
    });
    initial.effective_at = Some(timestamp("2026-01-01T00:00:00"));
    let revision = db.revision().await?;
    initial.idempotency_key = Some("create-once".into());
    assert!(
        db.commit_versioned_batch(Some(revision), initial.clone())
            .await?
    );
    assert!(db.commit_versioned_batch(Some(revision), initial).await?);

    let created = db
        .history(HistoryQuery {
            target_kind: Some("record".into()),
            target_id: Some("claim:one".into()),
            scope: Some("workspace-a".into()),
            ..Default::default()
        })
        .await?;
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].target_version, 1);
    assert_eq!(created[0].operation, HistoryOperation::Create);
    assert_eq!(created[0].provenance["actor"], "test-client");
    assert_eq!(
        created[0].after.as_ref().unwrap()["record"]["payload"]["value"],
        "old"
    );

    let corrected = VersionedWriteBatch {
        batch: WriteBatch {
            records: vec![record("claim:one", "corrected")],
            ..Default::default()
        },
        operation: Some(HistoryOperation::Correct),
        effective_at: Some(timestamp("2026-01-02 00:00:00")),
        idempotency_key: Some("correct-once".into()),
        ..versioned(WriteBatch::default())
    };
    assert!(db.commit_versioned_batch(None, corrected).await?);
    let events = db
        .history(HistoryQuery {
            target_kind: Some("record".into()),
            target_id: Some("claim:one".into()),
            scope: Some("workspace-a".into()),
            ..Default::default()
        })
        .await?;
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].target_version, 2);
    assert_eq!(events[1].operation, HistoryOperation::Correct);
    assert_eq!(
        events[1].before.as_ref().unwrap()["record"]["payload"]["value"],
        "old"
    );
    assert_eq!(
        events[1].after.as_ref().unwrap()["record"]["payload"]["value"],
        "corrected"
    );

    let known_then = db
        .target_state_at(
            "record",
            "claim:one",
            Some("workspace-a"),
            Some(events[0].recorded_at),
            None,
        )
        .await?;
    assert_eq!(known_then.unwrap()["record"]["payload"]["value"], "old");
    let effective_then = db
        .target_state_at(
            "record",
            "claim:one",
            Some("workspace-a"),
            None,
            Some(timestamp("2026-01-01 00:00:00")),
        )
        .await?;
    assert_eq!(effective_then.unwrap()["record"]["payload"]["value"], "old");
    let records_as_of = db
        .records_as_of(
            Some("workspace-a"),
            None,
            Some(timestamp("2026-01-01T00:00:00")),
        )
        .await?;
    assert_eq!(
        records_as_of[0].record.payload.as_ref().unwrap()["value"],
        "old"
    );
    let records_after_correction = db
        .records_as_of(
            Some("workspace-a"),
            None,
            Some(timestamp("2026-01-02T00:00:00")),
        )
        .await?;
    assert_eq!(
        records_after_correction[0].record.payload.as_ref().unwrap()["value"],
        "corrected"
    );
    assert!(db
        .commit_versioned_batch(
            None,
            VersionedWriteBatch {
                batch: WriteBatch::default(),
                idempotency_key: Some("create-once".into()),
                ..versioned(WriteBatch::default())
            },
        )
        .await
        .is_err());
    Ok(())
}

#[tokio::test]
async fn relation_upserts_and_record_cascades_are_historically_replayable() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("db")).await?;
    let edge = RelationInput {
        id: Some("edge:one".into()),
        source_id: "entity:a".into(),
        target_id: "entity:b".into(),
        kind: "depends_on".into(),
        metadata: [("scope".into(), json!("workspace-a"))].into(),
    };
    db.commit_batch(
        None,
        WriteBatch {
            records: vec![record("entity:a", "A"), record("entity:b", "B")],
            relations: vec![edge.clone()],
            ..Default::default()
        },
    )
    .await?;
    let mut updated = edge.clone();
    updated.kind = "blocked_by".into();
    db.commit_batch(
        None,
        WriteBatch {
            upsert_relations: vec![updated],
            ..Default::default()
        },
    )
    .await?;
    assert_eq!(db.all_relations().await?[0].kind, "blocked_by");

    assert!(db.delete_record("entity:a").await?);
    assert!(db.all_relations().await?.is_empty());
    let history = db
        .history(HistoryQuery {
            target_kind: Some("relation".into()),
            target_id: Some("edge:one".into()),
            scope: Some("workspace-a".into()),
            ..Default::default()
        })
        .await?;
    assert_eq!(history.len(), 3);
    assert_eq!(history[0].target_version, 1);
    assert_eq!(history[1].target_version, 2);
    assert_eq!(history[1].after.as_ref().unwrap()["kind"], "blocked_by");
    assert_eq!(history[2].operation, HistoryOperation::Delete);
    assert_eq!(history[2].before.as_ref().unwrap()["source_id"], "entity:a");
    assert!(history[2].after.is_none());
    let at_creation = db
        .relations_as_of(Some("workspace-a"), Some(history[0].recorded_at), None)
        .await?;
    assert_eq!(at_creation.len(), 1);
    assert_eq!(at_creation[0].relation.kind, "depends_on");
    let after_upsert = db
        .relations_as_of(Some("workspace-a"), Some(history[1].recorded_at), None)
        .await?;
    assert_eq!(after_upsert[0].relation.kind, "blocked_by");
    let after_deletion = db
        .relations_as_of(Some("workspace-a"), Some(history[2].recorded_at), None)
        .await?;
    assert!(after_deletion.is_empty());
    Ok(())
}

#[tokio::test]
async fn failed_batch_rolls_back_history_with_data_and_revision() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("db")).await?;
    let revision = db.revision().await?;
    let result = db
        .commit_batch(
            Some(revision),
            WriteBatch {
                records: vec![record("entity:a", "A")],
                relations: vec![RelationInput {
                    id: Some("edge:bad".into()),
                    source_id: "entity:a".into(),
                    target_id: "missing".into(),
                    kind: "depends_on".into(),
                    metadata: Default::default(),
                }],
                ..Default::default()
            },
        )
        .await;
    assert!(result.is_err());
    assert_eq!(db.revision().await?, revision);
    assert!(db.get_record("entity:a").await?.is_none());
    assert!(db.history(HistoryQuery::default()).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn opening_v1_database_seeds_unknown_provenance_baseline() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let db = Database::open(&path).await?;
    db.put_record(record("entity:legacy", "preserved")).await?;
    sqlx::raw_sql(
        "DELETE FROM history_events;
         DELETE FROM target_versions;
         PRAGMA user_version = 1;",
    )
    .execute(db.pool())
    .await?;
    drop(db);

    let migrated = Database::open(&path).await?;
    let history = migrated.history(HistoryQuery::default()).await?;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].target_id, "entity:legacy");
    assert_eq!(history[0].provenance["actor"], "system/unknown");
    assert_eq!(history[0].operation, HistoryOperation::Create);
    Ok(())
}

#[tokio::test]
async fn vector_writes_and_both_delete_routes_append_record_digests() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("db")).await?;
    db.create_vector_space(VectorSpace {
        name: "test-embedding".into(),
        dimensions: 2,
        distance_metric: DistanceMetric::Cosine,
        normalization: Normalization::Unit,
        index: Default::default(),
    })
    .await?;
    let input = RecordInput {
        vectors: vec![NamedVector {
            space: "test-embedding".into(),
            values: vec![1.0, 0.0],
        }],
        ..record("entity:vector", "embedded")
    };
    db.put_record(input).await?;
    let first = db
        .history(HistoryQuery {
            target_kind: Some("record".into()),
            target_id: Some("entity:vector".into()),
            ..Default::default()
        })
        .await?;
    let digest = first[0].after.as_ref().unwrap()["vector_digests"]["test-embedding"]["sha256"]
        .as_str()
        .unwrap();
    assert_eq!(digest.len(), 64);

    assert!(db.delete_vector("entity:vector", "test-embedding").await?);
    db.put_record(RecordInput {
        vectors: vec![NamedVector {
            space: "test-embedding".into(),
            values: vec![0.0, 1.0],
        }],
        ..record("entity:vector", "embedded again")
    })
    .await?;
    assert!(db.delete_vector_space("test-embedding").await?);
    let events = db
        .history(HistoryQuery {
            target_kind: Some("record".into()),
            target_id: Some("entity:vector".into()),
            ..Default::default()
        })
        .await?;
    assert_eq!(events.len(), 4);
    assert!(events[1].after.as_ref().unwrap()["vector_digests"]
        .get("test-embedding")
        .is_none());
    assert!(events[3].after.as_ref().unwrap()["vector_digests"]
        .get("test-embedding")
        .is_none());
    Ok(())
}
