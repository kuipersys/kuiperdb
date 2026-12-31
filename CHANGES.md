# KuiperDb Changelog

## Unreleased

- Added optional caller-prepared record `text` with an FTS5 index, plus
  `Database::text_search` (BM25) and `Database::hybrid_search` (weighted
  reciprocal rank fusion of text and vector ranks). Query text is never parsed
  as FTS5 syntax.
- Added append-only, versioned history for records and relations. Every write
  path appends an atomic per-target event with before/after snapshots, target
  versions, scope, caller provenance, and recorded/effective times; vectors
  are represented by SHA-256 digests. Added `commit_versioned_batch`,
  `history`, `target_state_at`, `records_as_of`, and `relations_as_of`. See
  [history](docs/history.md).
- `WriteBatch` now supports relation upserts/deletions and vector deletions.
- Opening an existing database adds the new tables and seeds one baseline
  history event per existing record and relation with `system/unknown`
  provenance.
- Exposed `/search/text`, `/search/hybrid`, `/batch/versioned`, `/history`,
  `/history/state`, `/records/as-of`, and `/relations/as-of` across
  `kuiperdb-server`, `kuiperdb-rs`, and `kuiperdb-ts`.
- The explorer UI gained an Explore tab: full-text/substring search with
  metadata filters, record detail, navigable relations, and version history.
- Added `RecordQuery` (`Database::query_records`) and `RelationQuery`
  (`Database::query_relations`) for metadata-filtered and substring record
  lookups and endpoint-scoped relation queries without requiring a vector.
- Added `Graph::traverse_undirected` for bidirectional k-hop traversal.
- Exposed `/revision`, `/batch`, `/records/query`, `/relations/query`, and
  `/search/exact` across `kuiperdb-server`, `kuiperdb-rs`, and `kuiperdb-ts` so
  embedded and HTTP callers share identical primitives.
- Added `WriteBatch` and `Database::commit_batch` for atomic record upserts,
  relation inserts, and cascading record deletions.
- Added persistent revision tokens and conditional commits for optimistic
  concurrency across independent handles and processes. The revision table and
  triggers are additive for existing v0.2 databases.

## v0.2.0 - Model-agnostic embedded core

- Replaced document-centric storage with stable records, opaque JSON payloads and metadata, and generic relationships.
- Made caller-supplied vectors the only ingestion and search primitive.
- Added explicit named vector-space contracts for dimensions, metric, normalization, and HNSW configuration.
- Removed embedding clients, inference workers, embedding caches, and chunkers from `kuiperdb-core`.
- Made persisted SQLite vectors authoritative and HNSW process-local, rebuildable derived state.
- Added persistent index generations and automatic cross-process stale-index rebuilding.
- Defined WAL, busy-timeout, transaction, crash recovery, and reopening behavior.
- Added exact/filtered retrieval, ANN recall, lifecycle, concurrent handle/process, and crash tests plus focused benchmarks.
- Updated the Rust/TypeScript clients, HTTP adapter, examples, container, and explorer to the vector-first API.

This is an intentionally breaking API and storage-model change.

## v0.1.1 - Rust Workspace Restructure

### Major Changes
- **Removed Go implementation** - Migrated entirely to Rust
- **Workspace architecture** - Restructured into modular crates:
  - `kuiperdb-core` - Core library with all business logic
  - `kuiperdb-client` - HTTP client for REST API
  - `kuiperdb` - Main binary and server runtime
- **Dual usage modes**:
  - Embedded: Use kuiperdb-core or KuiperDb as library
  - REST API: Run KuiperDb binary, connect via kuiperdb-client

### Technical Details
- All core functionality (storage, indexing, search, embeddings, caching) in kuiperdb-core
- Clean separation between library and server runtime
- Shared workspace dependencies for consistency
- Preserved all existing features from v0.1.0

---

# Filtering Implementation Summary

## Overview
Added comprehensive filtering capabilities to KuiperDb, allowing documents to be filtered by tags and metadata fields during searches.

## Changes Made

### 1. Schema Updates ([schema.sql](schema.sql))
- Added `tags TEXT` column to documents table
- Added index on `tags` column for efficient filtering
- Tags are stored as comma-separated strings for fast querying

### 2. Data Models ([models.go](models.go))
- Added `Tags []string` field to `Document` struct
- Added `Tags []string` field to `StoreDocumentRequest` struct
- Both fields support JSON serialization/deserialization

### 3. Storage Layer ([store.go](store.go))
- Updated `ensureTable()` to create tables with `tags` column and index
- Updated `StoreDocument()` to serialize and store tags as comma-separated values
- Updated `GetDocument()` to deserialize tags from storage
- Updated `GetNonEmbeddedDocuments()` to include tags
- Added `buildFilterClause()` helper function that:
  - Handles tag filtering (single tag or multiple tags with AND logic)
  - Handles metadata field filtering using SQLite JSON functions
  - Supports combining multiple filters with AND logic
- Updated `SearchFullText()` to accept and apply filters
- Updated `SearchVector()` signature to accept filters

### 4. Vector Search ([vector_vtab.go](vector_vtab.go))
- Updated `searchVectorSimilarity()` to:
  - Accept filters parameter
  - Apply filters to vector search queries
  - Include tags in result documents

### 5. API Layer ([api.go](api.go))
- Updated `StoreDocument()` handler to accept tags from request
- Updated `SearchDocuments()` handler to pass filters to:
  - Full-text search
  - Vector search
- Filters are passed from the `SearchRequest.Filters` field

## Filter Capabilities

### Tag Filtering
```json
{
  "filters": {
    "tag": "tutorial"  // Single tag
  }
}
```
or
```json
{
  "filters": {
    "tags": ["python", "advanced"]  // Multiple tags (AND logic)
  }
}
```

### Metadata Filtering
```json
{
  "filters": {
    "author": "John Doe",
    "year": 2024,
    "category": "research"
  }
}
```

### Combined Filtering
```json
{
  "filters": {
    "tags": ["ml", "tutorial"],
    "author": "Jane Smith",
    "difficulty": "easy"
  }
}
```

## Filter Implementation Details

### Tags
- **Storage**: Comma-separated string (e.g., "tag1,tag2,tag3")
- **Indexing**: Standard SQLite index on the tags column
- **Matching**: Pattern matching using LIKE operators to find tags in the comma-separated list
- **Logic**: Multiple tags use AND logic (document must have ALL specified tags)

### Metadata
- **Storage**: JSON text field (unchanged from existing implementation)
- **Filtering**: Uses SQLite's `json_extract()` function to access nested fields
- **Matching**: Exact value matching after JSON extraction
- **Types**: Supports strings, numbers, booleans in metadata filters

### Performance Considerations
- Tag filtering is efficient due to column indexing
- Metadata filtering requires JSON extraction, which is slower than indexed columns
- Consider using tags for frequently filtered fields
- Use metadata for arbitrary/flexible fields that don't need optimized filtering

## Documentation
- Created [FILTERING.md](FILTERING.md) with comprehensive usage guide and examples
- Created [scripts/test-filtering.ps1](scripts/test-filtering.ps1) test script

## Backward Compatibility
- Existing databases automatically get the `tags` column when tables are accessed
- Existing documents will have NULL/empty tags until updated
- All existing API endpoints continue to work as before
- Tags and filters are optional - no breaking changes to existing code

## Testing
Run the test script to verify filtering functionality:
```powershell
.\scripts\test-filtering.ps1
```

The test script demonstrates:
1. Storing documents with tags and metadata
2. Filtering by single tag
3. Filtering by multiple tags
4. Filtering by metadata fields
5. Combining tag and metadata filters
6. Various filter combinations
