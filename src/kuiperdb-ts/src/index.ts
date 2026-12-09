/**
 * KuiperDb TypeScript Client
 * 
 * A TypeScript/JavaScript client library for interacting with KuiperDb,
 * a model-agnostic vector database.
 */

export { KuiperDbClient, createClient } from './client.js';
export type {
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
  VectorQuery,
  VectorSpace,
  WriteBatch,
} from './types.js';
