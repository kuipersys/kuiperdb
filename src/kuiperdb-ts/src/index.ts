/**
 * KuiperDb TypeScript Client
 * 
 * A TypeScript/JavaScript client library for interacting with KuiperDb,
 * a model-agnostic vector database.
 */

export { KuiperDbClient, createClient } from './client.js';
export type {
  AsOf,
  HistoryEvent,
  HistoryOperation,
  HistoryQuery,
  HybridQuery,
  HybridSearchResult,
  IndexConfig,
  IndexStatus,
  KuiperDbClientConfig,
  KuiperRecord,
  Metadata,
  MetadataFilter,
  NamedVector,
  RecordInput,
  RecordQuery,
  Relation,
  RelationInput,
  RelationQuery,
  SearchResult,
  TextQuery,
  TextSearchResult,
  VectorQuery,
  VectorRef,
  VectorSpace,
  VersionedRecord,
  VersionedRelation,
  VersionedWriteBatch,
  WriteBatch,
} from './types.js';
