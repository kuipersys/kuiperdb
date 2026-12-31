# KuiperDB HTTP API

The server is a thin adapter around one embedded `Database`. It accepts externally prepared vectors and performs no parsing, chunking, model inference, or embedding caching.

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/health` | Liveness |
| `GET` | `/revision` | Current opaque revision token |
| `POST` | `/batch` | Conditional atomic batch; `409` when `expected_revision` is stale |
| `POST` | `/batch/versioned` | `/batch` plus scope, provenance, operation, effective time, and idempotency key |
| `POST` / `GET` | `/spaces` | Create/list vector spaces |
| `DELETE` | `/spaces/{name}` | Delete a space and its vectors |
| `POST` | `/records` | Atomically upsert a record and supplied vectors |
| `POST` | `/records/bulk` | Atomic batch upsert |
| `GET` / `DELETE` | `/records/{id}` | Read/delete a record |
| `GET` | `/records?limit=100&offset=0` | List records |
| `POST` | `/records/query` | Metadata-filtered and substring record lookup |
| `POST` | `/search` | Nearest-record query from a vector |
| `POST` | `/search/exact` | Exact nearest-record query |
| `POST` | `/search/text` | BM25 full-text query over record `text` |
| `POST` | `/search/hybrid` | Text and vector ranks fused with weighted RRF |
| `POST` | `/history` | Change events filtered by target, scope, and time |
| `POST` | `/history/state` | One target's snapshot at `recorded_at` or `effective_at` |
| `POST` | `/records/as-of` | Records at `recorded_at` or `effective_at` |
| `POST` | `/relations/as-of` | Relations at `recorded_at` or `effective_at` |
| `POST` | `/relations` | Create a generic relation |
| `POST` | `/relations/query` | Relations by kind and endpoint metadata |
| `GET` | `/records/{id}/relations` | List incoming/outgoing relations |
| `DELETE` | `/relations/{id}` | Delete a relation |
| `GET` | `/spaces/{name}/index` | Inspect index generation/freshness |
| `PUT` | `/spaces/{name}/index` | Change configuration and invalidate loaded indexes |
| `POST` | `/spaces/{name}/index/rebuild` | Explicitly rebuild derived ANN state |

Example:

```bash
curl -X POST http://localhost:17001/spaces -H "content-type: application/json" \
  -d '{"name":"semantic","dimensions":3,"distance_metric":"cosine","normalization":"unit"}'

curl -X POST http://localhost:17001/records -H "content-type: application/json" \
  -d '{"id":"r1","payload":{"text":"prepared externally"},"vectors":[{"space":"semantic","values":[1,0,0]}]}'

curl -X POST http://localhost:17001/search -H "content-type: application/json" \
  -d '{"space":"semantic","vector":[1,0,0],"limit":10,"filter":{}}'
```

Text search and history:

```bash
curl -X POST http://localhost:17001/search/text -H "content-type: application/json" \
  -d '{"query":"prepared text","limit":10,"filter":{}}'

curl -X POST http://localhost:17001/history -H "content-type: application/json" \
  -d '{"target_kind":"record","target_id":"r1"}'
```

Point-in-time routes accept `recorded_at` (what had been recorded by then) or `effective_at` (what was true in the world then), but not both; supplying both returns `400`.

Configure the process with `KUIPERDB_PATH` and `KUIPERDB_BIND`.
