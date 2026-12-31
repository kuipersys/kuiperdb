use anyhow::Result;
use kuiperdb_core::{
    Database, DistanceMetric, HybridQuery, IndexConfig, NamedVector, Normalization, RecordInput,
    TextQuery, VectorSpace,
};
use serde_json::json;

async fn database() -> Result<(tempfile::TempDir, Database)> {
    let directory = tempfile::tempdir()?;
    let db = Database::open(directory.path().join("hybrid.db")).await?;
    db.create_vector_space(VectorSpace {
        name: "semantic".into(),
        dimensions: 2,
        distance_metric: DistanceMetric::Cosine,
        normalization: Normalization::Unit,
        // Exact vector ranks keep these small fusion fixtures deterministic.
        index: IndexConfig {
            enabled: false,
            ..Default::default()
        },
    })
    .await?;
    Ok((directory, db))
}

fn record(id: &str, text: &str, vector: [f32; 2], kind: &str) -> RecordInput {
    RecordInput {
        id: Some(id.into()),
        metadata: [("kind".into(), json!(kind))].into(),
        text: Some(text.into()),
        vectors: vec![NamedVector {
            space: "semantic".into(),
            values: vector.to_vec(),
        }],
        ..Default::default()
    }
}

async fn text_ids(db: &Database, query: &str) -> Result<Vec<String>> {
    Ok(db
        .text_search(TextQuery {
            query: query.into(),
            limit: 10,
            filter: Default::default(),
        })
        .await?
        .into_iter()
        .map(|hit| hit.record.id)
        .collect())
}

#[tokio::test]
async fn text_search_stems_ranks_filters_and_treats_input_as_plain_text() -> Result<()> {
    let (_directory, db) = database().await?;
    db.put_records(vec![
        record(
            "fox",
            "A red fox hunts mice near the barn",
            [1.0, 0.0],
            "animal",
        ),
        record(
            "foxes",
            "Foxes and fox kits; foxes everywhere",
            [1.0, 0.0],
            "animal",
        ),
        record("barn", "The old barn stores hay", [0.0, 1.0], "place"),
    ])
    .await?;

    let hits = db
        .text_search(TextQuery {
            query: "FOX?".into(),
            limit: 10,
            filter: Default::default(),
        })
        .await?;
    assert_eq!(
        hits.iter()
            .map(|hit| hit.record.id.as_str())
            .collect::<Vec<_>>(),
        ["foxes", "fox"]
    );
    assert!(hits[0].score > hits[1].score);
    assert_eq!(
        hits[1].record.text.as_deref(),
        Some("A red fox hunts mice near the barn")
    );

    let places = db
        .text_search(TextQuery {
            query: "barn".into(),
            limit: 10,
            filter: kuiperdb_core::MetadataFilter {
                equals: [("kind".into(), json!("place"))].into(),
            },
        })
        .await?;
    assert_eq!(places.len(), 1);
    assert_eq!(places[0].record.id, "barn");

    // FTS5 operators and syntax characters are not interpreted.
    let mut ids = text_ids(&db, r#"hay" NEAR(barn* -"#).await?;
    ids.sort();
    assert_eq!(ids, ["barn", "fox"]);
    assert!(text_ids(&db, "?! -- ()").await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn text_index_follows_record_replacement_and_deletion() -> Result<()> {
    let (_directory, db) = database().await?;
    db.put_record(record("a", "lighthouse keeper", [1.0, 0.0], "x"))
        .await?;
    db.put_record(record("a", "harbor master", [1.0, 0.0], "x"))
        .await?;
    assert!(text_ids(&db, "lighthouse").await?.is_empty());
    assert_eq!(text_ids(&db, "harbor").await?, ["a"]);

    db.put_record(RecordInput {
        text: None,
        ..record("a", "", [1.0, 0.0], "x")
    })
    .await?;
    assert!(text_ids(&db, "harbor").await?.is_empty());
    assert_eq!(db.get_record("a").await?.unwrap().text, None);

    db.put_record(record("b", "ferry captain", [1.0, 0.0], "x"))
        .await?;
    assert!(db.delete_record("b").await?);
    assert!(text_ids(&db, "ferry").await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn hybrid_search_fuses_text_and_vector_ranks() -> Result<()> {
    let (_directory, db) = database().await?;
    db.put_records(vec![
        record("both", "ancient dragon lair", [1.0, 0.0], "x"),
        record("text-only", "dragon statue", [-1.0, 0.0], "x"),
        record("vector-only", "a quiet meadow", [1.0, 0.0], "x"),
        record("neither", "busy market", [0.0, 1.0], "x"),
    ])
    .await?;
    let hits = db
        .hybrid_search(HybridQuery {
            text: "dragon".into(),
            space: "semantic".into(),
            vector: vec![1.0, 0.0],
            limit: 3,
            filter: Default::default(),
            candidates: Some(3),
            rrf_k: 60.0,
            text_weight: 1.0,
            vector_weight: 1.0,
        })
        .await?;
    let ids: Vec<_> = hits.iter().map(|hit| hit.record.id.as_str()).collect();
    assert_eq!(ids[0], "both");
    assert_eq!(
        ids[1..]
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        ["text-only", "vector-only"].into()
    );
    assert!(hits[0].text_rank.is_some() && hits[0].vector_rank.is_some());
    let text_only = hits
        .iter()
        .find(|hit| hit.record.id == "text-only")
        .unwrap();
    assert_eq!((text_only.vector_rank, text_only.distance), (None, None));
    assert!(text_only.text_score.is_some());

    let vector_only = db
        .hybrid_search(HybridQuery {
            text: "dragon".into(),
            space: "semantic".into(),
            vector: vec![1.0, 0.0],
            limit: 10,
            filter: Default::default(),
            candidates: None,
            rrf_k: 60.0,
            text_weight: 0.0,
            vector_weight: 1.0,
        })
        .await?;
    assert!(vector_only.iter().all(|hit| hit.text_rank.is_none()));
    Ok(())
}

#[tokio::test]
async fn opening_a_pre_text_database_adds_text_search() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("old.db");
    {
        let db = Database::open(&path).await?;
        db.put_record(RecordInput {
            id: Some("existing".into()),
            ..Default::default()
        })
        .await?;
        sqlx::raw_sql(
            "DROP TRIGGER record_text_fts_insert; DROP TRIGGER record_text_fts_delete; \
             DROP TRIGGER record_text_fts_update; DROP TABLE record_text_fts; DROP TABLE record_text;",
        )
        .execute(db.pool())
        .await?;
    }
    let db = Database::open(&path).await?;
    assert_eq!(db.get_record("existing").await?.unwrap().text, None);
    db.put_record(RecordInput {
        id: Some("existing".into()),
        text: Some("migrated record".into()),
        ..Default::default()
    })
    .await?;
    assert_eq!(text_ids(&db, "migrated").await?, ["existing"]);
    Ok(())
}
