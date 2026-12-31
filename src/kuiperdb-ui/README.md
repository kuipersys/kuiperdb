# KuiperDB Explorer

A small React UI for the KuiperDB HTTP API.

- **Explore:** search records by full text (BM25 over record `text`) or by substring of ID and payload, narrow results with metadata filters such as `kind=character`, and open a record to see its metadata, payload, incoming and outgoing relations (click to follow them), and its version history with before/after snapshots and provenance.
- **Vectors:** create named vector spaces, upsert records with caller-supplied vectors, list records, and run vector queries.

```bash
npm ci
npm run dev
```

Set `VITE_KUIPERDB_URL` when the server is not at `http://localhost:17001`.
