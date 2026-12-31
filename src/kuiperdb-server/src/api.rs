use actix_web::{delete, get, post, put, web, HttpResponse, Responder};
use chrono::{DateTime, Utc};
use kuiperdb_core::{
    Database, HistoryQuery, HybridQuery, IndexConfig, RecordInput, RecordQuery, RelationInput,
    RelationQuery, TextQuery, VectorQuery, VectorSpace, VersionedWriteBatch, WriteBatch,
};
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub struct AppState {
    pub database: Database,
}

fn internal(error: anyhow::Error) -> actix_web::Error {
    actix_web::error::ErrorInternalServerError(error.to_string())
}

/// For point-in-time reads, where the common failure is an invalid time basis.
fn bad_request(error: anyhow::Error) -> actix_web::Error {
    actix_web::error::ErrorBadRequest(error.to_string())
}

#[get("/health")]
async fn health() -> impl Responder {
    HttpResponse::Ok().json(serde_json::json!({"status": "ok"}))
}

#[get("/revision")]
async fn revision(state: web::Data<AppState>) -> actix_web::Result<impl Responder> {
    let revision = state.database.revision().await.map_err(internal)?;
    Ok(HttpResponse::Ok().json(serde_json::json!({"revision": revision})))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ConditionalBatch {
    #[serde(default)]
    expected_revision: Option<i64>,
    #[serde(flatten)]
    batch: WriteBatch,
}

#[post("/batch")]
async fn commit_batch(
    state: web::Data<AppState>,
    body: web::Json<ConditionalBatch>,
) -> actix_web::Result<impl Responder> {
    let input = body.into_inner();
    let committed = state
        .database
        .commit_batch(input.expected_revision, input.batch)
        .await
        .map_err(internal)?;
    if committed {
        Ok(HttpResponse::Ok().json(serde_json::json!({"committed": true})))
    } else {
        Ok(HttpResponse::Conflict().json(serde_json::json!({"committed": false})))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ConditionalVersionedBatch {
    #[serde(default)]
    expected_revision: Option<i64>,
    #[serde(flatten)]
    versioned: VersionedWriteBatch,
}

#[post("/batch/versioned")]
async fn commit_versioned_batch(
    state: web::Data<AppState>,
    body: web::Json<ConditionalVersionedBatch>,
) -> actix_web::Result<impl Responder> {
    let input = body.into_inner();
    let committed = state
        .database
        .commit_versioned_batch(input.expected_revision, input.versioned)
        .await
        .map_err(internal)?;
    if committed {
        Ok(HttpResponse::Ok().json(serde_json::json!({"committed": true})))
    } else {
        Ok(HttpResponse::Conflict().json(serde_json::json!({"committed": false})))
    }
}

#[post("/spaces")]
async fn create_space(
    state: web::Data<AppState>,
    body: web::Json<VectorSpace>,
) -> actix_web::Result<impl Responder> {
    state
        .database
        .create_vector_space(body.into_inner())
        .await
        .map_err(internal)?;
    Ok(HttpResponse::Created().finish())
}

#[get("/spaces")]
async fn list_spaces(state: web::Data<AppState>) -> actix_web::Result<impl Responder> {
    Ok(web::Json(
        state
            .database
            .list_vector_spaces()
            .await
            .map_err(internal)?,
    ))
}

#[delete("/spaces/{name}")]
async fn delete_space(
    state: web::Data<AppState>,
    name: web::Path<String>,
) -> actix_web::Result<impl Responder> {
    if state
        .database
        .delete_vector_space(&name)
        .await
        .map_err(internal)?
    {
        Ok(HttpResponse::NoContent().finish())
    } else {
        Ok(HttpResponse::NotFound().finish())
    }
}

#[post("/records")]
async fn put_record(
    state: web::Data<AppState>,
    body: web::Json<RecordInput>,
) -> actix_web::Result<impl Responder> {
    Ok(HttpResponse::Created().json(
        state
            .database
            .put_record(body.into_inner())
            .await
            .map_err(internal)?,
    ))
}

#[post("/records/bulk")]
async fn put_records(
    state: web::Data<AppState>,
    body: web::Json<Vec<RecordInput>>,
) -> actix_web::Result<impl Responder> {
    Ok(HttpResponse::Created().json(
        state
            .database
            .put_records(body.into_inner())
            .await
            .map_err(internal)?,
    ))
}

#[get("/records/{id}")]
async fn get_record(
    state: web::Data<AppState>,
    id: web::Path<String>,
) -> actix_web::Result<impl Responder> {
    match state.database.get_record(&id).await.map_err(internal)? {
        Some(record) => Ok(HttpResponse::Ok().json(record)),
        None => Ok(HttpResponse::NotFound().finish()),
    }
}

#[derive(Deserialize)]
struct Page {
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default)]
    offset: usize,
}
fn default_limit() -> usize {
    100
}

#[get("/records")]
async fn list_records(
    state: web::Data<AppState>,
    page: web::Query<Page>,
) -> actix_web::Result<impl Responder> {
    Ok(web::Json(
        state
            .database
            .list_records(page.limit.min(10_000), page.offset)
            .await
            .map_err(internal)?,
    ))
}

#[post("/records/query")]
async fn query_records(
    state: web::Data<AppState>,
    body: web::Json<RecordQuery>,
) -> actix_web::Result<impl Responder> {
    let mut query = body.into_inner();
    query.limit = query.limit.min(10_000);
    Ok(web::Json(
        state
            .database
            .query_records(query)
            .await
            .map_err(internal)?,
    ))
}

#[delete("/records/{id}")]
async fn delete_record(
    state: web::Data<AppState>,
    id: web::Path<String>,
) -> actix_web::Result<impl Responder> {
    if state.database.delete_record(&id).await.map_err(internal)? {
        Ok(HttpResponse::NoContent().finish())
    } else {
        Ok(HttpResponse::NotFound().finish())
    }
}

#[post("/search")]
async fn search(
    state: web::Data<AppState>,
    body: web::Json<VectorQuery>,
) -> actix_web::Result<impl Responder> {
    Ok(web::Json(
        state
            .database
            .search(body.into_inner())
            .await
            .map_err(internal)?,
    ))
}

#[post("/search/exact")]
async fn search_exact(
    state: web::Data<AppState>,
    body: web::Json<VectorQuery>,
) -> actix_web::Result<impl Responder> {
    Ok(web::Json(
        state
            .database
            .search_exact(body.into_inner())
            .await
            .map_err(internal)?,
    ))
}

#[post("/search/text")]
async fn search_text(
    state: web::Data<AppState>,
    body: web::Json<TextQuery>,
) -> actix_web::Result<impl Responder> {
    let mut query = body.into_inner();
    query.limit = query.limit.min(10_000);
    Ok(web::Json(
        state.database.text_search(query).await.map_err(internal)?,
    ))
}

#[post("/search/hybrid")]
async fn search_hybrid(
    state: web::Data<AppState>,
    body: web::Json<HybridQuery>,
) -> actix_web::Result<impl Responder> {
    let mut query = body.into_inner();
    query.limit = query.limit.min(10_000);
    Ok(web::Json(
        state
            .database
            .hybrid_search(query)
            .await
            .map_err(internal)?,
    ))
}

#[post("/history")]
async fn history(
    state: web::Data<AppState>,
    body: web::Json<HistoryQuery>,
) -> actix_web::Result<impl Responder> {
    let mut query = body.into_inner();
    query.limit = query.limit.min(10_000);
    Ok(web::Json(
        state.database.history(query).await.map_err(internal)?,
    ))
}

/// Selects a point in time: what was recorded by `recorded_at`, or what was
/// effective at `effective_at`. Supply at most one; neither means current.
#[derive(Debug, Default, Deserialize)]
struct AsOf {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    recorded_at: Option<DateTime<Utc>>,
    #[serde(default)]
    effective_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
struct TargetStateQuery {
    target_kind: String,
    target_id: String,
    #[serde(flatten)]
    as_of: AsOf,
}

#[post("/history/state")]
async fn target_state(
    state: web::Data<AppState>,
    body: web::Json<TargetStateQuery>,
) -> actix_web::Result<impl Responder> {
    let query = body.into_inner();
    let snapshot = state
        .database
        .target_state_at(
            &query.target_kind,
            &query.target_id,
            query.as_of.scope.as_deref(),
            query.as_of.recorded_at,
            query.as_of.effective_at,
        )
        .await
        .map_err(bad_request)?;
    Ok(HttpResponse::Ok().json(serde_json::json!({"state": snapshot})))
}

#[post("/records/as-of")]
async fn records_as_of(
    state: web::Data<AppState>,
    body: web::Json<AsOf>,
) -> actix_web::Result<impl Responder> {
    let query = body.into_inner();
    Ok(web::Json(
        state
            .database
            .records_as_of(
                query.scope.as_deref(),
                query.recorded_at,
                query.effective_at,
            )
            .await
            .map_err(bad_request)?,
    ))
}

#[post("/relations/as-of")]
async fn relations_as_of(
    state: web::Data<AppState>,
    body: web::Json<AsOf>,
) -> actix_web::Result<impl Responder> {
    let query = body.into_inner();
    Ok(web::Json(
        state
            .database
            .relations_as_of(
                query.scope.as_deref(),
                query.recorded_at,
                query.effective_at,
            )
            .await
            .map_err(bad_request)?,
    ))
}

#[post("/relations")]
async fn create_relation(
    state: web::Data<AppState>,
    body: web::Json<RelationInput>,
) -> actix_web::Result<impl Responder> {
    Ok(HttpResponse::Created().json(
        state
            .database
            .create_relation(body.into_inner())
            .await
            .map_err(internal)?,
    ))
}

#[post("/relations/query")]
async fn query_relations(
    state: web::Data<AppState>,
    body: web::Json<RelationQuery>,
) -> actix_web::Result<impl Responder> {
    let mut query = body.into_inner();
    if let Some(limit) = query.limit {
        query.limit = Some(limit.min(50_000));
    }
    Ok(web::Json(
        state
            .database
            .query_relations(query)
            .await
            .map_err(internal)?,
    ))
}

#[get("/records/{id}/relations")]
async fn relations_for(
    state: web::Data<AppState>,
    id: web::Path<String>,
) -> actix_web::Result<impl Responder> {
    Ok(web::Json(
        state.database.relations_for(&id).await.map_err(internal)?,
    ))
}

#[delete("/relations/{id}")]
async fn delete_relation(
    state: web::Data<AppState>,
    id: web::Path<String>,
) -> actix_web::Result<impl Responder> {
    if state
        .database
        .delete_relation(&id)
        .await
        .map_err(internal)?
    {
        Ok(HttpResponse::NoContent().finish())
    } else {
        Ok(HttpResponse::NotFound().finish())
    }
}

#[post("/spaces/{name}/index/rebuild")]
async fn rebuild_index(
    state: web::Data<AppState>,
    name: web::Path<String>,
) -> actix_web::Result<impl Responder> {
    Ok(web::Json(
        state
            .database
            .rebuild_index(&name)
            .await
            .map_err(internal)?,
    ))
}

#[get("/spaces/{name}/index")]
async fn index_status(
    state: web::Data<AppState>,
    name: web::Path<String>,
) -> actix_web::Result<impl Responder> {
    Ok(web::Json(
        state.database.index_status(&name).await.map_err(internal)?,
    ))
}

#[put("/spaces/{name}/index")]
async fn update_index_config(
    state: web::Data<AppState>,
    name: web::Path<String>,
    body: web::Json<IndexConfig>,
) -> actix_web::Result<impl Responder> {
    state
        .database
        .update_index_config(&name, body.into_inner())
        .await
        .map_err(internal)?;
    Ok(HttpResponse::NoContent().finish())
}

pub fn configure(config: &mut web::ServiceConfig) {
    config
        .service(health)
        .service(revision)
        .service(commit_batch)
        .service(commit_versioned_batch)
        .service(create_space)
        .service(list_spaces)
        .service(delete_space)
        .service(put_record)
        .service(put_records)
        .service(query_records)
        .service(get_record)
        .service(list_records)
        .service(delete_record)
        .service(search)
        .service(search_exact)
        .service(search_text)
        .service(search_hybrid)
        .service(history)
        .service(target_state)
        .service(records_as_of)
        .service(relations_as_of)
        .service(create_relation)
        .service(query_relations)
        .service(relations_for)
        .service(delete_relation)
        .service(rebuild_index)
        .service(index_status)
        .service(update_index_config);
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::{test, App};
    use kuiperdb_core::SearchResult;

    #[actix_web::test]
    async fn vector_first_http_round_trip() {
        let directory = tempfile::tempdir().unwrap();
        let database = Database::open(directory.path().join("api.db"))
            .await
            .unwrap();
        let app = test::init_service(
            App::new()
                .app_data(web::Data::new(AppState { database }))
                .configure(configure),
        )
        .await;

        let request = test::TestRequest::post().uri("/spaces")
            .set_json(serde_json::json!({"name":"semantic","dimensions":3,"distance_metric":"cosine","normalization":"unit"}))
            .to_request();
        assert_eq!(test::call_service(&app, request).await.status(), 201);

        let request = test::TestRequest::post().uri("/records")
            .set_json(serde_json::json!({"id":"stable","payload":{"kind":"example"},"vectors":[{"space":"semantic","values":[1.0,0.0,0.0]}]}))
            .to_request();
        assert_eq!(test::call_service(&app, request).await.status(), 201);

        let request = test::TestRequest::post()
            .uri("/search")
            .set_json(serde_json::json!({"space":"semantic","vector":[1.0,0.0,0.0],"limit":1}))
            .to_request();
        let results: Vec<SearchResult> = test::call_and_read_body_json(&app, request).await;
        assert_eq!(results[0].record.id, "stable");

        let rev_req = test::TestRequest::get().uri("/revision").to_request();
        let rev_body: serde_json::Value = test::call_and_read_body_json(&app, rev_req).await;
        let current_rev = rev_body["revision"].as_i64().unwrap();

        let batch_req = test::TestRequest::post()
            .uri("/batch")
            .set_json(serde_json::json!({
                "expected_revision": current_rev,
                "records": [
                    {"id": "term:a", "payload": {"name": "work_item"}, "metadata": {"project_id": "p1"}},
                    {"id": "term:b", "payload": {"name": "artifact"}, "metadata": {"project_id": "p1"}}
                ],
                "relations": [
                    {"id": "rel:ab", "source_id": "term:a", "target_id": "term:b", "kind": "produces"}
                ]
            }))
            .to_request();
        assert_eq!(test::call_service(&app, batch_req).await.status(), 200);

        let stale_req = test::TestRequest::post()
            .uri("/batch")
            .set_json(serde_json::json!({
                "expected_revision": current_rev,
                "records": [{"id": "stale"}]
            }))
            .to_request();
        assert_eq!(test::call_service(&app, stale_req).await.status(), 409);

        let rec_query = test::TestRequest::post()
            .uri("/records/query")
            .set_json(serde_json::json!({
                "filter": {"project_id": "p1"},
                "text": "WORK_ITEM"
            }))
            .to_request();
        let matched: Vec<kuiperdb_core::Record> =
            test::call_and_read_body_json(&app, rec_query).await;
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].id, "term:a");

        let rel_query = test::TestRequest::post()
            .uri("/relations/query")
            .set_json(serde_json::json!({
                "record_filter": {"project_id": "p1"},
                "kinds": ["produces"]
            }))
            .to_request();
        let rels: Vec<kuiperdb_core::Relation> =
            test::call_and_read_body_json(&app, rel_query).await;
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].id, "rel:ab");
    }

    #[actix_web::test]
    async fn text_search_and_history_http_round_trip() {
        let directory = tempfile::tempdir().unwrap();
        let database = Database::open(directory.path().join("history.db"))
            .await
            .unwrap();
        let app = test::init_service(
            App::new()
                .app_data(web::Data::new(AppState { database }))
                .configure(configure),
        )
        .await;

        let commit = |value: &str, expected: i64| {
            test::TestRequest::post()
                .uri("/batch/versioned")
                .set_json(serde_json::json!({
                    "expected_revision": expected,
                    "batch": {"records": [{
                        "id": "cache",
                        "payload": {"ttl": value},
                        "metadata": {"scope": "workspace"},
                        "text": format!("token cache ttl {value}")
                    }]},
                    "scope": "workspace",
                    "provenance": {"actor": "http-test"}
                }))
                .to_request()
        };
        assert_eq!(
            test::call_service(&app, commit("30s", 0)).await.status(),
            200
        );
        assert_eq!(
            test::call_service(&app, commit("stale", 0)).await.status(),
            409
        );
        let current: serde_json::Value = test::call_and_read_body_json(
            &app,
            test::TestRequest::get().uri("/revision").to_request(),
        )
        .await;
        let current = current["revision"].as_i64().unwrap();
        assert_eq!(
            test::call_service(&app, commit("60s", current))
                .await
                .status(),
            200
        );

        let hits: Vec<kuiperdb_core::TextSearchResult> = test::call_and_read_body_json(
            &app,
            test::TestRequest::post()
                .uri("/search/text")
                .set_json(serde_json::json!({"query": "token ttl"}))
                .to_request(),
        )
        .await;
        assert_eq!(hits[0].record.id, "cache");
        assert_eq!(hits[0].record.text.as_deref(), Some("token cache ttl 60s"));

        let events: Vec<kuiperdb_core::HistoryEvent> = test::call_and_read_body_json(
            &app,
            test::TestRequest::post()
                .uri("/history")
                .set_json(serde_json::json!({"target_kind": "record", "target_id": "cache"}))
                .to_request(),
        )
        .await;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].provenance["actor"], "http-test");
        assert_eq!(events[1].target_version, 2);

        let first_recorded = events[0].recorded_at;
        let state: serde_json::Value = test::call_and_read_body_json(
            &app,
            test::TestRequest::post()
                .uri("/history/state")
                .set_json(serde_json::json!({
                    "target_kind": "record",
                    "target_id": "cache",
                    "recorded_at": first_recorded
                }))
                .to_request(),
        )
        .await;
        assert_eq!(state["state"]["record"]["payload"]["ttl"], "30s");

        let as_of: Vec<kuiperdb_core::VersionedRecord> = test::call_and_read_body_json(
            &app,
            test::TestRequest::post()
                .uri("/records/as-of")
                .set_json(serde_json::json!({"scope": "workspace", "recorded_at": first_recorded}))
                .to_request(),
        )
        .await;
        assert_eq!(as_of[0].version, 1);

        let ambiguous = test::TestRequest::post()
            .uri("/records/as-of")
            .set_json(serde_json::json!({
                "recorded_at": first_recorded,
                "effective_at": first_recorded
            }))
            .to_request();
        assert_eq!(test::call_service(&app, ambiguous).await.status(), 400);
    }
}
