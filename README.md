# KuiperDB

KuiperDB is a model-agnostic embedded vector database built on SQLite. Applications give it prepared records and vectors; KuiperDB provides stable identities, named vector spaces, indexed metadata filtering, relationships, nearest-neighbor retrieval, persistence, and derived HNSW indexes.

Parsing, chunking, model inference, embedding caches, model management, and HTTP behavior are deliberately outside `kuiperdb-core`.

## Workspace

- `kuiperdb-core`: the embedded storage engine. It has no HTTP, model, tokenizer, cache, or worker dependencies.
- `kuiperdb-server`: an optional Actix HTTP adapter over the same embedded API.
- `kuiperdb-rs`: a client for that HTTP adapter.

## Embedded usage

```rust
use kuiperdb_core::{
    Database, DistanceMetric, NamedVector, Normalization, RecordInput, VectorQuery, VectorSpace,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let db = Database::open("./data/app.db").await?;
    db.create_vector_space(VectorSpace {
        name: "image-features".into(),
        dimensions: 3,
        distance_metric: DistanceMetric::Cosine,
        normalization: Normalization::Unit,
        index: Default::default(),
    }).await?;

    db.put_record(RecordInput {
        id: Some("asset-42".into()),
        payload: Some(serde_json::json!({"uri": "images/42.png"})),
        metadata: [("tenant".into(), serde_json::json!("acme"))].into(),
        vectors: vec![NamedVector {
            space: "image-features".into(),
            values: vec![1.0, 0.0, 0.0],
        }],
    }).await?;

    let nearest = db.search(VectorQuery {
        space: "image-features".into(),
        vector: vec![1.0, 0.0, 0.0],
        limit: 10,
        filter: Default::default(),
    }).await?;
    println!("{nearest:#?}");
    Ok(())
}
```

For operations that update records, add relationships, and delete records together,
use `Database::commit_batch` with a `WriteBatch`. An optional persistent revision
token rejects stale read/modify/write operations across processes. See
[conditional atomic batches](docs/concurrency.md#conditional-atomic-batches) for
ordering, retries, and compatibility guarantees.

## Server

The server uses `KUIPERDB_PATH` (default `./data/kuiper.db`) and `KUIPERDB_BIND` (default `0.0.0.0:17001`).

```bash
cargo run --release -p kuiperdb-server
```

Its primitive search endpoint is `POST /search` and accepts a named space plus a vector. It never embeds query text. `POST /search/text` ranks caller-prepared record text with BM25, and `POST /search/hybrid` fuses a text query with a caller-supplied vector. See the [HTTP API](src/kuiperdb-server/docs/README.md).

To browse an existing database, run the server against it and start the explorer:

```bash
KUIPERDB_PATH=/path/to/existing.db KUIPERDB_BIND=127.0.0.1:17001 cargo run --release -p kuiperdb-server
cd src/kuiperdb-ui && npm ci && npm run dev
```

## Correctness and benchmarks

```bash
cargo test --workspace --all-targets
cargo bench -p kuiperdb-core
```

The tests exercise vector compatibility, exact and filtered retrieval, record updates and deletion, index rebuilds, reopen behavior, WAL readers/writers, cross-handle stale-index detection, and atomic batch failure. Benchmarks separate ANN query, exact query, index construction, and database-open time.

See [architecture](docs/architecture.md), [SQLite concurrency](docs/concurrency.md), [index lifecycle](docs/index-lifecycle.md), and [history](docs/history.md) for the behavioral contracts.
