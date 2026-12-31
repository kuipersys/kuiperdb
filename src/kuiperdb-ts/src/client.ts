import axios, { type AxiosInstance } from 'axios';
import type {
  AsOf, HistoryEvent, HistoryQuery, HybridQuery, HybridSearchResult, IndexConfig, IndexStatus,
  KuiperDbClientConfig, KuiperRecord, RecordInput, RecordQuery, Relation, RelationInput,
  RelationQuery, SearchResult, TextQuery, TextSearchResult, VectorQuery, VectorSpace,
  VersionedRecord, VersionedRelation, VersionedWriteBatch, WriteBatch,
} from './types.js';

export class KuiperDbClient {
  private readonly api: AxiosInstance;

  constructor(config: KuiperDbClientConfig) {
    this.api = axios.create({
      baseURL: config.baseURL,
      timeout: config.timeout ?? 30_000,
      headers: { 'Content-Type': 'application/json', ...config.headers },
    });
  }

  async createVectorSpace(space: VectorSpace): Promise<void> {
    await this.api.post('/spaces', space);
  }

  async getVectorSpaces(): Promise<VectorSpace[]> {
    return (await this.api.get<VectorSpace[]>('/spaces')).data;
  }

  async deleteVectorSpace(name: string): Promise<void> {
    await this.api.delete(`/spaces/${encodeURIComponent(name)}`);
  }

  async getIndexStatus(name: string): Promise<IndexStatus> {
    return (await this.api.get<IndexStatus>(`/spaces/${encodeURIComponent(name)}/index`)).data;
  }

  async rebuildIndex(name: string): Promise<IndexStatus> {
    return (await this.api.post<IndexStatus>(`/spaces/${encodeURIComponent(name)}/index/rebuild`)).data;
  }

  async updateIndexConfig(name: string, config: IndexConfig): Promise<void> {
    await this.api.put(`/spaces/${encodeURIComponent(name)}/index`, config);
  }

  async getRevision(): Promise<number> {
    return (await this.api.get<{ revision: number }>('/revision')).data.revision;
  }

  async commitBatch(batch: WriteBatch, expectedRevision?: number): Promise<boolean> {
    try {
      await this.api.post('/batch', {
        ...(expectedRevision !== undefined ? { expected_revision: expectedRevision } : {}),
        ...batch,
      });
      return true;
    } catch (error) {
      if (axios.isAxiosError(error) && error.response?.status === 409) return false;
      throw error;
    }
  }

  async commitVersionedBatch(batch: VersionedWriteBatch, expectedRevision?: number): Promise<boolean> {
    try {
      await this.api.post('/batch/versioned', {
        ...(expectedRevision !== undefined ? { expected_revision: expectedRevision } : {}),
        ...batch,
      });
      return true;
    } catch (error) {
      if (axios.isAxiosError(error) && error.response?.status === 409) return false;
      throw error;
    }
  }

  async textSearch(query: TextQuery): Promise<TextSearchResult[]> {
    return (await this.api.post<TextSearchResult[]>('/search/text', query)).data;
  }

  async hybridSearch(query: HybridQuery): Promise<HybridSearchResult[]> {
    return (await this.api.post<HybridSearchResult[]>('/search/hybrid', query)).data;
  }

  async history(query: HistoryQuery = {}): Promise<HistoryEvent[]> {
    return (await this.api.post<HistoryEvent[]>('/history', query)).data;
  }

  /** The target's snapshot at a point in time, or null if absent or deleted then. */
  async targetStateAt(targetKind: string, targetId: string, asOf: AsOf = {}): Promise<unknown | null> {
    const body = { target_kind: targetKind, target_id: targetId, ...asOf };
    return (await this.api.post<{ state: unknown | null }>('/history/state', body)).data.state;
  }

  async recordsAsOf(asOf: AsOf = {}): Promise<VersionedRecord[]> {
    return (await this.api.post<VersionedRecord[]>('/records/as-of', asOf)).data;
  }

  async relationsAsOf(asOf: AsOf = {}): Promise<VersionedRelation[]> {
    return (await this.api.post<VersionedRelation[]>('/relations/as-of', asOf)).data;
  }

  async putRecord(input: RecordInput): Promise<KuiperRecord> {
    return (await this.api.post<KuiperRecord>('/records', input)).data;
  }

  async putRecords(inputs: RecordInput[]): Promise<KuiperRecord[]> {
    return (await this.api.post<KuiperRecord[]>('/records/bulk', inputs)).data;
  }

  async getRecord(id: string): Promise<KuiperRecord | null> {
    try {
      return (await this.api.get<KuiperRecord>(`/records/${encodeURIComponent(id)}`)).data;
    } catch (error) {
      if (axios.isAxiosError(error) && error.response?.status === 404) return null;
      throw error;
    }
  }

  async getRecords(limit = 100, offset = 0): Promise<KuiperRecord[]> {
    return (await this.api.get<KuiperRecord[]>('/records', { params: { limit, offset } })).data;
  }

  async queryRecords(query: RecordQuery): Promise<KuiperRecord[]> {
    return (await this.api.post<KuiperRecord[]>('/records/query', query)).data;
  }

  async deleteRecord(id: string): Promise<void> {
    await this.api.delete(`/records/${encodeURIComponent(id)}`);
  }

  async search(query: VectorQuery): Promise<SearchResult[]> {
    return (await this.api.post<SearchResult[]>('/search', query)).data;
  }

  async searchExact(query: VectorQuery): Promise<SearchResult[]> {
    return (await this.api.post<SearchResult[]>('/search/exact', query)).data;
  }

  async createRelation(input: RelationInput): Promise<Relation> {
    return (await this.api.post<Relation>('/relations', input)).data;
  }

  async getRelations(recordId: string): Promise<Relation[]> {
    return (await this.api.get<Relation[]>(`/records/${encodeURIComponent(recordId)}/relations`)).data;
  }

  async queryRelations(query: RelationQuery): Promise<Relation[]> {
    return (await this.api.post<Relation[]>('/relations/query', query)).data;
  }

  async deleteRelation(id: string): Promise<void> {
    await this.api.delete(`/relations/${encodeURIComponent(id)}`);
  }

  async healthCheck(): Promise<boolean> {
    try { await this.api.get('/health'); return true; } catch { return false; }
  }
}

export function createClient(config: KuiperDbClientConfig): KuiperDbClient {
  return new KuiperDbClient(config);
}
