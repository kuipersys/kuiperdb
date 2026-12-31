use crate::{ClientError, Result};
use chrono::{DateTime, Utc};
use kuiperdb_core::{
    HistoryEvent, HistoryQuery, HybridQuery, HybridSearchResult, IndexConfig, IndexStatus, Record,
    RecordInput, RecordQuery, Relation, RelationInput, RelationQuery, SearchResult, TextQuery,
    TextSearchResult, VectorQuery, VectorSpace, VersionedRecord, VersionedRelation,
    VersionedWriteBatch, WriteBatch,
};
use reqwest::{Client as HttpClient, Response};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

#[derive(Serialize)]
struct ConditionalBatchRef<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_revision: Option<i64>,
    #[serde(flatten)]
    batch: &'a WriteBatch,
}

#[derive(Serialize)]
struct ConditionalVersionedBatchRef<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_revision: Option<i64>,
    #[serde(flatten)]
    versioned: &'a VersionedWriteBatch,
}

#[derive(Serialize)]
struct AsOfRef<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    target_kind: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recorded_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effective_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct StateResponse {
    state: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct RevisionResponse {
    revision: i64,
}

pub struct Client {
    base_url: String,
    client: HttpClient,
}

impl Client {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client: HttpClient::new(),
        }
    }

    pub async fn create_vector_space(&self, space: &VectorSpace) -> Result<()> {
        check(
            self.client
                .post(format!("{}/spaces", self.base_url))
                .json(space)
                .send()
                .await?,
        )
        .await?;
        Ok(())
    }

    pub async fn vector_spaces(&self) -> Result<Vec<VectorSpace>> {
        Ok(check(
            self.client
                .get(format!("{}/spaces", self.base_url))
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn update_index_config(&self, space: &str, config: &IndexConfig) -> Result<()> {
        check(
            self.client
                .put(format!("{}/spaces/{space}/index", self.base_url))
                .json(config)
                .send()
                .await?,
        )
        .await?;
        Ok(())
    }

    pub async fn delete_vector_space(&self, name: &str) -> Result<bool> {
        let response = self
            .client
            .delete(format!("{}/spaces/{name}", self.base_url))
            .send()
            .await?;
        if response.status().as_u16() == 404 {
            return Ok(false);
        }
        check(response).await?;
        Ok(true)
    }

    pub async fn index_status(&self, space: &str) -> Result<IndexStatus> {
        Ok(check(
            self.client
                .get(format!("{}/spaces/{space}/index", self.base_url))
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn rebuild_index(&self, space: &str) -> Result<IndexStatus> {
        Ok(check(
            self.client
                .post(format!("{}/spaces/{space}/index/rebuild", self.base_url))
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn revision(&self) -> Result<i64> {
        let body: RevisionResponse = check(
            self.client
                .get(format!("{}/revision", self.base_url))
                .send()
                .await?,
        )
        .await?
        .json()
        .await?;
        Ok(body.revision)
    }

    pub async fn commit_batch(
        &self,
        expected_revision: Option<i64>,
        batch: &WriteBatch,
    ) -> Result<bool> {
        let response = self
            .client
            .post(format!("{}/batch", self.base_url))
            .json(&ConditionalBatchRef {
                expected_revision,
                batch,
            })
            .send()
            .await?;
        if response.status().as_u16() == 409 {
            return Ok(false);
        }
        check(response).await?;
        Ok(true)
    }

    /// Commits a batch with caller provenance and appends history events.
    /// Returns `false` when `expected_revision` is stale.
    pub async fn commit_versioned_batch(
        &self,
        expected_revision: Option<i64>,
        versioned: &VersionedWriteBatch,
    ) -> Result<bool> {
        let response = self
            .client
            .post(format!("{}/batch/versioned", self.base_url))
            .json(&ConditionalVersionedBatchRef {
                expected_revision,
                versioned,
            })
            .send()
            .await?;
        if response.status().as_u16() == 409 {
            return Ok(false);
        }
        check(response).await?;
        Ok(true)
    }

    pub async fn text_search(&self, query: &TextQuery) -> Result<Vec<TextSearchResult>> {
        self.post("search/text", query).await
    }

    pub async fn hybrid_search(&self, query: &HybridQuery) -> Result<Vec<HybridSearchResult>> {
        self.post("search/hybrid", query).await
    }

    pub async fn history(&self, query: &HistoryQuery) -> Result<Vec<HistoryEvent>> {
        self.post("history", query).await
    }

    /// The target snapshot recorded by `recorded_at` or effective at
    /// `effective_at` (at most one). `None` means absent or deleted then.
    pub async fn target_state_at(
        &self,
        target_kind: &str,
        target_id: &str,
        scope: Option<&str>,
        recorded_at: Option<DateTime<Utc>>,
        effective_at: Option<DateTime<Utc>>,
    ) -> Result<Option<serde_json::Value>> {
        let response: StateResponse = self
            .post(
                "history/state",
                &AsOfRef {
                    target_kind: Some(target_kind),
                    target_id: Some(target_id),
                    scope,
                    recorded_at,
                    effective_at,
                },
            )
            .await?;
        Ok(response.state)
    }

    pub async fn records_as_of(
        &self,
        scope: Option<&str>,
        recorded_at: Option<DateTime<Utc>>,
        effective_at: Option<DateTime<Utc>>,
    ) -> Result<Vec<VersionedRecord>> {
        self.post(
            "records/as-of",
            &AsOfRef {
                target_kind: None,
                target_id: None,
                scope,
                recorded_at,
                effective_at,
            },
        )
        .await
    }

    pub async fn relations_as_of(
        &self,
        scope: Option<&str>,
        recorded_at: Option<DateTime<Utc>>,
        effective_at: Option<DateTime<Utc>>,
    ) -> Result<Vec<VersionedRelation>> {
        self.post(
            "relations/as-of",
            &AsOfRef {
                target_kind: None,
                target_id: None,
                scope,
                recorded_at,
                effective_at,
            },
        )
        .await
    }

    async fn post<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        Ok(check(
            self.client
                .post(format!("{}/{path}", self.base_url))
                .json(body)
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn put_record(&self, input: &RecordInput) -> Result<Record> {
        Ok(check(
            self.client
                .post(format!("{}/records", self.base_url))
                .json(input)
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn put_records(&self, inputs: &[RecordInput]) -> Result<Vec<Record>> {
        Ok(check(
            self.client
                .post(format!("{}/records/bulk", self.base_url))
                .json(inputs)
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn get_record(&self, id: &str) -> Result<Option<Record>> {
        let response = self
            .client
            .get(format!("{}/records/{id}", self.base_url))
            .send()
            .await?;
        if response.status().as_u16() == 404 {
            return Ok(None);
        }
        Ok(Some(check(response).await?.json().await?))
    }

    pub async fn list_records(&self, limit: usize, offset: usize) -> Result<Vec<Record>> {
        Ok(check(
            self.client
                .get(format!(
                    "{}/records?limit={limit}&offset={offset}",
                    self.base_url
                ))
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn query_records(&self, query: &RecordQuery) -> Result<Vec<Record>> {
        Ok(check(
            self.client
                .post(format!("{}/records/query", self.base_url))
                .json(query)
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn delete_record(&self, id: &str) -> Result<bool> {
        let response = self
            .client
            .delete(format!("{}/records/{id}", self.base_url))
            .send()
            .await?;
        if response.status().as_u16() == 404 {
            return Ok(false);
        }
        check(response).await?;
        Ok(true)
    }

    pub async fn search(&self, query: &VectorQuery) -> Result<Vec<SearchResult>> {
        Ok(check(
            self.client
                .post(format!("{}/search", self.base_url))
                .json(query)
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn search_exact(&self, query: &VectorQuery) -> Result<Vec<SearchResult>> {
        Ok(check(
            self.client
                .post(format!("{}/search/exact", self.base_url))
                .json(query)
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn create_relation(&self, input: &RelationInput) -> Result<Relation> {
        Ok(check(
            self.client
                .post(format!("{}/relations", self.base_url))
                .json(input)
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn query_relations(&self, query: &RelationQuery) -> Result<Vec<Relation>> {
        Ok(check(
            self.client
                .post(format!("{}/relations/query", self.base_url))
                .json(query)
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn delete_relation(&self, id: &str) -> Result<bool> {
        let response = self
            .client
            .delete(format!("{}/relations/{id}", self.base_url))
            .send()
            .await?;
        if response.status().as_u16() == 404 {
            return Ok(false);
        }
        check(response).await?;
        Ok(true)
    }

    pub async fn relations_for(&self, record_id: &str) -> Result<Vec<Relation>> {
        Ok(check(
            self.client
                .get(format!("{}/records/{record_id}/relations", self.base_url))
                .send()
                .await?,
        )
        .await?
        .json()
        .await?)
    }

    pub async fn health(&self) -> Result<()> {
        check(
            self.client
                .get(format!("{}/health", self.base_url))
                .send()
                .await?,
        )
        .await?;
        Ok(())
    }
}

async fn check(response: Response) -> Result<Response> {
    if response.status().is_success() {
        return Ok(response);
    }
    Err(ClientError::Server {
        status: response.status().as_u16(),
        message: response.text().await.unwrap_or_default(),
    })
}
