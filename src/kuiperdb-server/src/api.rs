use actix_web::{delete, get, post, put, web, HttpResponse, Responder};
use kuiperdb_core::{
    Database, IndexConfig, RecordInput, RecordQuery, RelationInput, RelationQuery, VectorQuery,
    VectorSpace, WriteBatch,
};
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub struct AppState {
    pub database: Database,
}

fn internal(error: anyhow::Error) -> actix_web::Error {
    actix_web::error::ErrorInternalServerError(error.to_string())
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
}
