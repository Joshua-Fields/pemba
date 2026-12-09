# 06 — Public APIs (Rust, Python, CLI)

The public surface for 0.1.0 is frozen as documented here and in
`PUBLIC_API_AUDIT.md`, including its non-exhaustive extension points. Public API or
on-disk format changes require a specification update in the same change and an
explicit migration/versioning review (CLAUDE.md rule 10). A release-candidate
checkout does not itself approve or publish a release; see `RELEASE-0.4.0.md` for the current release evidence.

---

## 1. Rust (`pemba` facade crate re-exports `pemba-core` + chosen stores)

```rust
pub struct Engine<S: WritableStore> { /* schema: ArcSwap<CompiledSchema>, store: S, config */ }

impl<S: WritableStore> Engine<S> {
    pub fn builder() -> EngineBuilder<S>;

    // ---- schema ----
    pub fn write_schema(&self, source: &str) -> Result<SchemaWriteResult, Error>;
    pub fn read_schema(&self) -> Result<Option<String>, Error>;

    // ---- writes ----
    pub fn write(&self, req: WriteRequest) -> Result<Revision, Error>;
    pub fn write_in<T: WriteTxn>(&self, txn: &mut T, req: WriteRequest)
        -> Result<PendingRevision, Error> where S: SqlStore; // SQL stores only (05 §2, §10)
    pub fn resolve(&self, pending: &PendingRevision) -> Result<Revision, Error>; // ADR-015
    pub fn delete_relationships(&self, filter: RelationshipFilter, limit: Option<usize>)
        -> Result<DeleteResult, Error>;                      // T2.6, 02 §5
    pub fn delete_in<T: WriteTxn>(&self, txn: &mut T, filter: RelationshipFilter, limit: Option<usize>)
        -> Result<PendingDelete, Error> where S: SqlStore;   // T10.4, 05 §10.1

    // ---- reads ----
    pub fn check(&self, req: CheckRequest) -> Result<CheckResponse, Error>;
    pub fn check_str(&self, resource: &str, permission: &str, subject: &str,
                     consistency: Consistency) -> Result<bool, Error>;
    pub fn check_with_trace(&self, req: CheckRequest)
        -> Result<(CheckResponse, CheckTrace), Error>;          // T4.1, 04 §3.8
    pub fn check_with_trace_limit(&self, req: CheckRequest, max_trace_nodes: usize)
        -> Result<(CheckResponse, CheckTrace), Error>;          // per-call cap; 0 -> InvalidRequest
    pub fn check_bulk(&self, items: Vec<CheckItem>, c: Consistency) -> Result<Vec<Result<bool, Error>>, Error>;
    pub fn lookup_resources(&self, req: LookupResourcesRequest) -> Result<LookupResourcesResponse, Error>;
    pub fn lookup_subjects(&self, req: LookupSubjectsRequest) -> Result<LookupSubjectsResponse, Error>;
    pub fn read_relationships(&self, req: ReadRelationshipsRequest) -> Result<ReadRelationshipsResponse, Error>;
    pub fn head_revision(&self) -> Result<Revision, Error>;

    // ---- maintenance ----
    pub fn gc(&self, keep_from: Revision) -> Result<GcStats, Error>;

    // ---- lifetime (§1.2) ----
    pub fn close(&self) -> Result<(), Error>;
    pub fn is_closed(&self) -> bool;
}

#[non_exhaustive]
pub struct EngineConfig {
    pub max_depth: u32,                 // 50
    pub max_write_batch: usize,         // 1000
    pub max_delete_by_filter: usize,    // 10_000
    pub max_lookup_results: u32,        // 1000
    pub max_lookup_nodes: usize,        // 200_000
    pub max_check_fanout: usize,        // 100_000
    pub max_check_reads: u64,           // 200_000 (04 §3.6)
    pub max_trace_nodes: usize,         // 10_000 (04 §3.8); 0 -> InvalidRequest at build
}
impl EngineConfig {                     // one `const fn with_<field>(self, v) -> Self` per field
    pub const fn with_max_depth(self, max_depth: u32) -> Self;
    // ... with_max_write_batch, with_max_delete_by_filter, with_max_lookup_results,
    //     with_max_lookup_nodes, with_max_check_fanout, with_max_check_reads,
    //     with_max_trace_nodes
}
```

`EngineConfig` is `#[non_exhaustive]` (alpha.2): outside `pemba-core` it cannot be built
with a struct literal, not even `..EngineConfig::default()`, so adding a limit never breaks
a caller. Build it from the defaults with the setters; the fields stay readable:
`EngineConfig::default().with_max_depth(100).with_max_trace_nodes(500)`.

Migrations are a store concern, not an engine one (OQ-025 (d)): the store is opened, and its
storage version checked, before any engine exists. SQLite: `SqliteConfig::auto_migrate`
(default `true`) is read by `SqliteStore::open`; the explicit deploy step is
`SqliteStore::migrate(path, &config)` (`05` §4.1). There is no `Engine::migrate` and no
`EngineConfig::auto_migrate`.

Supporting types (defined in T1.2):

```rust
pub struct EngineBuilder<S> { /* store: Option<S>, config */ }
impl<S: WritableStore> EngineBuilder<S> {
    pub fn store(self, store: S) -> Self;               // required
    pub fn config(self, config: EngineConfig) -> Self;  // default EngineConfig::default()
    /// InvalidRequest if no store, or max_write_batch / max_lookup_results is 0;
    /// Schema if the store's current schema no longer compiles. Loads that schema.
    pub fn build(self) -> Result<Engine<S>, Error>;
}

#[non_exhaustive]
pub struct SchemaWriteResult {
    pub version: u64,                   // current schema version (1, 2, ...)
    pub revision: Revision,             // revision that version was written at
    pub changed: bool,                  // false: same hash as current, nothing written
    pub warnings: Vec<SchemaError>,     // W_... diagnostics
}

#[non_exhaustive]
pub struct ReadRelationshipsRequest {
    pub filter: RelationshipFilter,
    pub consistency: Consistency,       // ::new(filter) gives Latest
    pub limit: Option<u32>,             // None = max_lookup_results; 0 or > max -> InvalidRequest
    pub cursor: Option<Relationship>,   // exclusive keyset cursor (previous next_cursor)
}
#[non_exhaustive]
pub struct ReadRelationshipsResponse {
    pub relationships: Vec<Relationship>, // storage-column order (05 §2)
    pub revision: Revision,               // pass Consistency::Exact(revision) for later pages
    pub next_cursor: Option<Relationship>,// None on the last page
}
```

Check types (defined in T1.3; `04` §3.1):

```rust
#[non_exhaustive]
pub struct CheckRequest { pub resource: ObjectRef, pub permission: RelName,
                          pub subject: SubjectRef, pub consistency: Consistency }
#[non_exhaustive]
pub struct CheckResponse { pub allowed: bool, pub revision: Revision, pub stats: EvalStats }
#[non_exhaustive]
pub struct CheckItem { pub resource: ObjectRef, pub permission: RelName,
                       pub subject: SubjectRef }   // CheckRequest minus consistency
#[non_exhaustive]
pub struct EvalStats {
    pub store_reads: u64, pub tuples_read: u64, pub memo_hits: u64,
    pub max_depth_reached: u32,          // root node = depth 1
    pub cycle_passes: u64,               // passes of SCC heads that re-ran (04 §3.6)
    pub elapsed: Duration,               // on the span as `elapsed_us`
}
```

Trace types (defined in T4.1; `04` §3.8 has the semantics of every field):

```rust
#[non_exhaustive] pub struct CheckTrace {
    pub resource: ObjectRef, pub permission: RelName, pub subject: SubjectRef,
    pub allowed: bool, pub revision: Revision, pub stats: EvalStats,
    pub truncated: bool,                 // max_trace_nodes reached; the answer is complete
    pub root: TraceNode,
}
impl CheckTrace {
    pub fn nodes(&self) -> Vec<&TraceNode>;   // pre-order: nodes()[i].id == i
    pub fn to_json(&self) -> String;          // §3.1
    pub fn render(&self) -> String;           // what `pemba check --explain` prints
    pub fn render_ansi(&self) -> String;      // the same with ANSI colour
    pub fn reason(&self) -> String;           // one line for an end user (§3.2), since 0.4.0
}
#[non_exhaustive] pub struct TraceNode {
    pub id: u32, pub node: String, pub kind: TraceKind, pub expr: Option<String>,
    pub role: Option<TraceRole>, pub result: Option<bool>, pub source: TraceSource,
    pub provisional: bool, pub tuple: Option<String>, pub duration: Duration,
    pub truncated: bool, pub children: Vec<TraceNode>,
}
#[non_exhaustive] pub enum TraceKind { Relation, Direct, Wildcard, SubjectSet, SelfMembership,
    Computed, Union, Intersection, Exclusion, ArrowAny, ArrowAll, Undefined }  // as_str(): snake_case
#[non_exhaustive] pub enum TraceSource { Evaluated, MemoHit { of: Option<u32> },
    Cycle { passes: u32 }, CycleHit { of: Option<u32> }, Skipped }
#[non_exhaustive] pub enum TraceRole { Base, Subtracted }
pub const TRACE_FORMAT_VERSION: u32 = 1;
```

Lookup types (defined in T2.4; `04` §5):

```rust
#[non_exhaustive]
pub struct LookupResourcesRequest {
    pub resource_type: TypeName,
    pub permission: RelName,            // a permission or relation of resource_type
    pub subject: SubjectRef,            // Object or Set; Wildcard -> InvalidRequest
    pub consistency: Consistency,       // ::new(resource_type, permission, subject) gives Latest
    pub limit: Option<u32>,             // None = max_lookup_results; 0 or > max -> InvalidRequest
    pub cursor: Option<ObjectId>,       // exclusive: ids strictly after it
}
#[non_exhaustive]
pub struct LookupResourcesResponse {
    pub resource_ids: Vec<ObjectId>,    // ascending byte-wise
    pub next_cursor: Option<ObjectId>,  // last returned id if candidates remain, else None
    pub revision: Revision,             // pass Consistency::Exact(revision) for later pages
}
```

**Paging consistency.** Each `lookup_resources` call is one request on one read snapshot
(`05` §2 "Revision checks"); no snapshot is held between pages. Callers **must** request
every page after the first at `Consistency::Exact(first_page.revision)`: at `Latest` a later
page reads whatever is newest, so resources added or removed between pages can be skipped or
returned twice relative to one revision. A `next_cursor` only says candidates remain, not
that any is allowed, so **a page may be empty**: callers loop, passing each `next_cursor`
back, **until `next_cursor` is `None`**, and must not treat an empty page as the end (OQ-028
(c)). Every page re-runs phase 1 (`04` §5.1);
a page fails as a whole with the first error any candidate's `check` returns, or
`LookupTooLarge` past `max_lookup_nodes` phase 1 nodes.

`lookup_subjects` types (defined in T2.5; `04` §6):

```rust
#[non_exhaustive]
pub struct LookupSubjectsRequest {
    pub resource: ObjectRef,
    pub permission: RelName,
    pub subject_type: TypeName,         // object subjects only
    pub consistency: Consistency,       // ::new(resource, permission, subject_type) gives Latest
}
#[non_exhaustive]
pub struct LookupSubjectsResponse {
    pub subject_ids: Vec<ObjectId>,     // ascending byte-wise; empty if wildcard
    pub wildcard: bool,                 // every object of subject_type (even unwritten) ...
    pub excluded_ids: Vec<ObjectId>,    // ... except these, ascending
    pub revision: Revision,
}
impl LookupSubjectsResponse { pub fn contains(&self, id: &ObjectId) -> bool; }
```

`lookup_subjects` is one request on one snapshot, not paginated. It is one evaluation,
bounded like one `check`: its store reads count against `max_check_reads`
(`ReadLimitExceeded`), and `max_depth` / `max_check_fanout` apply (fan-out counts every
tuple read on a relation, OQ-029). It fails with the same evaluation errors as `check`.
It is **stricter** than `check` about stale tuples (stored tuples the current schema no
longer allows, possible only at revisions before a schema change; `05` §7): it resolves
every stored subject set on each node it reaches, so it may fail with `StaleRelationship`
where `check` short-circuits past the stale tuple after finding a match and succeeds
(OQ-029 (d)).

`check_bulk` returns `Err` for the whole call on `NoSchema`, consistency errors, `Store`,
and `RevisionExpired` raised mid-call by GC; every other error (`InvalidRequest`,
`MaxDepthExceeded`, `NonMonotonicCycle`, `FanoutExceeded`, `ReadLimitExceeded`,
`StaleRelationship`, `AmbiguousWildcardExclusion`) belongs to
its item (OQ-019).

`write` checks, in order: batch size, schema present, op validation (`02` §6), precondition
filters, then the store's duplicates, preconditions and `Create` conflicts (`02` §5).
`read_relationships` and precondition filters must name only types, relations (not
permissions) and subject relations the schema defines, else `InvalidRequest` (OQ-017).
`write_schema` with the same hash as the current schema is a no-op (`05` §7). Otherwise it
fails with `SchemaChangeOrphans(Vec<OrphanReport>)` if any live tuple would fail
validation under the new schema (`03` §10), writing nothing.

T2.6 types:

```rust
#[non_exhaustive]
pub struct OrphanReport {           // one group of live tuples the new schema rejects
    pub resource_type: TypeName, pub relation: RelName,
    pub subject: String,            // "user", "user:*" or "group#member"
    pub count: u64,
    pub code: ErrorCode,            // as a write of one would fail: E_UNKNOWN_TYPE, ...
    pub message: String,
}
#[non_exhaustive]
pub struct DeleteResult { pub deleted: u64, pub more: bool, pub revision: Revision }
#[non_exhaustive]
pub struct PendingDelete { pub deleted: u64, pub more: bool, pub pending: PendingRevision }
#[non_exhaustive]
pub struct GcStats { pub rows_removed: u64, pub horizon: Revision, pub batches: u64 }
```

`delete_relationships(filter, limit)`: `limit` `None` = `max_delete_by_filter` (also the
maximum; 0 or above → `InvalidRequest`); the filter is validated like `read_relationships`'.
One atomic revision; loop while `more`.

`delete_in(txn, filter, limit)` (T10.4) is the same delete inside a transaction the caller
owns, as `write_in` is to `write`: same limit and filter rules, same statements, and it
never commits or rolls back. `resolve(&result.pending)` gives the revision after the commit.
`05` §10.1 has the semantics.

`gc(keep_from)` raises the GC horizon first (its own transaction), then deletes collected
rows in batches of 10 000 (`05` §8). From the moment the horizon moves, `Exact(r)` with
`r < keep_from` fails with `RevisionExpired`; a request already running answers from its
snapshot, in full.

Schema across processes (T2.6, `05` §7): every read request uses the schema version stored
as of its own snapshot, so a schema written by another process is picked up by the next
request, and schema and data never come from different moments. Writes validate against
the newest schema the engine knows and commit only if the store is still at that version;
otherwise the engine reloads and retries (a write can therefore fail validation against a
schema another process just wrote). `StoreError::SchemaChanged` (retryable) surfaces only
if the schema keeps changing for 3 attempts.

`write_in` (T2.2) runs the same checks and the same store write algorithm (`05` §5) inside a
transaction the caller owns, after verifying it is on the store's database
(`SqlStore::check_same_database`, else `ForeignConnectionMismatch`). It never commits or
rolls back, and changes no engine or store state in memory. It returns a
`PendingRevision` (ADR-015): `resolve` turns it into the `Revision` after the caller
commits, and `PendingRevision::resolved()` is `Some` when the number is already known
without I/O (always, on SQLite, where it is allocated inside the write). The revision
exists only once the caller commits: until then reads at it fail with
`RevisionNotYetAvailable`, and **if the caller rolls back, the revision is void** — on
SQLite the next write may be given the same number, so never keep a revision from a
rolled-back transaction. On error the batch's
own statements are undone to a savepoint, but the caller should roll back anyway. With
SQLite, wrap the caller's transaction in `SqliteTxn` and open it with `BEGIN IMMEDIATE`: a
deferred transaction that read before another connection committed cannot take the write
lock, and the write fails with the retryable `StoreError::Conflict` (`05` §5.1).

With Postgres (T5.8), wrap the caller's `postgres::Transaction` in `PgTxn::new(&mut tx)`;
any isolation level works. The revision is assigned at commit, so `resolved()` is `None`
until a `resolve` succeeds (the answer is then cached in the value and its clones).
`resolve` runs on an engine connection in autocommit and fails with `RevisionPending`
while the caller's transaction is open, and `WriteRolledBack` after a rollback or a
rollback to a savepoint that covered the write (`10` §1.6.4). A REPEATABLE READ or
SERIALIZABLE transaction whose snapshot is older than a schema write fails with the
retryable `TRANSACTION_CONFLICT` (OQ-049): retry the whole transaction. The role needs
`SELECT, INSERT, UPDATE` on the store's tables and `USAGE` on its sequences.

`StoreError::Conflict` (`is_retryable()` is true) means the caller's **whole transaction is
stale**, not just the failed statement: it read a snapshot that another connection has since
committed past, so everything it decided on (its own reads, preconditions, application rows)
may be out of date. Roll the whole transaction back and run it again from the start,
re-reading what it depends on; retrying only the `write_in` call inside the same transaction
fails the same way.

Which database errors are `Conflict` (T5.5), so an app can tell "retry with backoff" from
"fail" by `is_retryable()` or the code `TRANSACTION_CONFLICT` alone:

| Store | Retryable `StoreError::Conflict` | Everything else |
|---|---|---|
| SQLite | `SQLITE_BUSY`, `SQLITE_LOCKED`, `SQLITE_BUSY_SNAPSHOT` | `Backend`, not retryable |
| Postgres | SQLSTATE `40001` (serialization failure) and `40P01` (deadlock detected) | `Backend`, not retryable (a unique violation is `UniqueViolation`, which the write algorithm turns into `AlreadyExists`) |

On Postgres, retry with **exponential backoff and jitter**, not at once: a transaction
retried immediately meets the same concurrent partners again (`10` §1.6.8). The spike's
policy, which lost no transaction: up to 10 attempts, sleeping a random
0 .. min(1 s, 10 ms × 2ⁿ) before attempt n. Native writes run in READ COMMITTED and rarely
see either code; SERIALIZABLE app transactions in foreign mode (T5.8) are where 40001
shows up. If the connection fails after `COMMIT` was sent, the outcome is unknown and the
error is `Backend`: the write may have committed, so a retried `Create` can fail with
`AlreadyExists`, while `Touch` and `Delete` are safe to repeat.


```rust
let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
tx.execute("INSERT INTO documents (id) VALUES (?1)", ["readme"])?;
let pending = engine.write_in(&mut SqliteTxn::new(&tx), req)?;
tx.commit()?;                       // only now is the revision real
let rev = engine.resolve(&pending)?;
```

`Engine::check_str(resource, permission, subject, consistency)` is a thin wrapper:
it parses the three components in that order using their existing `FromStr` implementations,
then returns `check`'s `allowed` field. Malformed input returns `Error::Parse(ParseError)`
(code `PARSE`) with the original component input and byte position. All consistency,
schema, limit and store errors propagate unchanged; an error never becomes `false`.

```rust
engine.check_str("document:readme", "view", "user:anne", Consistency::Latest)?; // bool
```

OQ-044 is implemented: only `check_str` is provided. Use typed `WriteRequest` / `WriteOp`
with `write` or `write_in`, `delete_relationships` for filter deletion, and
`pemba_schema::compile(source)` for store-less compilation/validation. CLI schema validation
and Python's existing `Engine.validate_schema` remain available.

### Construction and extension policy (T3.9 / T7.2)

[PUBLIC_API_AUDIT.md](PUBLIC_API_AUDIT.md) inventories every public struct and enum in
publishable crates, including facade re-exports and the separate Postgres crate.
Extensible requests, filters, responses, statistics and fixture reports are
`#[non_exhaustive]`; their public fields remain readable and mutable. Match these types
with `..`. Construct inputs using the following existing/new constructors and then assign
optional fields (not a struct literal or `..Default::default()` literal):

```rust
impl CheckRequest {
    pub fn new(resource: ObjectRef, permission: RelName, subject: SubjectRef) -> Self;
}
impl CheckItem {
    pub fn new(resource: ObjectRef, permission: RelName, subject: SubjectRef) -> Self;
}
impl WriteRequest {                 // also Default, an empty batch
    pub fn new(ops: Vec<WriteOp>) -> Self;
}
impl RelationshipFilter { pub fn new(resource_type: TypeName) -> Self; }
impl ReadRelationshipsRequest { pub fn new(filter: RelationshipFilter) -> Self; }
impl LookupResourcesRequest {
    pub fn new(resource_type: TypeName, permission: RelName, subject: SubjectRef) -> Self;
}
impl LookupSubjectsRequest {
    pub fn new(resource: ObjectRef, permission: RelName, subject_type: TypeName) -> Self;
}
```

Read requests default to `Latest`; page size and cursor default to `None`; filter
restrictions default to `None`; `WriteRequest::new` has no preconditions. For example:

```rust
let mut request = CheckRequest::new("document:readme".parse()?, "view".parse()?, "user:anne".parse()?);
request.consistency = Consistency::AtLeast(rev);
let response = engine.check(request)?;
```

Engine-produced responses need no caller constructor. `EvalStats::default()` remains
available. Custom store implementations construct extensible store values through
`store::ReverseFilter::new(subject_type, subject_id, subject_relation)` (no resource
restrictions initially), `RelationCount::new(resource_type, relation, subject_type,
subject_relation, wildcard, count)`, `StoredSchema::new(version, source, hash, created_rev)`,
`GcStats::new(rows_removed, horizon, batches)` and
`DeleteResult::new(deleted, more, revision)`. Arguments have their corresponding public
field types. Fixture producers use `Failure::new(location, assertion, message)` and
`Report::default()`. These constructors do not change validation or storage semantics.
Existing `EngineConfig`, SQLite and Postgres defaults/setters are retained.

Stable value types (`ObjectRef`, `SubjectRef`, `Relationship`, `Revision` and the fixed
consistency/write/precondition algebra) remain exhaustive; opaque handles retain their
private fields. No on-disk format, Python signature or package version changes here.

Store constructors:

```rust
let store = SqliteStore::open("authz.db", SqliteConfig::default())?;
let store = SqliteStore::open_read_only("authz.db", SqliteConfig::default())?; // T4.1: existing,
                                     // migrated file; never created or migrated; writes fail
let store = MemoryStore::new();
let engine = Engine::builder().store(store).config(cfg).build()?;
engine.write_schema(SCHEMA)?;
```

Postgres (`pemba-store-postgres`, M5): open / migrate (T5.3) and `ReadStore` with a
`REPEATABLE READ` `snapshot()` (T5.4); `WritableStore` and `Engine` use follow in T5.5:

```rust
let config = PostgresConfig::default()    // #[non_exhaustive]; pub fields + with_* setters
    .with_schema("authz")                 // Option<String>; None = current_schema() at open
    .with_pool_size(8)                    // most connections, opened on demand; >= 1
    .with_auto_migrate(false)             // default false (deploy step migrates)
    .with_pinned_certificate_pem(pem);    // Option<String>, PEM text; default None (ADR-017)
PostgresStore::migrate("postgres://app@db/app", &config)?;   // deploy step: one transaction,
                                          // concurrent callers serialise; schema must exist
let store = PostgresStore::open("postgres://app@db/app", config)?;
                                          // NotMigrated / StorageVersionTooNew as SQLite;
                                          // Store error if the server is < 15 or not UTF8
```

The store is blocking. From async Rust, call it (and an engine over it) inside
`tokio::task::spawn_blocking`: the `postgres` crate panics when called on a thread that
is running a tokio runtime (pinned by a test). The `tls` feature (default on) connects
through rustls, verifying the server against the platform trust store; the DSN's
`sslmode` (`disable`, `prefer`, `require`) decides whether TLS is used.

`pinned_certificate_pem` replaces the trust store with one exact certificate (ADR-017,
[guide](guides/postgres-certificates.md)). The server must present those bytes and prove it
holds the key; issuer, name, CA flag and expiry are not checked. TLS becomes mandatory:
`sslmode=prefer` acts as `require`, and `sslmode=disable` is `Error::InvalidRequest`. So is
text that does not hold exactly one certificate, or a build without the `tls` feature. The
check happens at open, and messages never quote the PEM or the DSN. Connections stop when the
server's certificate changes, until the option is updated.

### 1.1 Error type

```rust
#[non_exhaustive]
pub enum Error {
    Schema(SchemaErrors),                          // compile/validate failures, all collected
    SchemaChangeOrphans(Vec<OrphanReport>),
    NoSchema,                                      // read/write before any schema
    InvalidRelationship { rel: String, code: ErrorCode, message: String },
    InvalidRequest { message: String },
    Parse(ParseError),                             // tuple/object strings
    DuplicateInBatch(String),
    AlreadyExists(String),                         // Create on existing tuple
    PreconditionFailed { index: usize },
    BatchTooLarge { max: usize, got: usize },
    RevisionNotYetAvailable { requested: Revision, head: Revision },
    RevisionExpired { requested: Revision, horizon: Revision },
    MaxDepthExceeded { path: Vec<String> },
    NonMonotonicCycle { path: Vec<String> },
    FanoutExceeded { node: String, max: usize },
    ReadLimitExceeded { max: u64 },               // more than max_check_reads store reads (04 §3.6)
    StaleRelationship { tuple: String, relation: String }, // stored tuple the schema no longer allows (04 §3.3)
    AmbiguousWildcardExclusion { wildcard: String, subject: String }, // t:* under a subtracted side vs a subject-set subject (04 §3.3, T3.4b)
    LookupTooLarge { max: usize },
    NotMigrated,
    StorageVersionTooNew { found: u32, supported: u32 },
    ForeignConnectionMismatch,
    Store(StoreError),
}
```
`InvalidRelationship.code` is a `pemba_schema::ErrorCode` (`E_UNKNOWN_TYPE`,
`E_UNKNOWN_RELATION`, `E_WRITE_TO_PERMISSION`, `E_SUBJECT_TYPE_NOT_ALLOWED`; `02` §6).
Every variant has a stable machine code (`Error::code() -> &'static str`, e.g.
`"MAX_DEPTH_EXCEEDED"`) used by the Python exception mapping. Codes so far: `SCHEMA_ERROR`,
`NO_SCHEMA`, `INVALID_RELATIONSHIP`, `INVALID_REQUEST`, `PARSE`, `DUPLICATE_IN_BATCH`,
`ALREADY_EXISTS`, `PRECONDITION_FAILED`, `BATCH_TOO_LARGE`, `REVISION_NOT_YET_AVAILABLE`,
`REVISION_EXPIRED`, `STORE_ERROR`, `MAX_DEPTH_EXCEEDED`, `NON_MONOTONIC_CYCLE`,
`FANOUT_EXCEEDED`, `READ_LIMIT_EXCEEDED`, `STALE_RELATIONSHIP`, `NOT_MIGRATED`,
`STORAGE_VERSION_TOO_NEW`, `FOREIGN_CONNECTION_MISMATCH`, `LOOKUP_TOO_LARGE` (T2.4),
`SCHEMA_CHANGE_ORPHANS` (T2.6), `TRANSACTION_CONFLICT` (T3.1: `Store(StoreError::Conflict)`,
split from `STORE_ERROR` so the code alone tells a caller to retry the whole transaction),
`AMBIGUOUS_WILDCARD_EXCLUSION` (T3.4b), `REVISION_PENDING` and `WRITE_ROLLED_BACK` (T5.8,
from `Engine::resolve` on Postgres), `ENGINE_CLOSED` (T10.3: `Store(StoreError::Closed)`,
§1.2);
variants added later use their name in SCREAMING_SNAKE case. Runtime codes never carry the
`E_` prefix, which belongs to schema diagnostics (`ErrorCode`). `Error::CODES` lists every
code `code()` can return.

**`Consistency::Exact(r)` is not history.** It evaluates the *current* schema over the
data as of `r`, not what was allowed at `r` (`04` §1, OQ-030): after `banned` is removed
from `view = viewer - banned`, a check at an `Exact` revision from before the removal no
longer subtracts `banned`. It is not an audit log.

### 1.2 Closing an engine (T10.3, 0.4.0)

`close()` releases what the engine's store holds, without waiting for the engine to be
dropped. Dropping still works; `close` is for when the release has to happen at a known
moment, such as before dropping a test database, however many references to the engine
remain (a retained `PendingRevision` or `iter_resources` iterator is one).

- **What it closes.** Every pooled connection: the Postgres pool, and SQLite's readers and
  writer. A memory store discards its data. A caller's own connections and transactions
  are never touched, including ones that have written through `write_in`.
- **Idempotent.** A second or concurrent `close` returns `Ok(())`, once the store is
  closed. `is_closed()` is true from the moment the first `close` starts.
- **Use after close.** Every other method returns `Err(Error::Store(StoreError::Closed))`,
  code `ENGINE_CLOSED`, not retryable. That includes anything the engine could answer
  without I/O, and the store reached through `Engine::store()`. It is never `Ok(false)`,
  `Ok(true)`, an empty result or a no-op. An engine does not reopen: open a new one.
- **Calls in flight.** `close` first stops new calls, then blocks until every connection is
  closed. A call that already holds a connection finishes normally, and its transaction
  commits or rolls back as usual. A call that needs a connection it does not yet hold
  (waiting for a pool slot, or a later step such as the next `gc` batch or lookup page)
  fails with `ENGINE_CLOSED`. So a running call either gives its normal answer or fails with
  that code. A batch or transaction already committed stays committed.
- **No timeout.** `close` waits as long as the calls in flight take, and a Postgres
  statement can wait on a lock indefinitely. Do not call it from a thread that holds
  something an in-flight call needs: an open transaction whose locks another thread's
  engine call is waiting on, or a store snapshot of its own.
- **When it returns,** pemba has closed all its connections. A Postgres backend exits
  just after its client disconnects; `DROP DATABASE` allows for that (it waits up to 5 s for
  exiting sessions), so it succeeds without `WITH (FORCE)` straight after `close`. SQLite
  releases the database file, deletable on Windows if the app has no connection of its own
  on it.
- **Pending revisions.** `close` does not affect a caller's transaction. A
  `PendingRevision::resolved()` already known stays known, but `Engine::resolve` is a use of
  the engine, so it fails with `ENGINE_CLOSED`, and an unresolved Postgres write's revision
  cannot be learned from a closed engine. Resolve before closing.
- **Errors from `close`.** Only `StoreError::Poisoned`. A connection failing as it closes is
  not reported: it is being discarded either way. The engine is closed to new calls even
  then, and `close` may be called again.
- **Custom stores.** `WritableStore::close` is a provided method that does nothing (`05`
  §2), so existing stores keep compiling. The engine enforces use-after-close whatever the
  store does; a store holding connections overrides `close` to release them.
- **Fork.** An engine is not fork-safe, and neither is closing one in a child process: on
  Postgres it would end sessions the parent still uses. Open engines after forking.
- **Async Rust.** `close` is blocking, like every other call on the Postgres store: use
  `tokio::task::spawn_blocking`, never a runtime thread.

Acceptance criteria: `08` T10.3.

---

## 2. Python (`pemba` package, built from `pemba-py`)

### 2.1 Usage

```python
import sqlite3
from pemba import Engine

SCHEMA = """
definition user {}

definition document {
    relation owner: user
    relation viewer: user
    permission view = viewer + owner
}
"""

engine = Engine.sqlite("app.db")              # or Engine.memory()
engine.write_schema(SCHEMA)                   # or open("authz.zed").read()

rev = engine.write(touch=["document:readme#viewer@user:anne"])
engine.check("document:readme", "view", "user:anne", at_least=rev)    # True
engine.check("document:readme#view@user:bob")                          # single-string form

engine.lookup_resources("document", "view", "user:anne")              # LookupResult(ids=[...], cursor=None, revision=..)
engine.lookup_subjects("document:readme", "view", "user")             # SubjectsResult(ids, wildcard, excluded, revision)

# transactional with app data (headline feature)
conn = sqlite3.connect("app.db", isolation_level=None)
conn.execute("CREATE TABLE IF NOT EXISTS documents (id TEXT PRIMARY KEY, title TEXT NOT NULL)")
conn.execute("BEGIN IMMEDIATE")
conn.execute("INSERT INTO documents(id, title) VALUES (?, ?)", ("readme", "Readme"))
pending = engine.write(touch=["document:readme#owner@user:anne"], conn=conn)
conn.execute("COMMIT")
engine.check("document:readme#view@user:anne", at_least=pending)  # True
```

### 2.2 Signatures (ship as `pemba/__init__.pyi`)

```python
MIN_SQLITE_VERSION: str   # "3.26.0": oldest sqlite3.sqlite_version Engine.sqlite() accepts

class Revision(int): ...

class PendingRevision:                 # what write(..., conn=) returns (ADR-015)
    def revision(self) -> Revision: ...  # the number; call after commit. Postgres:
                                         # RevisionPending before it, WriteRolledBack after
                                         # a rollback; cached once known
    @property
    def resolved(self) -> bool: ...      # True once known (always, on SQLite)
    # int(p) / operator.index(p): TypeError; call p.revision() after commit instead.
    # No comparison or arithmetic operators: p == 3 is False, p + 1 raises TypeError.

class Engine:
    @staticmethod
    def sqlite(path: str | os.PathLike[str], *, reader_pool: int = 4,
               busy_timeout_ms: int = 5000, auto_migrate: bool = True,
               max_depth: int = 50) -> "Engine": ...
    @staticmethod
    def postgres(dsn: str, *, schema: str | None = None, pool_size: int = 8,
                 auto_migrate: bool = False, max_depth: int = 50,
                 pinned_certificate_pem: str | None = None) -> "Engine": ...  # T5.9, ADR-017
    @staticmethod
    def memory(*, max_depth: int = 50) -> "Engine": ...

    def write_schema(self, source: str) -> int: ...                 # schema version
    def read_schema(self) -> str | None: ...
    @staticmethod
    def validate_schema(source: str) -> list["Diagnostic"]: ...      # errors + warnings, never raises

    def write(self, *, touch: Iterable[str | Relationship] = (),
              create: Iterable[str | Relationship] = (),
              delete: Iterable[str | Relationship] = (),
              preconditions: Iterable["Precondition"] = (),
              conn: Any | None = None, allow_autocommit: bool = False
              ) -> Revision | PendingRevision: ...  # PendingRevision iff conn= (05 §10)
    def delete_relationships(self, *, resource_type: str, resource_id: str | None = None,
                             relation: str | None = None, subject_type: str | None = None,
                             subject_id: str | None = None,
                             subject_relation: str | None = None,
                             limit: int | None = None, conn: Any | None = None,
                             allow_autocommit: bool = False
                             ) -> "DeleteResult" | "PendingDelete": ...  # PendingDelete iff conn= (05 §10.1)

    @overload
    def check(self, tuple_str: str, /, *, at_least: int | PendingRevision | None = None,
              at_exactly: int | None = None) -> bool: ...
    @overload
    def check(self, resource: str, permission: str, subject: str, /, *,
              at_least: int | PendingRevision | None = None, at_exactly: int | None = None) -> bool: ...
    def check_detailed(self, resource: str, permission: str, subject: str, /, *,
                       at_least: int | PendingRevision | None = None, at_exactly: int | None = None) -> "CheckResult": ...
    @overload
    def check_with_trace(self, tuple_str: str, /, *, at_least: int | PendingRevision | None = None,
                         at_exactly: int | None = None,
                         max_trace_nodes: int = 10_000) -> "CheckTrace": ...   # T4.1
    @overload
    def check_with_trace(self, resource: str, permission: str, subject: str, /, *,
                         at_least: int | PendingRevision | None = None, at_exactly: int | None = None,
                         max_trace_nodes: int = 10_000) -> "CheckTrace": ...
    # max_trace_nodes < 1 -> ValueError; past it .truncated is True, the answer complete
    def check_bulk(self, items: Sequence[tuple[str, str, str]], /, *,
                   at_least: int | PendingRevision | None = None, at_exactly: int | None = None
                   ) -> list[bool | "PembaError"]: ...

    def lookup_resources(self, resource_type: str, permission: str, subject: str, /, *,
                         limit: int | None = None, cursor: str | None = None,
                         at_least: int | PendingRevision | None = None, at_exactly: int | None = None) -> "LookupResult": ...
    def iter_resources(self, resource_type: str, permission: str, subject: str, /, *,
                       at_least: int | PendingRevision | None = None, at_exactly: int | None = None
                       ) -> Iterator[str]: ...                       # pages internally at one revision
    def lookup_subjects(self, resource: str, permission: str, subject_type: str, /, *,
                        at_least: int | PendingRevision | None = None, at_exactly: int | None = None) -> "SubjectsResult": ...
    def read_relationships(self, *, resource_type: str, resource_id: str | None = None,
                           relation: str | None = None, subject_type: str | None = None,
                           subject_id: str | None = None, subject_relation: str | None = None,
                           at_least: int | PendingRevision | None = None, at_exactly: int | None = None
                           ) -> list["Relationship"]: ...            # every page, at one revision
    def head_revision(self) -> Revision: ...
    def gc(self, keep_from: int) -> "GcStats": ...

    def close(self) -> None: ...                  # §1.2; idempotent, blocks for calls in flight
    @property
    def closed(self) -> bool: ...
    def __enter__(self) -> Self: ...              # EngineClosedError if already closed
    def __exit__(self, exc_type: type[BaseException] | None, exc: BaseException | None,
                 tb: types.TracebackType | None) -> None: ...  # close(); never swallows exc

class PendingDelete(PendingRevision):     # what delete_relationships(..., conn=) returns
    deleted: int                         # rows this call marked, visible once committed
    more: bool                           # the limit cut it short: call again in the transaction

class Relationship:                       # frozen; str() is the tuple string
    def __init__(self, resource_type: str, resource_id: str, relation: str,
                 subject_type: str, subject_id: str, subject_relation: str | None = None) -> None: ...
    @staticmethod
    def parse(s: str) -> "Relationship": ...

class CheckTrace:                         # frozen; T4.1
    allowed: bool; revision: Revision; truncated: bool; root: "TraceNode"
    def to_dict(self) -> dict[str, Any]: ...  # exactly the `pemba check --json` shape (§3.1)
    def render(self) -> str: ...              # exactly the `--explain` text, no colour
    def reason(self) -> str: ...              # one line for an end user (§3.2), since 0.4.0

class TraceNode:                          # frozen; fields as in §3.1, `duration_ns: int`
    id: int; node: str; kind: str; expr: str | None; role: str | None
    result: bool | None; source: str; ref: int | None; passes: int | None
    provisional: bool; tuple: str | None; duration_ns: int; truncated: bool
    children: list["TraceNode"]

class Precondition:                       # frozen; filters as in delete_relationships
    @staticmethod
    def must_exist(*, resource_type: str, **filter: str | None) -> "Precondition": ...
    @staticmethod
    def must_not_exist(*, resource_type: str, **filter: str | None) -> "Precondition": ...
```

Rules:
- Consistency is spelled out as the keyword-only `at_least` / `at_exactly` on every read,
  rather than `**consistency`, so `mypy --strict` checks it. They are mutually exclusive
  (`ValueError`). Neither → `Latest`. A negative revision → `ValueError`.
- `at_exactly=r` has the Rust `Exact(r)` meaning: **the current schema applied to the data
  as of `r`**, not what was allowed at `r`. If `view = viewer - banned` loses `banned`, a
  check at an older `at_exactly` no longer subtracts `banned`. It is not an audit log
  (`04` §1, OQ-030).
- Filters (`delete_relationships`, `read_relationships`, `Precondition`): `None` matches
  anything; `subject_relation=""` matches only subjects without a relation (plain objects
  and wildcards). A wildcard subject has `subject_id == "*"`.
- `iter_resources` pins the revision of its first page (`Exact`) for every later page and
  stops only when the cursor runs out (pages may be empty, `06` §1). It fetches lazily.
- `read_relationships` returns every match, paging internally at the first page's
  revision; bound it with filters.
- Malformed tuple/object strings raise `ValueError` (argument mistakes), not `PembaError`.
- Native unsigned integer arguments (for example, `lookup_resources(limit=...)` as
  `u32` and `delete_relationships(limit=...)` as `usize`) reject negative or
  unrepresentable integers with built-in `OverflowError` during argument conversion.
  Representable limits of zero or above the engine's configured maximum instead raise
  `InvalidRequestError`. These are existing argument-conversion rules, not new limits.
- Migration is a store concern (OQ-025 (d)), so there is no `Engine.migrate()`:
  `Engine.sqlite(path)` migrates on open while `auto_migrate=True` (the default); a
  production deploy step runs `Engine.sqlite(path, auto_migrate=True)` once, and app
  processes open with `auto_migrate=False` (`NotMigrated` if the step was skipped). An
  instance method could never run where it matters: with `auto_migrate=False` an
  unmigrated database fails in `Engine.sqlite` before any engine exists.
- Memory- and Postgres-engine calls release the GIL (`10` §2.2). SQLite-engine calls run one at a time per engine
  and hold the GIL throughout, because every statement is a call into `sqlite3` (§2.5,
  OQ-033 (b)). Other Python threads still run while SQLite itself works or waits on a
  lock (`sqlite3` releases the GIL there).
- `write(..., conn=c)` runs the batch inside `c`'s open transaction (`05` §10): `c` is a
  `sqlite3.Connection` on the engine's database file (else `TypeError`, or
  `StorageError` `FOREIGN_CONNECTION_MISMATCH` for another file); the caller commits or
  rolls back, and the returned `PendingRevision` is readable only after commit. Pass it
  as `at_least=` or call `.revision()` after commit; `at_exactly=` takes only a revision. No open
  transaction → `ValueError` unless `allow_autocommit=True`. `allow_autocommit=True`
  requires `conn`; without it, `ValueError`. Memory engine → `ValueError`.
- On a Postgres engine (T5.9, `10` §2.3), `c` is a psycopg 3 or psycopg2 connection, a
  SQLAlchemy `Session` or `Connection` on one, or `django.db.connection`, recognised by
  duck typing (pemba imports none of them). Its database must be the engine's (else
  `FOREIGN_CONNECTION_MISMATCH`). The returned `PendingRevision` is unresolved: `.revision()`
  raises `RevisionPending` before the commit and `WriteRolledBack` after a rollback (or a
  rollback to a savepoint covering the write), and caches the answer.
  - A raw psycopg connection outside autocommit is in a transaction from its first
    statement, which the app commits. In autocommit with none open: `ValueError`, unless
    `allow_autocommit=True`, when pemba wraps the write in its own `BEGIN` … `COMMIT` and
    returns a resolved `PendingRevision`.
  - SQLAlchemy and Django must already be in a transaction (`session.begin()`,
    `connection.begin()`, `transaction.atomic()`), `allow_autocommit` or not: pemba never
    opens or commits one on a connection they manage (OQ-055).
  - A connection in a failed transaction, or with a statement in progress: `ValueError`.
    An async connection or session: `TypeError`; from async code, use
    `AsyncSession.run_sync(lambda s: engine.write(..., conn=s))`, which works (`10` §2.4).
  - The first time an engine resolves a write whose revision was assigned before
    `COMMIT` (`SET CONSTRAINTS ALL IMMEDIATE`; Django's `check_constraints()` runs it, and
    Django's `TestCase` calls that after every test), it raises `pemba.PembaWarning`
    (`10` §1.6.7).
- `Engine` is thread-safe; share one instance per process. Not fork-safe: create it after
  forking (document for gunicorn `--preload` users).
- `delete_relationships(..., conn=c)` (T10.4, `05` §10.1) takes the same `c` as `write`, with
  the same checks and errors, and returns a `PendingDelete`: a `PendingRevision` that also has
  `deleted` and `more`. Pass it as `at_least=` or call `.revision()` after commit. **Check
  `more`**, or a delete over `limit` leaves relationships behind: loop in the same transaction.
- `close()` and `with pemba.Engine.postgres(...) as engine:` have the Rust semantics of
  §1.2, raising `EngineClosedError` where Rust returns `ENGINE_CLOSED`. `close()` waits with
  the GIL released, so in-flight calls can finish. On a SQLite engine it takes its turn among
  the requests, which run one at a time. Argument mistakes on a closed engine still raise
  `ValueError` / `TypeError` first; a valid call raises `EngineClosedError`, including
  `write(conn=)`, which then sends nothing on `conn`. `Engine.validate_schema` is static and
  needs no open engine. An `iter_resources` iterator raises at its next page.
  `PendingRevision.revision()` returns a known or cached number without using the engine, and
  raises `EngineClosedError` if it would have to ask a closed one.
- Dataclass-like result types (`Relationship`, `Precondition`, `CheckResult`,
  `LookupResult`, `SubjectsResult`, `Diagnostic`, `GcStats`, `DeleteResult`,
  `OrphanReport`) are frozen `#[pyclass]`es with `__repr__`, `__eq__`, `__hash__` where
  sensible. Revisions in them are `Revision`.

### 2.2.1 Async foreign writes and reads (0.2.0)

These additions target 0.2.0; they do not change 0.1.0.
Publication and verification are recorded separately in `RELEASE-0.2.0.md`.
`Engine.write_async(*, touch=None, create=None, delete=None, preconditions=None,
conn, allow_autocommit=False)` returns a coroutine yielding `PendingRevision`.
It requires a Postgres engine and psycopg `AsyncConnection`, asyncpg `Connection`,
or SQLAlchemy `AsyncSession`/`AsyncConnection` over either driver. The caller owns
the transaction and must commit before resolving. SQLAlchemy/asyncpg require an
explicit transaction; only raw psycopg supports the existing autocommit opt-in.
Same validation, preconditions, database identity checks and error mapping as `write`.
Synchronous `write` still rejects raw async connections.

`Engine.delete_relationships_async(*, resource_type, resource_id=None, relation=None,
subject_type=None, subject_id=None, subject_relation=None, limit=None, conn,
allow_autocommit=False)` (T10.4) returns a coroutine yielding `PendingDelete`. Same engines,
connections, transaction rules and cancellation as `write_async`; same filter rules as
`delete_relationships`. Synchronous `delete_relationships` rejects raw async connections.

`from pemba import aio` exposes `await aio.check(engine, ...)`,
`await aio.lookup_resources(engine, ...)`, `await aio.lookup_subjects(engine, ...)`
and `await aio.resolve(pending)`. Reads forward the synchronous API's arguments,
return types and exceptions through `asyncio.to_thread`; they use engine-owned
connections. `resolve` calls `pending.revision()` in a worker, preserving
`RevisionPending` and `WriteRolledBack`.

`await aio.close(engine)` runs `engine.close()` in a worker (T10.3, §1.2): it can wait for
calls in flight, so it must not block the event loop, and `engine.close()` called directly on
a loop can deadlock with a `write_async` whose statements need that loop. It has no
`async with` form; use `try` / `finally`. Cancelling the await does not stop the close: the
engine is closed either way, and awaiting `aio.close` again waits for it. A cancelled read's
worker counts as in flight until it finishes. A `write_async` in flight runs on the caller's
connection and may still complete, or fail with `EngineClosedError` if it needs the engine's
own connection; either way the caller still owns commit or rollback.

Cancelling a read does not stop its worker. Cancelling `write_async` stops further
statements and waits for in-flight work before raising `CancelledError`, so caller
rollback does not race the worker. The transaction may be partially written: roll
back after any cancellation/error. Do not use/release a foreign connection concurrently
with its write. See `10` §2.4 and OQ-064; no async runtime or async Rust store is added.

### 2.3 Exceptions

```text
PembaError(Exception)               .code: str  (Rust Error::code()), .retryable: bool
├── SchemaError                      SCHEMA_ERROR; .diagnostics: list[Diagnostic]
├── SchemaChangeOrphansError         SCHEMA_CHANGE_ORPHANS; .orphans: list[OrphanReport] (per-group counts)
├── NoSchemaError                    NO_SCHEMA
├── InvalidRelationshipError         INVALID_RELATIONSHIP; .relationship: str, .reason: str (E_ code)
├── InvalidRequestError              INVALID_REQUEST, BATCH_TOO_LARGE
├── ConsistencyError                 REVISION_NOT_YET_AVAILABLE, REVISION_EXPIRED
│   ├── RevisionPending              REVISION_PENDING (Postgres, before the commit; T5.9)
│   └── WriteRolledBack              WRITE_ROLLED_BACK (Postgres, after a rollback; T5.9)
├── EvaluationLimitError             MAX_DEPTH_EXCEEDED, FANOUT_EXCEEDED, READ_LIMIT_EXCEEDED,
│                                    LOOKUP_TOO_LARGE, NON_MONOTONIC_CYCLE
├── StaleRelationshipError           STALE_RELATIONSHIP; .relationship: str
├── AmbiguousWildcardExclusionError  AMBIGUOUS_WILDCARD_EXCLUSION; .relationship: str (the
│                                    stored t:*), .subject: str (04 §3.3, T3.4b)
├── WriteConflictError               ALREADY_EXISTS, PRECONDITION_FAILED, DUPLICATE_IN_BATCH
└── StorageError                     STORE_ERROR, NOT_MIGRATED, STORAGE_VERSION_TOO_NEW,
    │                                FOREIGN_CONNECTION_MISMATCH
    ├── TransactionConflictError     TRANSACTION_CONFLICT: retry the whole transaction
    └── EngineClosedError            ENGINE_CLOSED: the engine was closed (§1.2); open a new one
```
Every `Error::code()` maps to exactly one class (tested by iterating `Error::CODES`).
Rust `Error::Parse` (`PARSE`) maps to built-in `ValueError`, preserving Python argument
parse errors; it is the exception to the `PembaError` hierarchy above. No new Python
exception or signature is added.
`pemba.PembaWarning(UserWarning)` is a warning, not an error: raised once per engine for
something that works but costs more than it should (on Postgres, an early trigger
firing, `10` §1.6.7).
`retryable` is `StoreError::is_retryable()` (true for `TRANSACTION_CONFLICT` and a
persistent `SchemaChanged`), else false.
Python argument mistakes raise built-in `ValueError` / `TypeError` (or `OverflowError`
for native integer conversion as above), not `PembaError`.

### 2.4 FastAPI helper (`pemba.contrib.fastapi`, since 0.3.0)

```python
from pemba.contrib.fastapi import Authz

def current_subject(request):
    user_id = request.state.user_id  # Set by your authentication; None when there is no user.
    return None if user_id is None else f"user:{user_id}"

authz = Authz(engine, subject=current_subject,
              unauthenticated_headers={"WWW-Authenticate": "Bearer"})

@app.get("/documents/{doc_id}")
def get_doc(doc_id: str, _=Depends(authz.require("document", "view", path_param="doc_id"))):
    ...
```

```python
class Authz:
    def __init__(self, engine: Engine, *, subject: Callable[[Request], str | None],
                 deny_status: int = 403, deny_detail: str = "Forbidden",
                 unauthenticated_headers: Mapping[str, str] | None = None) -> None: ...
    def require(self, resource_type: str, permission: str, *, path_param: str,
                at_least: Callable[[Request], int | PendingRevision | None] | None = None
                ) -> Callable[[Request], None]: ...
```

Pure Python, optional extra `pip install pemba[fastapi]`. `import pemba` does not import
FastAPI; importing this module without it raises `ImportError` naming the extra. User guide:
`docs/guides/fastapi.md`. Decisions: OQ-067.

The route body runs only after `Engine.check` returned `True`. The dependency is a `def`, so
FastAPI runs `subject` and the check in its threadpool on `def` and `async def` routes alike;
`pemba.aio` is not used, because it leaves `subject` on the event loop and requires asyncio.

| Outcome | Raises |
|---|---|
| `check` returned anything but `True` | `HTTPException(deny_status, deny_detail)`, 403 by default |
| `check` raised `STORE_ERROR` or `TRANSACTION_CONFLICT`, the only transient codes | `HTTPException(503)`, fixed detail; cause logged at `ERROR` and on `__cause__` |
| `check` raised `REVISION_NOT_YET_AVAILABLE`: the bound is ahead of the store | `HTTPException(409)`, fixed detail; one `INFO` line and no traceback, because a client can send the bound and must not be able to trip 5xx alerts; cause on `__cause__` |
| `check` raised any other `PembaError`, including a code added later: unknown type or permission, no schema, an evaluation limit (depth, fan-out, reads), an expired or pending revision, a store not migrated | That exception, unchanged: a 500 |
| The id is not a valid object id for the type | `HTTPException(422)`, fixed detail, no `check` |
| `subject` returned `None`, or a subject whose id is empty or exactly `None` | `HTTPException(401)`, fixed detail, `unauthenticated_headers`, no `check` |
| `subject` raised | That exception, unchanged (an `HTTPException` is how an app sends its own 401) |
| `subject` returned a non-`str`, a malformed subject, `type:*` or a subject set | `TypeError` / `ValueError`, no `check`: a 500 |
| `path_param` is not in `request.path_params` | `LookupError`, no `check`: a 500. Never read from the query |
| `at_least` raised, or `check` refused its value | That exception (`TypeError`, `ValueError`): a 500 |

- **Departures from the first version of this section:** 503 is an allowlist of transient codes,
  not every `PembaError`: a retry cannot fix a misspelled permission or an evaluation limit, and
  a permanent mistake must not look like an outage (OQ-067). A refused id is 422, not 503. It
  raises `ValueError`, and a client must not be able to make its input look like a store
  outage. The helper parses the id and the subject separately before `check`, because the
  engine raises `ValueError` for both, and only the id is the client's fault. A `ValueError`
  from `check` itself is therefore a server error.
- `deny_status` must be 400 to 499 (`ValueError`), and neither `deny_status` nor `deny_detail`
  reaches any other row of the table. `unauthenticated_headers` reaches the helper's 401 only.
  RFC 9110 §15.5.2 requires a 401 to carry `WWW-Authenticate`; the helper does not know the
  scheme and leaves it to the application, so without this argument its 401 has no such header.
- `Latest` by default (`04` §1). `at_least` is a per-request callable; `None` means no bound. A
  bound the store has not reached is a 409, as in the table. `at_exactly` is not offered: a gate
  must not answer from before a revocation.
- The check runs before FastAPI validates the route's parameters and reads the raw path value.
  A body parameter that changes it (a normalising validator, a coercion to `int` or `UUID`) can
  read a different object than the one checked. A path convertor runs first, so it is safe.
- `check` gets three arguments, never the tuple string, so an id cannot supply a subject.
- `subject`, `at_least`, `resource_type`, `permission` and `path_param` are validated when
  `Authz` or `require` is called. `async def` callables raise `TypeError` there.
- `subject_id == "None"` is refused because `f"user:{None}"` parses, and a `user:*` grant would
  admit it. Such an id cannot pass this helper. An empty id (`f"user:{''}"`) is refused the same
  way. Other strings such as `null` are not blocklisted: the callable must return `None` when
  there is no user, as above, rather than format a missing value.

### 2.5 SQLite in the same process

`Engine.sqlite()` runs on **CPython's own `sqlite3` module**. The engine shares the
interpreter's SQLite library and bundles none (ADR-006, OQ-032). It requires that library
to be at least `pemba.MIN_SQLITE_VERSION` (`05` §4.3), and refuses an older one with a
`StorageError` naming both versions.

Safe in the same process on the same database file: `sqlite3`, and everything built on it
(SQLAlchemy's `sqlite` / `pysqlite` dialect, Django, `aiosqlite`, `sqlite-utils`). **Not
safe:** `apsw`, `pysqlite3-binary`, `sqlean.py`, or any module, extension or
`ctypes`-loaded library that brings its own SQLite, and any code that `open()`s and
`close()`s the database or its `-wal`/`-shm` files directly (backups included; use
`sqlite3.Connection.backup`). Why: on Linux and macOS, SQLite's locks are POSIX `fcntl`
locks, which belong to the process, and a `close()` of any descriptor on the file
silently releases all of them. SQLite works around this with a process-wide list of open
files, but each SQLite copy keeps its own list. A close by one copy therefore drops the
other's locks: another process can then write at the same time, and one of the commits is
lost or the database corrupted, with no error anywhere. pemba's T3.2 probe lost a
committed transaction exactly this way
(<https://www.sqlite.org/howtocorrupt.html>, §2.2–2.3). Windows locks per handle and is
not affected, but the same rule applies so code stays portable.

### 2.6 Test helpers (`pemba.testing`, `pemba.pytest_plugin`, since 0.4.0)

For an application's own test suite. `pemba.testing` needs no test framework:

```python
def assert_allowed(engine, *query, at_least=None, at_exactly=None, msg=None) -> CheckTrace: ...
def assert_denied(engine, *query, at_least=None, at_exactly=None, msg=None) -> CheckTrace: ...
@contextmanager
def postgres_schema(url, *, prefix="pemba_test") -> Iterator[str]: ...
@contextmanager
def postgres_engine(url, authz_schema=None, *, schema=None, pool_size=2, max_depth=50) -> Iterator[Engine]: ...
```

- `query` is a tuple string or resource, permission and subject, as for `check`; any other
  count is a `TypeError`. The check runs through `check_with_trace`, so it has `check`'s
  answer and errors: **an evaluation error propagates**, never becoming a pass or a failed
  assertion (fail closed). On the wrong answer the `AssertionError` holds `msg` (if given),
  `expected allowed: ` or `expected denied: ` with `CheckTrace.reason()`, a blank line, and
  `render()`.
- `postgres_schema` creates `<prefix>_<32 hex>` and drops it with `CASCADE` on exit, even
  after an exception. `prefix` must match `[a-z_][a-z0-9_]{0,29}` (`ValueError` otherwise),
  so the name needs no escaping. It uses psycopg 3, else psycopg2, with autocommit; with
  neither installed it raises `ImportError` naming them. pemba does not depend on either.
- `postgres_engine` opens `Engine.postgres(url, schema=..., auto_migrate=True)` in the given
  schema, or a fresh one from `postgres_schema` when `schema=None`, writes `authz_schema` if
  given, and on exit calls `Engine.close()` before any drop. A given schema is not dropped.

`pemba.pytest_plugin` wraps these as fixtures. It is opt-in (`pytest_plugins =
["pemba.pytest_plugin"]` in a `conftest.py`); there is no `pytest11` entry point, so pemba
never loads into a test run that did not ask for it. Fixtures: `pemba_postgres_url`
(session scope; `PEMBA_TEST_POSTGRES_URL`, else the test is skipped), `pemba_authz_schema`
(`None`), `pemba_postgres_schema` and `pemba_engine` (function scope). Applications
override `pemba_postgres_url` and `pemba_authz_schema` to supply their own.

---

## 3. CLI (`pemba-cli`, binary name `pemba`)

```text
pemba schema validate <file.zed>           exit 0 ok / 1 errors; prints rustc-style diagnostics
pemba schema fmt <file.zed> [--check]      canonical formatting
pemba test <fixture.yaml>...               runs fixture files (docs/07 §3); exit 1 on failure
pemba check <resource>#<permission>@<subject> (--fixture f.yaml | --db app.db)
            [--explain | --json] [--at-exactly REV] [--color auto|always|never]
pemba migrate --db app.db                  (not yet implemented)
```
Use `clap` (derive). Colour (only `check --explain` uses it) is plain ANSI SGR codes, no
crate, chosen by `check --color`: `auto` (the default) colours only when stdout is a
terminal and `NO_COLOR` is unset or empty; `always` colours even a pipe and overrides
`NO_COLOR`; `never` does not colour. `--color` is accepted, and has no effect, without
`--explain`.

`check` (T4.1) evaluates one check. `--fixture` loads a fixture file's `schema` (or
`schemaFile`) and `relationships` into a memory store, ignoring its assertions and steps;
the schema is revision 1 and the relationships, in batches of `max_write_batch`, follow.
`--db` opens an existing SQLite database read-only (`SqliteStore::open_read_only`, `05`
§4.1): never created, migrated or written; an older or newer storage version, a database
not in WAL mode, or a missing file is exit 2. Without `--explain` or `--json` it prints `allowed
(revision N)` or `denied (revision N)`. `--explain` prints `CheckTrace::render()` (colour
as above): a header line, then the tree, one node per line with `✓`/`✗` (`·` for skipped),
the stored tuple that matched after `←`, subject sets as `via <stored tuple>`, memo hits
and cycle hits as `(see above)`, cycle heads with their pass count, and evaluated
branches that did not decide the answer marked `(not needed)`. An exclusion denied by its
subtracted side has both sides on the granting path: the base's grant and what removed it.
In colour a `denied:` header is red, granting-path lines are bold and wholly green (`✓`)
or red (`✗`), evaluated nodes off the path are in the normal colour, and
only skipped nodes and memo hits off the path are dimmed; without the escapes the text is
the same (`04` §3.8). `--json` prints `CheckTrace::to_json()` on one line (§3.1);
`--explain` and `--json` are mutually exclusive. Errors go to stderr as
`error: <CODE>: <message>`.

`check` exit codes, which scripts may rely on:

| Code | Meaning |
|---|---|
| 0 | allowed |
| 1 | denied |
| 2 | anything else: bad arguments, unreadable or invalid fixture, database missing or not migrated, or the check itself failed (`InvalidRequest`, `MaxDepthExceeded`, `RevisionNotYetAvailable`, ...). An error is never reported as denied. |

`schema validate` writes diagnostics (with the file path in the location line) and a
summary to stderr, and `<file>: ok` / `<file>: ok with N warnings` to stdout on success.

`test` takes files and directories (searched recursively for `.yaml` / `.yml`), runs each
fixture on every store kind the runner supports (memory only until M2), prints
`ok    <file> [<store>] (<n> checked)` or `FAIL  <file> [<store>]` followed by one line per
failure (`  <file>: <location> \`<assertion>\`: <message>`) to stdout, warnings for skipped
keys to stderr, and a summary line. Paths are printed with `/` separators on every
platform, so output is identical on Windows. An unreadable file is exit 2.

`schema fmt` is **experimental**: it does not modify files. It prints
`pemba_schema::format(source)` to stdout: the canonical form with every comment kept
(`03` §9.1, T3.8). `--check` prints nothing on success and exits 1 with a one-line message
if the file differs from that output, so a canonical file with comments passes. A schema
with errors makes `fmt` print the same diagnostics as `validate` and exit 1. If the
formatter cannot show that its output keeps the schema and every comment
(`FormatError::NotPreserved`, a bug), it prints nothing and exits 2.

Exit codes for every subcommand:

| Code | Meaning |
|---|---|
| 0 | success (warnings alone do not fail `validate`) |
| 1 | input rejected: schema errors, `fmt --check` found a non-canonical file, or a `test` fixture failed (including a fixture that is not valid YAML or uses an unknown key) |
| 2 | usage or I/O error: bad arguments, unreadable file, unwritable output |

### 3.1 Trace JSON (`pemba check --json`, `CheckTrace::to_json`, Python `to_dict`)

A public format: the future WASM playground and other tools consume it. One JSON object,
every key always present (`null` where it does not apply), keys in this order. Additions
of new keys or new `kind` / `source` values keep `version`; removing, renaming or changing
the meaning of anything bumps it.

```json
{
  "format": "pemba.check_trace",       // always this string
  "version": 1,                        // TRACE_FORMAT_VERSION
  "resource": "document:readme", "permission": "view", "subject": "user:anne",
  "allowed": true,
  "revision": 3,
  "truncated": false,                  // max_trace_nodes reached; the answer is complete
  "stats": { "store_reads": 4, "tuples_read": 1, "memo_hits": 0,
             "max_depth_reached": 2, "cycle_passes": 0, "elapsed_ns": 41200 },
  "root": <node>
}
```

`<node>` (`04` §3.8 defines each field and the invariants between them):

```json
{
  "id": 0,                             // pre-order position, root 0
  "node": "document:readme#view",      // or "o#r@subject" for direct/wildcard
  "kind": "union",                     // relation | direct | wildcard | subject_set | self |
                                       // computed | union | intersection | exclusion |
                                       // arrow_any | arrow_all | undefined
  "expr": "viewer + owner",            // permission/operator source text, else null
  "role": null,                        // "base" | "subtracted" under an exclusion, else null
  "result": true,                      // null exactly when source is "skipped"
  "source": "evaluated",               // evaluated | memo_hit | cycle | cycle_hit | skipped
  "ref": null,                         // memo_hit / cycle_hit: the id referred to (or null)
  "passes": null,                      // cycle: passes the region took
  "provisional": false,                // a false computed from a failed cycle assumption
  "tuple": null,                       // matched (direct/wildcard) or followed (subject_set)
  "duration_ns": 18400,                // children included; 0 for hits and skipped nodes
  "truncated": false,                  // some children not recorded
  "children": [ <node>, ... ]          // in evaluation order
}
```

Integers are JSON numbers (a revision above 2^53 loses precision in JavaScript; none is
near that). Strings are UTF-8 with only `"`, `\` and control characters escaped.

### 3.2 Reason line (`CheckTrace::reason`, Python `CheckTrace.reason()`, since 0.4.0)

One line, no trailing newline, for showing an end user why a check came out as it did, for
example an AI tool refusing an action. It is derived from the same granting path as
`render()` (`04` §3.8):

- Allowed: `<subject> has <permission> on <resource>: granted by <tuples>`. The tuples are
  the `tuple` values of `direct`, `wildcard` and `subject_set` nodes on the path, in
  pre-order, without repeats. When the path reaches only a `self` node, the tail is `: the
  subject itself`.
- Denied: `<subject> does not have <permission> on <resource>: ` and then, joined by `; `,
  `removed by <tuples>` (the grants on the subtracted side of an exclusion whose base was
  `true`) and `no relationship found for <members>` (every `relation` on the path, and the
  tupleset relation of an arrow with no related objects, as `type:id#relation`). With
  neither, `no relationship grants it`.
- Memo and cycle references are followed to the node they name, once; skipped and
  provisional nodes contribute nothing. Each list shows at most five items, then
  ` and N more`. A truncated trace appends ` (trace incomplete: node limit reached)`.

An arrow's own tupleset tuple (`folder:specs#parent@folder:eng`) is not recorded in the
trace, so an allowed line through an arrow names the grant on the related object but not
the link to it. **The wording is for people and may change in any release**; programs should
read `nodes()` / `to_json()` instead.
