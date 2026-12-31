# History

KuiperDB keeps an append-only history of record and relation changes. History is part of the write: a mutation and its events commit or roll back together.

## Events

Each changed record or relation gets one event per commit:

| Field | Meaning |
|---|---|
| `target_kind`, `target_id` | `record` or `relation`, and its ID |
| `target_version` | Monotonic per target, starting at 1 |
| `operation` | `create`, `update`, `correct`, `supersede`, `retract`, or `delete` |
| `scope` | Caller scope, else the target's `scope` metadata |
| `provenance` | Caller-supplied JSON, such as actor, source, and method |
| `recorded_at` | When the database recorded the change |
| `effective_at` | When the change was true in the world, if the caller knows it |
| `before`, `after` | Snapshots; `null` before a create or after a delete |

Unchanged targets produce no event, so replaying identical data does not grow history. A record snapshot includes its payload, metadata, and text. Vectors are represented by a SHA-256 digest per space, not copied into history. Deleting a record also records the deletion of each cascaded relation.

## Writes

`commit_versioned_batch` (HTTP `POST /batch/versioned`) accepts a `WriteBatch` plus `scope`, `provenance`, an explicit `operation`, `effective_at`, and an optional `idempotency_key`. Replaying a key with identical input is a no-op that reports success; reusing it for different input is an error. Without an explicit operation, creates, updates, and deletes are inferred.

Every other write path also appends history. Because those paths take no provenance, their events record `{"actor": "system/unknown"}` rather than guessing.

## Reads

- `history` filters events by target, scope, `recorded_before`, and `effective_before`.
- `target_state_at` returns one target's snapshot as recorded by `recorded_at`, or as effective at `effective_at`.
- `records_as_of` and `relations_as_of` reconstruct sets of records or relations the same way.

Recorded time answers "what did the database know then?" Effective time answers "what was true then?" A query chooses at most one.

## Existing databases

Opening a database created before history adds the history tables and writes one `create` baseline event, with `system/unknown` provenance, for each existing record and relation. Earlier changes cannot be reconstructed.
