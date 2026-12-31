export type Metadata = Record<string, unknown>;

export interface IndexConfig {
  enabled: boolean;
  hnsw_m: number;
  hnsw_ef_construction: number;
  hnsw_ef_search: number;
}

export interface IndexStatus {
  space: string;
  database_generation: number;
  loaded_generation: number | null;
  indexed_vectors: number;
  stale: boolean;
}

export interface VectorSpace {
  name: string;
  dimensions: number;
  distance_metric: 'cosine' | 'euclidean' | 'dot_product';
  normalization?: 'none' | 'unit';
  index?: Partial<IndexConfig>;
}

export interface NamedVector {
  space: string;
  values: number[];
}

export interface KuiperRecord {
  id: string;
  payload?: unknown;
  metadata: Metadata;
  /** Caller-prepared full-text search document, if any. */
  text?: string;
  created_at: string;
  updated_at: string;
}

export interface RecordInput {
  id?: string;
  payload?: unknown;
  metadata?: Metadata;
  /** Replaces any previous text; omit to remove the record from text search. */
  text?: string;
  vectors?: NamedVector[];
}

export interface MetadataFilter { [key: string]: unknown }

export interface VectorQuery {
  space: string;
  vector: number[];
  limit?: number;
  filter?: MetadataFilter;
}

export interface SearchResult {
  record: KuiperRecord;
  distance: number;
}

export interface Relation {
  id: string;
  source_id: string;
  target_id: string;
  kind: string;
  metadata: Metadata;
  created_at: string;
}

export interface RelationInput {
  id?: string;
  source_id: string;
  target_id: string;
  kind: string;
  metadata?: Metadata;
}

export interface TextQuery {
  query: string;
  limit?: number;
  filter?: MetadataFilter;
}

export interface TextSearchResult {
  record: KuiperRecord;
  /** BM25 relevance; higher is better. */
  score: number;
}

export interface HybridQuery {
  text: string;
  space: string;
  vector: number[];
  limit?: number;
  filter?: MetadataFilter;
  candidates?: number;
  rrf_k?: number;
  text_weight?: number;
  vector_weight?: number;
}

export interface HybridSearchResult {
  record: KuiperRecord;
  /** Weighted reciprocal-rank fusion score; a ranking signal, not a probability. */
  score: number;
  text_rank?: number;
  text_score?: number;
  vector_rank?: number;
  distance?: number;
}

export interface VectorRef {
  record_id: string;
  space: string;
}

export interface WriteBatch {
  records?: RecordInput[];
  relations?: RelationInput[];
  upsert_relations?: RelationInput[];
  delete_relations?: string[];
  delete_records?: string[];
  delete_vectors?: VectorRef[];
}

export type HistoryOperation = 'create' | 'update' | 'correct' | 'supersede' | 'retract' | 'delete';

export interface VersionedWriteBatch {
  batch: WriteBatch;
  scope?: string;
  provenance?: Record<string, unknown>;
  operation?: HistoryOperation;
  effective_at?: string;
  idempotency_key?: string;
}

export interface HistoryEvent {
  event_id: string;
  target_kind: 'record' | 'relation' | string;
  target_id: string;
  target_version: number;
  operation: HistoryOperation;
  scope?: string;
  provenance: Record<string, unknown>;
  recorded_at: string;
  effective_at?: string;
  before?: unknown;
  after?: unknown;
}

export interface HistoryQuery {
  target_kind?: string;
  target_id?: string;
  scope?: string;
  recorded_before?: string;
  effective_before?: string;
  limit?: number;
}

/** Choose at most one of `recorded_at` and `effective_at`; neither means now. */
export interface AsOf {
  scope?: string;
  recorded_at?: string;
  effective_at?: string;
}

export interface VersionedRecord {
  record: KuiperRecord;
  version: number;
}

export interface VersionedRelation {
  relation: Relation;
  version: number;
}

export interface RecordQuery {
  filter?: MetadataFilter;
  text?: string;
  limit?: number;
  offset?: number;
}

export interface RelationQuery {
  record_filter?: MetadataFilter;
  kinds?: string[];
  limit?: number;
}

export interface KuiperDbClientConfig {
  baseURL: string;
  timeout?: number;
  headers?: Record<string, string>;
}
