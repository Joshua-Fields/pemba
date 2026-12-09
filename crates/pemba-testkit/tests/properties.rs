//! Properties 1–6 of `docs/07-testing.md` §2.3, plus checks that the
//! generators produce what §2.2 asks for.
//!
//! Property 1 runs on the memory store only; the SQLite store arrives in M2, and on both
//! generator variants ([`SubSides`]). Plain `cargo test` runs each for 64 cases; the
//! `#[ignore]`d `prop1_*_full` tests (`cargo test -- --ignored`, ci.yml's `prop1` job, and
//! the weekly and manual `proptest.yml` workflow) run at least 1 000, or `PROPTEST_CASES`
//! if higher.
//! Property 5 (memory store ≡ SQLite store) runs 64 cases plainly and at least 1 000 in
//! `prop5_*_full`, likewise ignored. Property 4 (historical reads at `Exact(r)`, on both
//! stores) likewise: 64 cases plainly, at least 1 000 in the ignored `prop4_*_full`. So
//! does property 2 (`lookup_resources`, on both stores), in `prop2_*_full`, and property 3
//! (`lookup_subjects`, on both stores), in `prop3_*_full`.
//! Property 6 always runs at least 1 000. Property 7 (`check_with_trace`, on both stores)
//! runs 64 cases plainly and at least 1 000 in the ignored `trace::*_full`.
//!
//! With `PEMBA_PROPTEST_STORE=postgres` (and `PEMBA_PG_URL`), properties 1–4 and 7 also
//! run every case on a Postgres store, each in a fresh schema (T5.11,
//! `docs/10-postgres.md` §4 item 2); `proptest.yml`'s Postgres entry sets it, with fewer
//! cases, since every read is a round trip.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pemba_core::model::{Consistency, ObjectRef, RelName, SubjectRef, WriteOp, WriteRequest};
use pemba_core::store::WritableStore;
use pemba_core::{CheckItem, CheckRequest, Engine, EngineConfig};
use pemba_schema::ir::CompiledSchema;
use pemba_store_memory::MemoryStore;
use pemba_testkit::generate::{self, Case, RawQuery, SubSides};
use pemba_testkit::reference::{self, Reference};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{FileFailurePersistence, TestRunner};

/// At least `min` cases, or `PROPTEST_CASES` if higher. With the Postgres variant on
/// (`PEMBA_PROPTEST_STORE=postgres`), `PROPTEST_CASES`, when set, is the count exactly: a
/// round trip per read makes the usual floors too slow (`docs/10-postgres.md` §4 item 2).
fn config(min: u32) -> ProptestConfig {
    let mut c = ProptestConfig::default();
    let postgres = std::env::var("PEMBA_PROPTEST_STORE").as_deref() == Ok("postgres");
    let exact = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok());
    c.cases = match exact {
        Some(n) if postgres => n,
        _ => c.cases.max(min),
    };
    // `docs/07` §2.3 keeps regressions in `proptest-regressions/`; the default would write
    // `tests/properties.proptest-regressions` instead. Relative to the crate directory.
    c.failure_persistence = Some(Box::new(FileFailurePersistence::Direct(
        "proptest-regressions/properties.txt",
    )));
    c
}

fn compile(src: &str) -> CompiledSchema {
    match pemba_schema::compile(src) {
        Ok(c) => c.schema,
        Err(e) => panic!("generated schema does not compile:\n{src}\n{e}"),
    }
}

/// Limits high enough that they can never trigger on generated cases: the deepest
/// possible evaluation visits each `(object, member)` node once.
fn unlimited() -> EngineConfig {
    EngineConfig::default()
        .with_max_depth(1_000_000)
        .with_max_check_fanout(usize::MAX)
}

/// The one engine error a check over generated data may return (T3.4b).
const AMBIGUOUS: &str = "AMBIGUOUS_WILDCARD_EXCLUSION";

/// Whether an engine error with `code` on `check(resource, member, subject)` is accepted:
/// only `AMBIGUOUS_WILDCARD_EXCLUSION`, and only where the oracle shows the case applies
/// (`docs/07-testing.md` §2.3). Every other error, and this one anywhere else, is a
/// failure.
fn ambiguity_accepted(
    oracle: &Reference,
    resource: &ObjectRef,
    member: &RelName,
    subject: &SubjectRef,
    code: &str,
) -> bool {
    code == AMBIGUOUS
        && oracle
            .ambiguous_wildcard_exclusion(resource, member, subject)
            .unwrap()
}

/// Resolves a raw query against the oracle's universe.
fn query(
    schema: &CompiledSchema,
    oracle: &Reference,
    universe: &[ObjectRef],
    q: RawQuery,
) -> (ObjectRef, RelName, SubjectRef) {
    let members = |o: &ObjectRef| -> Vec<RelName> {
        let t = schema.type_id(o.object_type.as_str()).unwrap();
        schema.types[t.index()]
            .members
            .iter()
            .map(|m| m.name().parse().unwrap())
            .collect()
    };
    let resource = universe[q.resource % universe.len()].clone();
    let ms = members(&resource);
    let member = ms[q.member % ms.len()].clone();
    let object = universe[q.subject % universe.len()].clone();
    let subject = match q.kind {
        0 => SubjectRef::Object(object),
        1 => {
            let ms = members(&object);
            SubjectRef::Set {
                relation: ms[q.subject_member % ms.len()].clone(),
                object,
            }
        }
        _ => {
            // Never empty: self membership.
            let s = oracle.subjects(&resource, &member).unwrap();
            s[q.subject % s.len()].clone()
        }
    };
    (resource, member, subject)
}

/// Postgres for the engine-versus-reference properties (T5.11): a store in a fresh
/// schema, dropped with it, when `PEMBA_PROPTEST_STORE=postgres`; otherwise none.
mod pg {
    use std::sync::atomic::{AtomicU64, Ordering};

    use pemba_store_postgres::postgres::{Client, NoTls};
    use pemba_store_postgres::{PostgresConfig, PostgresStore};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    /// A store in its own schema; the schema is dropped with it unless a test panicked.
    pub(super) struct TempPg {
        pub(super) store: Option<PostgresStore>,
        url: String,
        schema: String,
    }

    impl Drop for TempPg {
        fn drop(&mut self) {
            drop(self.store.take());
            if !std::thread::panicking()
                && let Ok(mut c) = Client::connect(&self.url, NoTls)
            {
                let _ = c.batch_execute(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema));
            }
        }
    }

    /// A fresh store, if the Postgres variant is on.
    ///
    /// # Panics
    ///
    /// If `PEMBA_PROPTEST_STORE=postgres` but `PEMBA_PG_URL` is unset, or the server
    /// refuses.
    pub(super) fn temp() -> Option<TempPg> {
        if std::env::var("PEMBA_PROPTEST_STORE").as_deref() != Ok("postgres") {
            return None;
        }
        let url = std::env::var("PEMBA_PG_URL")
            .expect("PEMBA_PROPTEST_STORE=postgres needs PEMBA_PG_URL");
        let schema = format!(
            "pemba_prop_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        Client::connect(&url, NoTls)
            .unwrap()
            .batch_execute(&format!("CREATE SCHEMA \"{schema}\""))
            .unwrap();
        let config = PostgresConfig::default()
            .with_schema(&schema)
            .with_pool_size(2)
            .with_auto_migrate(true);
        Some(TempPg {
            store: Some(PostgresStore::open(&url, config).unwrap()),
            url,
            schema,
        })
    }
}

/// Property 1 for one case, on the memory store and, if enabled, Postgres.
fn engine_agrees_with_reference(case: &Case) -> Result<(), TestCaseError> {
    agrees_on(case, MemoryStore::new())?;
    if let Some(mut pg) = pg::temp() {
        agrees_on(case, pg.store.take().unwrap())
            .map_err(|e| TestCaseError::fail(format!("postgres: {e}")))?;
    }
    Ok(())
}

/// Property 1 for one case. Any engine error is a failure, not a skipped case: generated
/// schemas are stratifiable, so no data cycle crosses a negation, and a
/// `NonMonotonicCycle` would mean the engine refuses too much.
fn agrees_on<S: WritableStore>(case: &Case, store: S) -> Result<(), TestCaseError> {
    let src = case.schema.source();
    let schema = compile(&src);
    let oracle = Reference::new(&schema, &case.tuples)
        .map_err(|e| TestCaseError::fail(format!("oracle refused a generated case: {e}")))?;

    let engine = Engine::builder()
        .store(store)
        .config(unlimited())
        .build()
        .unwrap();
    engine.write_schema(&src).unwrap();
    if !case.tuples.is_empty() {
        engine
            .write({
                let mut api_request =
                    WriteRequest::new(case.tuples.iter().cloned().map(WriteOp::Touch).collect());
                api_request.preconditions = Vec::new();
                api_request
            })
            .unwrap();
    }

    let universe = oracle.universe();
    let queries: Vec<_> = case
        .queries
        .iter()
        .map(|&q| query(&schema, &oracle, &universe, q))
        .collect();
    let expected: Vec<bool> = queries
        .iter()
        .map(|(o, m, s)| oracle.check(o, m, s).unwrap())
        .collect();

    // One request per query: a fresh memo each time.
    for ((resource, member, subject), want) in queries.iter().zip(&expected) {
        let got = engine.check({
            let mut api_request =
                CheckRequest::new(resource.clone(), member.clone(), subject.clone());
            api_request.consistency = Consistency::Latest;
            api_request
        });
        match got {
            Ok(r) => prop_assert_eq!(
                r.allowed,
                *want,
                "check({}#{}@{})",
                resource,
                member,
                subject
            ),
            Err(e) if ambiguity_accepted(&oracle, resource, member, subject, e.code()) => {}
            Err(e) => {
                return Err(TestCaseError::fail(format!(
                    "check({resource}#{member}@{subject}) failed: {e}"
                )));
            }
        }
    }

    // All queries in one bulk request: memos shared between items of one subject, so a
    // wrongly memoised node shows up across items too.
    let items = queries
        .iter()
        .map(|(resource, member, subject)| {
            CheckItem::new(resource.clone(), member.clone(), subject.clone())
        })
        .collect();
    let bulk = engine
        .check_bulk(items, Consistency::Latest)
        .map_err(|e| TestCaseError::fail(format!("check_bulk failed: {e}")))?;
    for (((resource, member, subject), want), got) in queries.iter().zip(&expected).zip(bulk) {
        match got {
            Ok(allowed) => prop_assert_eq!(
                allowed,
                *want,
                "check_bulk item {}#{}@{}",
                resource,
                member,
                subject
            ),
            Err(e) if ambiguity_accepted(&oracle, resource, member, subject, e.code()) => {}
            Err(e) => {
                return Err(TestCaseError::fail(format!(
                    "check_bulk item {resource}#{member}@{subject} failed: {e}"
                )));
            }
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..config(0) })]

    /// Property 1, quick: 64 cases for fast feedback.
    #[test]
    fn prop1_check_matches_reference(case in generate::case()) {
        engine_agrees_with_reference(&case)?;
    }

    /// Property 1, quick, with monotone recursion beneath subtracted sides (T1.4b).
    #[test]
    fn prop1_recursive_sub_check_matches_reference(
        case in generate::case_with(SubSides::Recursive)
    ) {
        engine_agrees_with_reference(&case)?;
    }
}

proptest! {
    #![proptest_config(config(1000))]

    /// Property 1: `engine.check == reference.check` (memory store), ≥ 1 000 cases.
    #[test]
    #[ignore = "slow: 1 000+ cases; run with --ignored"]
    fn prop1_check_matches_reference_full(case in generate::case()) {
        engine_agrees_with_reference(&case)?;
    }

    /// Property 1 with monotone recursion beneath subtracted sides, ≥ 1 000 cases.
    #[test]
    #[ignore = "slow: 1 000+ cases; run with --ignored"]
    fn prop1_recursive_sub_check_matches_reference_full(
        case in generate::case_with(SubSides::Recursive)
    ) {
        engine_agrees_with_reference(&case)?;
    }

    /// Property 6: the canonical printer round-trips (`docs/03-schema-language.md` §9).
    /// Generated sources list relations before permissions, so ids are stable too.
    #[test]
    fn prop6_schema_print_round_trips(model in generate::schema()) {
        let a = compile(&model.source());
        let printed = a.to_canonical_string();
        let b = compile(&printed);
        prop_assert_eq!(&b.types, &a.types, "printed:\n{}", printed);
        prop_assert_eq!(b.hash, a.hash);
        let printed_again = b.to_canonical_string();
        prop_assert_eq!(&printed_again, &printed);
        prop_assert_eq!(compile(&printed_again), b);
    }
}

// ---- the generators ----

fn sample<T: std::fmt::Debug>(strategy: impl Strategy<Value = T>, n: usize) -> Vec<T> {
    let mut runner = TestRunner::deterministic();
    (0..n)
        .map(|_| strategy.new_tree(&mut runner).unwrap().current())
        .collect()
}

#[test]
fn generated_schemas_compile_and_are_stratifiable() {
    for mode in [SubSides::Acyclic, SubSides::Recursive] {
        for model in sample(generate::schema_with(mode), 2000) {
            let src = model.source();
            let schema = compile(&src);
            if let Err(e) = reference::strata(&schema) {
                panic!("{mode:?}: {e}\n{src}");
            }
        }
    }
}

#[test]
fn only_the_recursive_variant_recurses_beneath_subtracted_sides() {
    let count = |mode| {
        sample(generate::schema_with(mode), 1000)
            .iter()
            .filter(|m| m.has_recursive_exclusion_sub())
            .count()
    };
    assert_eq!(count(SubSides::Acyclic), 0);
    let recursive = count(SubSides::Recursive);
    assert!(recursive > 200, "recursive sub sides: {recursive}");
}

#[test]
fn generated_schemas_are_varied() {
    // Guards against the generator collapsing and the properties testing little.
    let models = sample(generate::schema(), 1000);
    let count = |f: &dyn Fn(&str) -> bool| models.iter().filter(|m| f(&m.source())).count();
    let recursive = models.iter().filter(|m| m.is_recursive()).count();
    let recursive_base = models
        .iter()
        .filter(|m| m.has_recursive_exclusion_base())
        .count();
    let exclusion = count(&|s| s.contains(" - "));
    let all = count(&|s| s.contains(".all("));
    let arrow = count(&|s| s.contains("->"));
    let wildcard = count(&|s| s.contains(":*"));
    let set = count(&|s| s.contains('#'));
    let stats = format!(
        "recursive {recursive}, recursive exclusion base {recursive_base}, exclusion \
         {exclusion}, .all {all}, -> {arrow}, wildcard {wildcard}, subject set {set}"
    );
    for n in [recursive, exclusion, all, arrow, wildcard, set] {
        assert!(n > 100, "{stats}");
    }
    assert!(recursive_base > 20, "{stats}");
}

#[test]
fn generated_cases_answer_both_ways() {
    let (mut yes, mut no) = (0, 0);
    let cases = [SubSides::Acyclic, SubSides::Recursive]
        .into_iter()
        .flat_map(|mode| sample(generate::case_with(mode), 150));
    for case in cases {
        let src = case.schema.source();
        let schema = compile(&src);
        let oracle = Reference::new(&schema, &case.tuples).unwrap();
        let universe = oracle.universe();
        for &q in &case.queries {
            let (o, m, s) = query(&schema, &oracle, &universe, q);
            // Count only answers that self membership does not decide.
            if matches!(&s, SubjectRef::Set { object, relation } if *object == o && *relation == m)
            {
                continue;
            }
            if oracle.check(&o, &m, &s).unwrap() {
                yes += 1;
            } else {
                no += 1;
            }
        }
    }
    assert!(yes > 300 && no > 300, "true {yes}, false {no}");
}

// ---- property 5: memory store ≡ SQLite store ----

mod prop5 {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use pemba_core::store::{ReadStore, WritableStore};
    use pemba_store_memory::MemoryStore;
    use pemba_store_sqlite::{SqliteConfig, SqliteStore};
    use pemba_testkit::generate::{self, StoreOp};
    use proptest::prelude::*;

    use super::config;

    /// Filter deletes on a second SQLite store go through the caller's-transaction path, on
    /// a connection of the test's own; the state must match the native path's at every
    /// revision (T10.4).
    fn foreign_delete_equivalent(ops: &[StoreOp]) -> Result<(), TestCaseError> {
        use pemba_core::store::SqlStore;
        use pemba_store_sqlite::SqliteTxn;
        use pemba_store_sqlite::rusqlite::{Connection, TransactionBehavior};

        let native = TempSqlite::new();
        let foreign = TempSqlite::new();
        let conn = std::cell::RefCell::new(Connection::open(foreign.dir.join("p5.db")).unwrap());
        let stores: [&dyn WritableStore; 2] = [
            native.store.as_ref().unwrap(),
            foreign.store.as_ref().unwrap(),
        ];
        pemba_testkit::store_equivalence::equivalent_deleting(&stores, ops, &|i, filter, limit| {
            if i == 0 {
                return stores[0].delete_matching(filter, limit);
            }
            let mut conn = conn.borrow_mut();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            let deleted = pemba_core::write::delete_matching_in(
                &mut SqliteTxn::new(&tx),
                foreign.store.as_ref().unwrap().dialect(),
                filter,
                limit,
            )?;
            tx.commit().unwrap();
            deleted.into_result()
        })
    }

    fn equivalent(ops: &[StoreOp]) -> Result<(), TestCaseError> {
        let memory = MemoryStore::new();
        let sqlite = TempSqlite::new();
        pemba_testkit::store_equivalence::equivalent(
            &[&memory, sqlite.store.as_ref().unwrap()],
            ops,
        )
    }

    /// A SQLite store in a fresh directory, removed on drop (store first).
    pub(super) struct TempSqlite {
        pub(super) store: Option<SqliteStore>,
        dir: PathBuf,
    }

    impl TempSqlite {
        pub(super) fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "pemba-prop5-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let mut config = SqliteConfig::default();
            config.reader_pool = 1;
            let store = SqliteStore::open(dir.join("p5.db"), config).unwrap();
            Self {
                store: Some(store),
                dir,
            }
        }
    }

    impl Drop for TempSqlite {
        fn drop(&mut self) {
            drop(self.store.take());
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Guards against the generator collapsing: sequences must reach every write outcome
    /// and GCs that remove rows.
    #[test]
    fn store_ops_are_varied() {
        let mut seen = std::collections::BTreeMap::<String, u32>::new();
        for ops in super::sample(generate::store_ops(), 300) {
            let s = MemoryStore::new();
            for op in &ops {
                let key = match op {
                    StoreOp::Write(req) => match s.write(req, None) {
                        Ok(_) => "ok".to_owned(),
                        Err(e) => e.code().to_owned(),
                    },
                    StoreOp::Schema(_) => continue,
                    StoreOp::DeleteMatching(filter, limit) => {
                        match s.delete_matching(filter, *limit) {
                            Ok(d) if d.deleted > 0 => "filter delete removed rows".to_owned(),
                            _ => continue,
                        }
                    }
                    StoreOp::Gc(f) => {
                        let head = s.head_revision().unwrap();
                        match s.gc(StoreOp::gc_revision(*f, head)) {
                            Ok(g) if g.rows_removed > 0 => "gc removed rows".to_owned(),
                            _ => continue,
                        }
                    }
                };
                *seen.entry(key).or_default() += 1;
            }
        }
        for key in [
            "ok",
            "DUPLICATE_IN_BATCH",
            "PRECONDITION_FAILED",
            "ALREADY_EXISTS",
            "gc removed rows",
        ] {
            assert!(seen.get(key).copied().unwrap_or(0) > 20, "{seen:?}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..config(0) })]

        /// Property 5, quick: 64 cases.
        #[test]
        fn prop5_memory_and_sqlite_agree(ops in generate::store_ops()) {
            equivalent(&ops)?;
        }

        /// A delete in the caller's transaction leaves what a native delete leaves.
        #[test]
        fn prop5_foreign_delete_agrees_on_sqlite(ops in generate::store_ops()) {
            foreign_delete_equivalent(&ops)?;
        }
    }

    proptest! {
        #![proptest_config(config(1000))]

        /// Property 5: the memory and SQLite stores give identical results for identical op
        /// sequences, ≥ 1 000 cases.
        #[test]
        #[ignore = "slow: 1 000+ cases; run with --ignored"]
        fn prop5_memory_and_sqlite_agree_full(ops in generate::store_ops()) {
            equivalent(&ops)?;
        }
    }
}

// ---- property 4: historical reads ----

mod prop4 {
    use std::collections::BTreeSet;

    use pemba_core::model::{
        Consistency, ObjectRef, RelName, Relationship, Revision, SubjectRef, WriteOp, WriteRequest,
    };
    use pemba_core::store::WritableStore;
    use pemba_core::{CheckRequest, CheckResponse, Engine, Error};
    use pemba_store_memory::MemoryStore;
    use pemba_testkit::generate::{self, Case};
    use pemba_testkit::reference::Reference;
    use proptest::prelude::*;

    use super::{compile, config, query, unlimited};

    /// One batch: `(tuple index, delete?)` pairs, the index taken modulo the case's tuples.
    type Batch = Vec<(usize, bool)>;

    /// GCs to run: `(after batch, keep_from pick)`, both taken modulo what exists then.
    type Gcs = Vec<(usize, usize)>;

    /// A case, 1–8 batches that touch and delete its tuples (deletes about a third of the
    /// time so that sets both grow and shrink), and 0–2 GCs between batches.
    fn history() -> impl Strategy<Value = (Case, Vec<Batch>, Gcs)> {
        let op = (any::<usize>(), prop::bool::weighted(0.35));
        (
            generate::case(),
            prop::collection::vec(prop::collection::vec(op, 1..=6), 1..=8),
            prop::collection::vec((any::<usize>(), any::<usize>()), 0..=2),
        )
    }

    /// Writes the schema and every batch to `engine`, running the GCs between batches;
    /// returns the tuple set visible at each revision, indexed by revision, and the final
    /// GC horizon.
    fn replay<S: WritableStore>(
        engine: &Engine<S>,
        src: &str,
        case: &Case,
        batches: &[Batch],
        gcs: &Gcs,
    ) -> Result<(Vec<BTreeSet<Relationship>>, Revision), TestCaseError> {
        let schema_rev = engine.write_schema(src).unwrap().revision;
        prop_assert_eq!(schema_rev, Revision(1));
        let mut sets = vec![BTreeSet::new(); 2];
        let mut horizon = Revision(0);
        for (i, batch) in batches.iter().enumerate() {
            let mut set = sets.last().cloned().unwrap_or_default();
            let mut seen = BTreeSet::new();
            let mut ops = Vec::new();
            if !case.tuples.is_empty() {
                for &(i, delete) in batch {
                    let i = i % case.tuples.len();
                    if !seen.insert(i) {
                        continue; // a tuple twice in one batch is DuplicateInBatch
                    }
                    let t = case.tuples[i].clone();
                    if delete {
                        set.remove(&t);
                        ops.push(WriteOp::Delete(t));
                    } else {
                        set.insert(t.clone());
                        ops.push(WriteOp::Touch(t));
                    }
                }
            }
            let rev = engine
                .write({
                    let mut api_request = WriteRequest::new(ops);
                    api_request.preconditions = Vec::new();
                    api_request
                })
                .map_err(|e| TestCaseError::fail(format!("write failed: {e}")))?;
            prop_assert_eq!(rev.0, sets.len() as u64);
            sets.push(set);
            for &(after, pick) in gcs {
                if after % batches.len() == i {
                    let keep = Revision(1 + pick as u64 % rev.0);
                    let stats = engine
                        .gc(keep)
                        .map_err(|e| TestCaseError::fail(format!("gc({keep}) failed: {e}")))?;
                    horizon = horizon.max(keep);
                    prop_assert_eq!(stats.horizon, horizon);
                }
            }
        }
        Ok((sets, horizon))
    }

    /// Property 4 for one history: `check` at `Exact(r)` equals the oracle on the tuples
    /// as of `r` for every revision at or above the GC horizon, and fails with
    /// `RevisionExpired` below it, on the memory and the SQLite store.
    fn historical_reads_match_reference(
        case: &Case,
        batches: &[Batch],
        gcs: &Gcs,
    ) -> Result<(), TestCaseError> {
        let src = case.schema.source();
        let schema = compile(&src);
        let full = Reference::new(&schema, &case.tuples)
            .map_err(|e| TestCaseError::fail(format!("oracle refused a generated case: {e}")))?;
        // Every revision's oracle gets the full universe, so the same queries resolve at
        // all of them.
        let universe = full.universe();
        let queries: Vec<_> = case
            .queries
            .iter()
            .map(|&q| query(&schema, &full, &universe, q))
            .collect();

        let memory = Engine::builder()
            .store(MemoryStore::new())
            .config(unlimited())
            .build()
            .unwrap();
        // Declared first so the engine, and the store it owns, closes before the
        // directory is removed.
        let mut sqlite_dir = super::prop5::TempSqlite::new();
        let sqlite = Engine::builder()
            .store(sqlite_dir.store.take().unwrap())
            .config(unlimited())
            .build()
            .unwrap();
        let mut pg_dir = super::pg::temp();
        let pg = pg_dir.as_mut().map(|t| {
            Engine::builder()
                .store(t.store.take().unwrap())
                .config(unlimited())
                .build()
                .unwrap()
        });
        let (sets, horizon) = replay(&memory, &src, case, batches, gcs)?;
        prop_assert_eq!(
            &replay(&sqlite, &src, case, batches, gcs)?,
            &(sets.clone(), horizon)
        );
        if let Some(pg) = &pg {
            prop_assert_eq!(
                &replay(pg, &src, case, batches, gcs)?,
                &(sets.clone(), horizon),
                "postgres"
            );
        }

        // Revision 0 (before the schema) is skipped: the schema check, not MVCC, decides it.
        for (r, set) in sets.iter().enumerate().skip(1) {
            let rev = Revision(r as u64);
            if rev < horizon {
                for (resource, member, subject) in &queries {
                    let request = {
                        let mut api_request =
                            CheckRequest::new(resource.clone(), member.clone(), subject.clone());
                        api_request.consistency = Consistency::Exact(rev);
                        api_request
                    };
                    let mut runs = vec![
                        ("memory", memory.check(request.clone())),
                        ("sqlite", sqlite.check(request.clone())),
                    ];
                    if let Some(pg) = &pg {
                        runs.push(("postgres", pg.check(request)));
                    }
                    for (store, got) in runs {
                        prop_assert!(
                            matches!(
                                got,
                                Err(pemba_core::Error::RevisionExpired { requested, horizon: h })
                                    if requested == rev && h == horizon
                            ),
                            "{}: check at {} below horizon {}: {:?}",
                            store,
                            rev,
                            horizon,
                            got
                        );
                    }
                }
                continue;
            }
            let tuples: Vec<_> = set.iter().cloned().collect();
            let oracle = Reference::with_objects(&schema, &tuples, &universe)
                .map_err(|e| TestCaseError::fail(format!("oracle at {rev}: {e}")))?;
            for (resource, member, subject) in &queries {
                let want = oracle.check(resource, member, subject).unwrap();
                let request = {
                    let mut api_request =
                        CheckRequest::new(resource.clone(), member.clone(), subject.clone());
                    api_request.consistency = Consistency::Exact(rev);
                    api_request
                };
                let mut got = vec![
                    ("memory", memory.check(request.clone())),
                    ("sqlite", sqlite.check(request.clone())),
                ];
                if let Some(pg) = &pg {
                    got.push(("postgres", pg.check(request)));
                }
                for (store, got) in got {
                    let query = (resource, member, subject);
                    historical_check_matches(&oracle, store, query, rev, want, got)?;
                }
            }
        }
        Ok(())
    }

    /// One store's `check` at `Exact(rev)` against the oracle's `want` (property 4).
    fn historical_check_matches(
        oracle: &Reference,
        store: &str,
        (resource, member, subject): (&ObjectRef, &RelName, &SubjectRef),
        rev: Revision,
        want: bool,
        got: Result<CheckResponse, Error>,
    ) -> Result<(), TestCaseError> {
        match got {
            Ok(resp) => {
                prop_assert_eq!(resp.revision, rev);
                prop_assert_eq!(
                    resp.allowed,
                    want,
                    "{}: check({}#{}@{}) at {}",
                    store,
                    resource,
                    member,
                    subject,
                    rev
                );
                Ok(())
            }
            Err(e) if super::ambiguity_accepted(oracle, resource, member, subject, e.code()) => {
                Ok(())
            }
            Err(e) => Err(TestCaseError::fail(format!(
                "{store}: check({resource}#{member}@{subject}) at {rev} failed: {e}"
            ))),
        }
    }

    /// Guards against the GC plan doing nothing: histories must often collect.
    #[test]
    fn histories_often_raise_the_horizon() {
        let samples = super::sample(history(), 200);
        let mut raised = 0;
        for (case, batches, gcs) in &samples {
            let src = case.schema.source();
            let engine = Engine::builder()
                .store(MemoryStore::new())
                .config(unlimited())
                .build()
                .unwrap();
            let (_, horizon) = replay(&engine, &src, case, batches, gcs).unwrap();
            raised += usize::from(horizon >= Revision(2));
        }
        assert!(raised > 60, "horizon raised in {raised} of 200 histories");
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..config(0) })]

        /// Property 4, quick: 64 cases.
        #[test]
        fn prop4_historical_reads_match_reference((case, batches, gcs) in history()) {
            historical_reads_match_reference(&case, &batches, &gcs)?;
        }
    }

    proptest! {
        #![proptest_config(config(1000))]

        /// Property 4: after interleaved writes, deletes and GCs, `check` at `Exact(r)`
        /// equals the oracle on the tuple set as of `r` at or above the GC horizon and
        /// fails with `RevisionExpired` below it, on both stores, ≥ 1 000 cases.
        #[test]
        #[ignore = "slow: 1 000+ cases; run with --ignored"]
        fn prop4_historical_reads_match_reference_full((case, batches, gcs) in history()) {
            historical_reads_match_reference(&case, &batches, &gcs)?;
        }
    }
}

// ---- property 2: lookup_resources ----

mod prop2 {
    use pemba_core::model::{Consistency, ObjectRef, RelName, SubjectRef, WriteOp, WriteRequest};
    use pemba_core::store::WritableStore;
    use pemba_core::{Engine, LookupResourcesRequest};
    use pemba_schema::ir::CompiledSchema;
    use pemba_store_memory::MemoryStore;
    use pemba_testkit::generate::{self, Case, RawQuery, SubSides};
    use pemba_testkit::reference::{FRESH_ID, Reference};
    use proptest::prelude::*;

    use super::{compile, config, query, unlimited};

    /// Lookups per case drawn from its queries, plus as many on fresh subject sets.
    const LOOKUPS: usize = 8;

    /// Page sizes: 1, 2, 3, or the default (one page).
    const PAGES: [Option<u32>; 4] = [Some(1), Some(2), Some(3), None];

    /// A case and a page-size pick per lookup.
    fn lookups(mode: SubSides) -> impl Strategy<Value = (Case, Vec<usize>)> {
        (
            generate::case_with(mode),
            prop::collection::vec(0..PAGES.len(), 2 * LOOKUPS),
        )
    }

    /// `(resource type, member, subject)` lookups for one case: the resource's type and
    /// member and the subject of each of the first queries, then for each a subject set
    /// `ty:__fresh__#m` (an object in no tuple) looked up on its own type, so self
    /// membership seeds and same-object use decide the answer.
    pub(super) fn lookup_queries(
        schema: &CompiledSchema,
        oracle: &Reference,
        universe: &[ObjectRef],
        queries: &[RawQuery],
    ) -> Vec<(ObjectRef, RelName, SubjectRef)> {
        let mut out = Vec::new();
        for &q in queries.iter().take(LOOKUPS) {
            out.push(query(schema, oracle, universe, q));
        }
        for &q in queries.iter().take(LOOKUPS) {
            let ty = &schema.types[q.subject % schema.types.len()];
            let members: Vec<RelName> = ty
                .members
                .iter()
                .map(|m| m.name().parse().unwrap())
                .collect();
            let object = ObjectRef {
                object_type: ty.name.parse().unwrap(),
                object_id: FRESH_ID.parse().unwrap(),
            };
            let subject = SubjectRef::Set {
                object: object.clone(),
                relation: members[q.subject_member % members.len()].clone(),
            };
            out.push((object, members[q.member % members.len()].clone(), subject));
        }
        out
    }

    /// `{ o : oracle.check(o, m, s) }` over the universe, ids ascending byte-wise.
    pub(super) fn expected(
        oracle: &Reference,
        universe: &[ObjectRef],
        resource: &ObjectRef,
        member: &RelName,
        subject: &SubjectRef,
    ) -> Vec<String> {
        let mut ids: Vec<String> = universe
            .iter()
            .filter(|o| o.object_type == resource.object_type)
            .filter(|o| oracle.check(o, member, subject).unwrap())
            .map(|o| o.object_id.to_string())
            .collect();
        ids.sort();
        ids
    }

    /// Every page concatenated, later pages at `Exact(first page's revision)`.
    fn pages<S: WritableStore>(
        engine: &Engine<S>,
        resource: &ObjectRef,
        member: &RelName,
        subject: &SubjectRef,
        limit: Option<u32>,
    ) -> Result<Vec<String>, String> {
        let mut req = {
            let mut api_request = LookupResourcesRequest::new(
                resource.object_type.clone(),
                member.clone(),
                subject.clone(),
            );
            api_request.limit = limit;
            api_request
        };
        let mut ids = Vec::new();
        for _ in 0..1000 {
            let resp = engine
                .lookup_resources(req.clone())
                .map_err(|e| format!("{}: {e}", e.code()))?;
            if let Some(l) = limit
                && resp.resource_ids.len() > l as usize
            {
                return Err(format!(
                    "page of {} over limit {l}",
                    resp.resource_ids.len()
                ));
            }
            ids.extend(resp.resource_ids.iter().map(ToString::to_string));
            match resp.next_cursor {
                Some(c) => {
                    req.cursor = Some(c);
                    req.consistency = Consistency::Exact(resp.revision);
                }
                None => return Ok(ids),
            }
        }
        Err("more than 1000 pages".to_owned())
    }

    fn engine_with<S: WritableStore>(store: S, src: &str, case: &Case) -> Engine<S> {
        let engine = Engine::builder()
            .store(store)
            .config(unlimited())
            .build()
            .unwrap();
        engine.write_schema(src).unwrap();
        if !case.tuples.is_empty() {
            engine
                .write({
                    let mut api_request = WriteRequest::new(
                        case.tuples.iter().cloned().map(WriteOp::Touch).collect(),
                    );
                    api_request.preconditions = Vec::new();
                    api_request
                })
                .unwrap();
        }
        engine
    }

    /// Property 2 for one case, on the memory and the SQLite store.
    fn lookups_match_reference(case: &Case, page_picks: &[usize]) -> Result<(), TestCaseError> {
        let src = case.schema.source();
        let schema = compile(&src);
        let oracle = Reference::new(&schema, &case.tuples)
            .map_err(|e| TestCaseError::fail(format!("oracle refused a generated case: {e}")))?;
        let universe = oracle.universe();
        let memory = engine_with(MemoryStore::new(), &src, case);
        let mut dir = super::prop5::TempSqlite::new();
        let sqlite = engine_with(dir.store.take().unwrap(), &src, case);
        let mut pg_dir = super::pg::temp();
        let pg = pg_dir
            .as_mut()
            .map(|t| engine_with(t.store.take().unwrap(), &src, case));

        let lookups = lookup_queries(&schema, &oracle, &universe, &case.queries);
        for (i, (resource, member, subject)) in lookups.iter().enumerate() {
            let want = expected(&oracle, &universe, resource, member, subject);
            let limit = PAGES[page_picks[i % page_picks.len()]];
            let mut runs = vec![
                ("memory", pages(&memory, resource, member, subject, limit)),
                ("sqlite", pages(&sqlite, resource, member, subject, limit)),
            ];
            if let Some(pg) = &pg {
                runs.push(("postgres", pages(pg, resource, member, subject, limit)));
            }
            for (store, got) in runs {
                // A page fails as a whole when any candidate's check does (§5.2), so the
                // error is accepted if the oracle shows it applies to any object of the
                // type (07 §2.3).
                if let Err(e) = &got
                    && e.starts_with(&format!("{}:", super::AMBIGUOUS))
                    && universe
                        .iter()
                        .filter(|o| o.object_type == resource.object_type)
                        .any(|o| {
                            oracle
                                .ambiguous_wildcard_exclusion(o, member, subject)
                                .unwrap()
                        })
                {
                    continue;
                }
                let got = got.map_err(|e| {
                    TestCaseError::fail(format!(
                        "{store}: lookup_resources({}#{member}@{subject}) failed: {e}",
                        resource.object_type
                    ))
                })?;
                prop_assert_eq!(
                    &got,
                    &want,
                    "{}: lookup_resources({}#{}@{}), limit {:?}",
                    store,
                    resource.object_type,
                    member,
                    subject,
                    limit
                );
            }
        }
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..config(0) })]

        /// Property 2, quick: 64 cases.
        #[test]
        fn prop2_lookup_resources_matches_reference((case, pages) in lookups(SubSides::Acyclic)) {
            lookups_match_reference(&case, &pages)?;
        }

        /// Property 2, quick, with monotone recursion beneath subtracted sides.
        #[test]
        fn prop2_recursive_sub_lookup_resources_matches_reference(
            (case, pages) in lookups(SubSides::Recursive)
        ) {
            lookups_match_reference(&case, &pages)?;
        }
    }

    proptest! {
        #![proptest_config(config(1000))]

        /// Property 2: all pages of `lookup_resources` concatenated equal
        /// `{ o : reference.check(o, m, s) }` over the universe, on both stores, for page
        /// sizes 1, 2, 3 and the default, ≥ 1 000 cases.
        #[test]
        #[ignore = "slow: 1 000+ cases; run with --ignored"]
        fn prop2_lookup_resources_matches_reference_full(
            (case, pages) in lookups(SubSides::Acyclic)
        ) {
            lookups_match_reference(&case, &pages)?;
        }

        /// Property 2 with monotone recursion beneath subtracted sides, ≥ 1 000 cases.
        #[test]
        #[ignore = "slow: 1 000+ cases; run with --ignored"]
        fn prop2_recursive_sub_lookup_resources_matches_reference_full(
            (case, pages) in lookups(SubSides::Recursive)
        ) {
            lookups_match_reference(&case, &pages)?;
        }
    }
}

/// Guards against property 2 testing little: lookups must often have several answers, and
/// fresh subject-set lookups (`ty:__fresh__#m` on `ty#p`) must often reach the fresh object
/// through same-object use (`p ≠ m`), not only by self membership.
#[test]
fn generated_lookups_are_varied() {
    let (mut empty, mut several, mut fresh_same_object) = (0, 0, 0);
    for case in sample(generate::case(), 300) {
        let src = case.schema.source();
        let schema = compile(&src);
        let oracle = Reference::new(&schema, &case.tuples).unwrap();
        let universe = oracle.universe();
        for (resource, member, subject) in
            prop2::lookup_queries(&schema, &oracle, &universe, &case.queries)
        {
            let ids = prop2::expected(&oracle, &universe, &resource, &member, &subject);
            match ids.len() {
                0 => empty += 1,
                1 => {}
                _ => several += 1,
            }
            if let SubjectRef::Set { object, relation } = &subject
                && object.object_id.as_str() == reference::FRESH_ID
                && *relation != member
                && ids.iter().any(|id| id == reference::FRESH_ID)
            {
                fresh_same_object += 1;
            }
        }
    }
    let stats = format!("empty {empty}, several {several}, fresh same-object {fresh_same_object}");
    assert!(
        empty > 200 && several > 200 && fresh_same_object > 100,
        "{stats}"
    );
}

/// Guards against the `AMBIGUOUS_WILDCARD_EXCLUSION` acceptance in property 1 testing
/// little: generated cases must often reach the error (and so also catch its removal,
/// T3.4b's mutation check), and the oracle must often show the case applies where the
/// engine still answers (short-circuiting past the wildcard).
#[test]
fn generated_ambiguity_is_exercised() {
    let (mut errors, mut answered_while_possible) = (0, 0);
    for mode in [SubSides::Acyclic, SubSides::Recursive] {
        for case in sample(generate::case_with(mode), 1500) {
            let src = case.schema.source();
            let schema = compile(&src);
            let oracle = Reference::new(&schema, &case.tuples).unwrap();
            let engine = Engine::builder()
                .store(MemoryStore::new())
                .config(unlimited())
                .build()
                .unwrap();
            engine.write_schema(&src).unwrap();
            if !case.tuples.is_empty() {
                engine
                    .write({
                        let mut api_request = WriteRequest::new(
                            case.tuples.iter().cloned().map(WriteOp::Touch).collect(),
                        );
                        api_request.preconditions = Vec::new();
                        api_request
                    })
                    .unwrap();
            }
            let universe = oracle.universe();
            for &q in &case.queries {
                let (resource, member, subject) = query(&schema, &oracle, &universe, q);
                let possible = oracle
                    .ambiguous_wildcard_exclusion(&resource, &member, &subject)
                    .unwrap();
                let got = engine.check({
                    let mut api_request =
                        CheckRequest::new(resource.clone(), member.clone(), subject.clone());
                    api_request.consistency = Consistency::Latest;
                    api_request
                });
                match got {
                    Err(e) if e.code() == AMBIGUOUS => {
                        assert!(possible, "check({resource}#{member}@{subject}): {e}");
                        errors += 1;
                    }
                    Ok(_) if possible => answered_while_possible += 1,
                    Ok(_) => {}
                    Err(e) => panic!("check({resource}#{member}@{subject}): {e}"),
                }
            }
        }
    }
    let stats = format!("errors {errors}, answered where possible {answered_while_possible}");
    eprintln!("{stats}");
    // Deterministic samples: 25 and 242 when T3.4b landed.
    assert!(errors >= 10 && answered_while_possible >= 50, "{stats}");
}

// ---- property 3: lookup_subjects ----

mod prop3 {
    use pemba_core::model::{ObjectRef, SubjectRef, WriteOp, WriteRequest};
    use pemba_core::store::WritableStore;
    use pemba_core::{CheckRequest, Engine, LookupSubjectsRequest, LookupSubjectsResponse};
    use pemba_store_memory::MemoryStore;
    use pemba_testkit::generate::{self, Case, SubSides};
    use pemba_testkit::reference::Reference;
    use proptest::prelude::*;

    use super::{compile, config, query, unlimited};

    /// Lookups per case, from its first queries.
    const LOOKUPS: usize = 8;

    fn engine_with<S: WritableStore>(store: S, src: &str, case: &Case) -> Engine<S> {
        let engine = Engine::builder()
            .store(store)
            .config(unlimited())
            .build()
            .unwrap();
        engine.write_schema(src).unwrap();
        if !case.tuples.is_empty() {
            engine
                .write({
                    let mut api_request = WriteRequest::new(
                        case.tuples.iter().cloned().map(WriteOp::Touch).collect(),
                    );
                    api_request.preconditions = Vec::new();
                    api_request
                })
                .unwrap();
        }
        engine
    }

    /// Property 3 for one case (`docs/04` §6.3): for every object `u` of the subject type in
    /// the universe (every id in the data plus the oracle's fresh id),
    /// `check(resource, permission, u)` equals "the response contains `u`", by the oracle
    /// and by the engine's `check`; and the response names no id outside the universe.
    fn lookup_subjects_matches_check(case: &Case) -> Result<(), TestCaseError> {
        let src = case.schema.source();
        let schema = compile(&src);
        let oracle = Reference::new(&schema, &case.tuples)
            .map_err(|e| TestCaseError::fail(format!("oracle refused a generated case: {e}")))?;
        let universe = oracle.universe();
        let memory = engine_with(MemoryStore::new(), &src, case);
        let mut dir = super::prop5::TempSqlite::new();
        let sqlite = engine_with(dir.store.take().unwrap(), &src, case);
        let mut pg_dir = super::pg::temp();
        let pg = pg_dir
            .as_mut()
            .map(|t| engine_with(t.store.take().unwrap(), &src, case));

        for &q in case.queries.iter().take(LOOKUPS) {
            let (resource, member, _) = query(&schema, &oracle, &universe, q);
            let subject_type = schema.types[q.subject % schema.types.len()]
                .name
                .parse()
                .unwrap();
            let of_type: Vec<&ObjectRef> = universe
                .iter()
                .filter(|o| o.object_type == subject_type)
                .collect();
            let req = LookupSubjectsRequest::new(resource.clone(), member.clone(), subject_type);
            let what = format!("lookup_subjects({resource}#{member}@{})", req.subject_type);
            let mut runs = vec![
                ("memory", memory.lookup_subjects(req.clone())),
                ("sqlite", sqlite.lookup_subjects(req.clone())),
            ];
            if let Some(pg) = &pg {
                runs.push(("postgres", pg.lookup_subjects(req.clone())));
            }
            let responses: Vec<(&str, LookupSubjectsResponse)> = runs
                .into_iter()
                .map(|(store, r)| {
                    r.map(|r| (store, r))
                        .map_err(|e| TestCaseError::fail(format!("{store}: {what} failed: {e}")))
                })
                .collect::<Result<_, _>>()?;
            for (store, resp) in &responses[1..] {
                prop_assert_eq!(&responses[0].1, resp, "{} differs on {}", what, store);
            }
            for (store, resp) in &responses {
                let mut sorted = resp.subject_ids.clone();
                sorted.sort();
                prop_assert_eq!(&sorted, &resp.subject_ids, "{}: {} not sorted", store, what);
                for id in resp.subject_ids.iter().chain(&resp.excluded_ids) {
                    prop_assert!(
                        of_type.iter().any(|o| o.object_id == *id),
                        "{}: {} names {} outside the universe",
                        store,
                        what,
                        id
                    );
                }
            }
            let resp = &responses[0].1;
            for u in of_type {
                let subject = SubjectRef::Object(u.clone());
                let want = oracle.check(&resource, &member, &subject).unwrap();
                let got = memory
                    .check({
                        let mut api_request =
                            CheckRequest::new(resource.clone(), member.clone(), subject);
                        api_request.consistency = pemba_core::model::Consistency::Latest;
                        api_request
                    })
                    .map_err(|e| TestCaseError::fail(format!("check failed: {e}")))?
                    .allowed;
                prop_assert_eq!(got, want, "check({}#{}@{})", resource, member, u);
                prop_assert_eq!(
                    resp.contains(&u.object_id),
                    want,
                    "{}: contains {}? response {:?}",
                    what,
                    u,
                    resp
                );
            }
        }
        Ok(())
    }

    /// Wildcards on both sides of exclusions and intersections, under recursion: the
    /// cofinite cells of the algebra (`AllExcept` minus `Ids`, ...) that generated schemas
    /// rarely reach (a wildcard beneath an exclusion in about 2% of cases).
    const WILDCARD_SCHEMA: &str = "
definition user {}

definition group {
    relation member: user | user:* | group#member
    relation banned: user | user:*
    permission active = member - banned
}

definition doc {
    relation parent: doc
    relation viewer: user | user:* | group#member | group#active
    relation banned: user | user:* | group#member
    relation editor: user | user:* | group#member
    permission view = (viewer + parent->view) - banned
    permission edit = editor & view
    permission view_not_edit = view - edit
    permission all_parents = parent.all(view)
}
";

    /// Relations of [`WILDCARD_SCHEMA`] with their allowed subjects, as tuple templates.
    const WILDCARD_RELATIONS: &[(&str, &str, &[&str])] = &[
        ("group", "member", &["user:{}", "user:*", "group:{}#member"]),
        ("group", "banned", &["user:{}", "user:*"]),
        ("doc", "parent", &["doc:{}"]),
        (
            "doc",
            "viewer",
            &["user:{}", "user:*", "group:{}#member", "group:{}#active"],
        ),
        ("doc", "banned", &["user:{}", "user:*", "group:{}#member"]),
        ("doc", "editor", &["user:{}", "user:*", "group:{}#member"]),
    ];

    const WILDCARD_IDS: [&str; 4] = ["a", "b", "c", "d"];

    /// 0–30 random tuples over [`WILDCARD_SCHEMA`]; every object and member is looked up.
    fn wildcard_tuples() -> impl Strategy<Value = Vec<pemba_core::model::Relationship>> {
        prop::collection::vec(
            (
                any::<usize>(),
                any::<usize>(),
                0..WILDCARD_IDS.len(),
                0..WILDCARD_IDS.len(),
            ),
            0..=30,
        )
        .prop_map(|raw| {
            let mut out: Vec<pemba_core::model::Relationship> = Vec::new();
            for (r, a, res, sub) in raw {
                let (ty, rel, allowed) = WILDCARD_RELATIONS[r % WILDCARD_RELATIONS.len()];
                let subject = allowed[a % allowed.len()].replace("{}", WILDCARD_IDS[sub]);
                let t = format!("{ty}:{}#{rel}@{subject}", WILDCARD_IDS[res])
                    .parse()
                    .unwrap();
                if !out.contains(&t) {
                    out.push(t);
                }
            }
            out
        })
    }

    /// Property 3 over [`WILDCARD_SCHEMA`]: every object, every member, subject type `user`.
    fn wildcard_lookups_match_check(
        tuples: &[pemba_core::model::Relationship],
    ) -> Result<usize, TestCaseError> {
        let schema = compile(WILDCARD_SCHEMA);
        let oracle = Reference::new(&schema, tuples)
            .map_err(|e| TestCaseError::fail(format!("oracle refused: {e}")))?;
        let universe = oracle.universe();
        let memory = Engine::builder()
            .store(MemoryStore::new())
            .config(unlimited())
            .build()
            .unwrap();
        let mut dir = super::prop5::TempSqlite::new();
        let sqlite = Engine::builder()
            .store(dir.store.take().unwrap())
            .config(unlimited())
            .build()
            .unwrap();
        setup(&memory, tuples);
        setup(&sqlite, tuples);
        let mut pg_dir = super::pg::temp();
        let pg = pg_dir.as_mut().map(|t| {
            let e = Engine::builder()
                .store(t.store.take().unwrap())
                .config(unlimited())
                .build()
                .unwrap();
            setup(&e, tuples);
            e
        });
        let mut with_exclusions = 0;
        let user: pemba_core::model::TypeName = "user".parse().unwrap();
        let users: Vec<&ObjectRef> = universe.iter().filter(|o| o.object_type == user).collect();
        for resource in universe.iter().filter(|o| o.object_type != user) {
            let t = schema.type_id(resource.object_type.as_str()).unwrap();
            for m in &schema.types[t.index()].members {
                let member: pemba_core::model::RelName = m.name().parse().unwrap();
                let req =
                    LookupSubjectsRequest::new(resource.clone(), member.clone(), user.clone());
                let a = memory.lookup_subjects(req.clone());
                let b = sqlite.lookup_subjects(req.clone());
                let what = format!("lookup_subjects({resource}#{member}@user)");
                let a = a.map_err(|e| TestCaseError::fail(format!("memory: {what}: {e}")))?;
                let b = b.map_err(|e| TestCaseError::fail(format!("sqlite: {what}: {e}")))?;
                prop_assert_eq!(&a, &b, "{} differs by store", what);
                if let Some(pg) = &pg {
                    let c = pg
                        .lookup_subjects(req)
                        .map_err(|e| TestCaseError::fail(format!("postgres: {what}: {e}")))?;
                    prop_assert_eq!(&a, &c, "{} differs on postgres", what);
                }
                with_exclusions += usize::from(a.wildcard && !a.excluded_ids.is_empty());
                for id in a.subject_ids.iter().chain(&a.excluded_ids) {
                    prop_assert!(users.iter().any(|u| u.object_id == *id), "{}: {}", what, id);
                }
                for u in &users {
                    let want = oracle
                        .check(resource, &member, &SubjectRef::Object((*u).clone()))
                        .unwrap();
                    prop_assert_eq!(a.contains(&u.object_id), want, "{}: {}? {:?}", what, u, a);
                }
            }
        }
        Ok(with_exclusions)
    }

    fn setup<S: WritableStore>(engine: &Engine<S>, tuples: &[pemba_core::model::Relationship]) {
        engine.write_schema(WILDCARD_SCHEMA).unwrap();
        if !tuples.is_empty() {
            engine
                .write({
                    let mut api_request =
                        WriteRequest::new(tuples.iter().cloned().map(WriteOp::Touch).collect());
                    api_request.preconditions = Vec::new();
                    api_request
                })
                .unwrap();
        }
    }

    /// Guards the wildcard variant against testing little.
    #[test]
    fn wildcard_variant_reaches_exclusions() {
        let mut runner = proptest::test_runner::TestRunner::deterministic();
        let (mut cases, mut total) = (0, 0);
        for _ in 0..200 {
            let tuples = proptest::strategy::ValueTree::current(
                &wildcard_tuples().new_tree(&mut runner).unwrap(),
            );
            let n = wildcard_lookups_match_check(&tuples).unwrap();
            cases += usize::from(n > 0);
            total += n;
        }
        assert!(
            cases > 40,
            "cases with wildcard exclusions {cases}, lookups {total}"
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..config(0) })]

        /// Property 3 on wildcards under exclusions, quick: 64 cases.
        #[test]
        fn prop3_wildcard_lookup_subjects_matches_check(tuples in wildcard_tuples()) {
            wildcard_lookups_match_check(&tuples)?;
        }
    }

    proptest! {
        #![proptest_config(config(1000))]

        /// Property 3 on wildcards under exclusions, ≥ 1 000 cases.
        #[test]
        #[ignore = "slow: 1 000+ cases; run with --ignored"]
        fn prop3_wildcard_lookup_subjects_matches_check_full(tuples in wildcard_tuples()) {
            wildcard_lookups_match_check(&tuples)?;
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..config(0) })]

        /// Property 3, quick: 64 cases.
        #[test]
        fn prop3_lookup_subjects_matches_check(case in generate::case()) {
            lookup_subjects_matches_check(&case)?;
        }

        /// Property 3, quick, with monotone recursion beneath subtracted sides.
        #[test]
        fn prop3_recursive_sub_lookup_subjects_matches_check(
            case in generate::case_with(SubSides::Recursive)
        ) {
            lookup_subjects_matches_check(&case)?;
        }
    }

    proptest! {
        #![proptest_config(config(1000))]

        /// Property 3: `lookup_subjects` agrees with `check` for every object of the subject
        /// type in the data and a fresh id, on both stores, ≥ 1 000 cases.
        #[test]
        #[ignore = "slow: 1 000+ cases; run with --ignored"]
        fn prop3_lookup_subjects_matches_check_full(case in generate::case()) {
            lookup_subjects_matches_check(&case)?;
        }

        /// Property 3 with monotone recursion beneath subtracted sides, ≥ 1 000 cases.
        #[test]
        #[ignore = "slow: 1 000+ cases; run with --ignored"]
        fn prop3_recursive_sub_lookup_subjects_matches_check_full(
            case in generate::case_with(SubSides::Recursive)
        ) {
            lookup_subjects_matches_check(&case)?;
        }
    }
}

/// Guards against property 3 testing little: answers must often be non-empty lists, and
/// wildcard answers (with and without exclusions) must occur.
#[test]
fn generated_subject_lookups_are_varied() {
    use pemba_core::model::{WriteOp, WriteRequest};
    use pemba_core::{Engine, LookupSubjectsRequest};
    let (mut ids, mut wildcard, mut excluded) = (0, 0, 0);
    for case in sample(generate::case(), 300) {
        let src = case.schema.source();
        let schema = compile(&src);
        let oracle = Reference::new(&schema, &case.tuples).unwrap();
        let universe = oracle.universe();
        let engine = Engine::builder()
            .store(MemoryStore::new())
            .config(unlimited())
            .build()
            .unwrap();
        engine.write_schema(&src).unwrap();
        if !case.tuples.is_empty() {
            engine
                .write({
                    let mut api_request = WriteRequest::new(
                        case.tuples.iter().cloned().map(WriteOp::Touch).collect(),
                    );
                    api_request.preconditions = Vec::new();
                    api_request
                })
                .unwrap();
        }
        for &q in case.queries.iter().take(8) {
            let (resource, member, _) = query(&schema, &oracle, &universe, q);
            let ty = schema.types[q.subject % schema.types.len()]
                .name
                .parse()
                .unwrap();
            let r = engine
                .lookup_subjects(LookupSubjectsRequest::new(resource, member, ty))
                .unwrap();
            if r.wildcard {
                wildcard += 1;
                excluded += usize::from(!r.excluded_ids.is_empty());
            } else if !r.subject_ids.is_empty() {
                ids += 1;
            }
        }
    }
    // Wildcards minus exclusions are rare here; `prop3::wildcard_variant_reaches_exclusions`
    // covers them.
    let stats = format!("ids {ids}, wildcard {wildcard}, wildcard with exclusions {excluded}");
    assert!(ids > 200 && wildcard > 50, "{stats}");
}

// ---- schema changes: no stale tuple at head after any accepted write_schema ----

mod schema_change {
    use std::collections::BTreeSet;

    use pemba_core::model::{Consistency, Relationship, WriteOp, WriteRequest};
    use pemba_core::{CheckRequest, Engine, Error};
    use pemba_store_memory::MemoryStore;
    use pemba_testkit::generate::{self, Case, SchemaModel};
    use pemba_testkit::reference::Reference;
    use proptest::prelude::*;

    use super::{compile, config, query, unlimited};

    /// Writes `case` (schema v1 and tuples), deletes some (with `clean`, also every tuple
    /// v2 rejects, as a user preparing the change would), then tries `v2`, a generated
    /// schema over the same type and member names. Accepted: every live tuple fits v2
    /// (the oracle, which validates tuples, accepts them all) and `check` at head agrees
    /// with the oracle, never failing with `StaleRelationship`. Refused: the reports count
    /// exactly the live tuples v2 rejects. Returns whether v2 was accepted.
    fn change_is_safe(
        case: &Case,
        v2: &SchemaModel,
        deletes: &[usize],
        clean: bool,
    ) -> Result<bool, TestCaseError> {
        let src2 = v2.source();
        let schema2 = compile(&src2);
        let fits = |t: &Relationship| Reference::new(&schema2, std::slice::from_ref(t)).is_ok();
        let engine = Engine::builder()
            .store(MemoryStore::new())
            .config(unlimited())
            .build()
            .unwrap();
        engine.write_schema(&case.schema.source()).unwrap();
        let mut live: BTreeSet<Relationship> = case.tuples.iter().cloned().collect();
        if !case.tuples.is_empty() {
            engine
                .write({
                    let mut api_request = WriteRequest::new(
                        case.tuples.iter().cloned().map(WriteOp::Touch).collect(),
                    );
                    api_request.preconditions = Vec::new();
                    api_request
                })
                .unwrap();
            let gone: BTreeSet<Relationship> = deletes
                .iter()
                .map(|i| case.tuples[i % case.tuples.len()].clone())
                .chain(case.tuples.iter().filter(|t| clean && !fits(t)).cloned())
                .collect();
            engine
                .write({
                    let mut api_request =
                        WriteRequest::new(gone.iter().cloned().map(WriteOp::Delete).collect());
                    api_request.preconditions = Vec::new();
                    api_request
                })
                .unwrap();
            live.retain(|t| !gone.contains(t));
        }
        let live: Vec<Relationship> = live.into_iter().collect();
        let rejected = live.iter().filter(|t| !fits(t)).count() as u64;
        match engine.write_schema(&src2) {
            Ok(_) => {
                prop_assert_eq!(rejected, 0, "accepted a schema that rejects live tuples");
                let oracle = Reference::new(&schema2, &live)
                    .map_err(|e| TestCaseError::fail(format!("oracle at head: {e}")))?;
                let universe = oracle.universe();
                for &q in &case.queries {
                    let (resource, member, subject) = query(&schema2, &oracle, &universe, q);
                    let want = oracle.check(&resource, &member, &subject).unwrap();
                    let got = engine.check({
                        let mut api_request =
                            CheckRequest::new(resource.clone(), member.clone(), subject.clone());
                        api_request.consistency = Consistency::Latest;
                        api_request
                    });
                    match got {
                        Ok(got) => prop_assert_eq!(got.allowed, want),
                        Err(e)
                            if super::ambiguity_accepted(
                                &oracle,
                                &resource,
                                &member,
                                &subject,
                                e.code(),
                            ) => {}
                        Err(e) => {
                            return Err(TestCaseError::fail(format!(
                                "check({resource}#{member}@{subject}) at head: {e}"
                            )));
                        }
                    }
                }
                Ok(true)
            }
            Err(Error::SchemaChangeOrphans(reports)) => {
                let counted: u64 = reports.iter().map(|r| r.count).sum();
                prop_assert_eq!(counted, rejected, "{:?}", reports);
                prop_assert!(rejected > 0);
                Ok(false)
            }
            Err(e) => Err(TestCaseError::fail(format!("write_schema: {e}"))),
        }
    }

    fn changes() -> impl Strategy<Value = (Case, SchemaModel, Vec<usize>, bool)> {
        (
            generate::case(),
            generate::schema(),
            prop::collection::vec(any::<usize>(), 0..=10),
            any::<bool>(),
        )
    }

    /// Guards against every change being refused (or accepted): both must be common.
    #[test]
    fn changes_are_both_accepted_and_refused() {
        let (mut ok, mut refused) = (0, 0);
        for (case, v2, deletes, clean) in super::sample(changes(), 300) {
            if change_is_safe(&case, &v2, &deletes, clean).unwrap() {
                ok += 1;
            } else {
                refused += 1;
            }
        }
        assert!(ok > 50 && refused > 50, "accepted {ok}, refused {refused}");
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..config(0) })]

        /// Schema change safety, quick: 64 cases.
        #[test]
        fn schema_change_leaves_no_stale_tuple_at_head((case, v2, deletes, clean) in changes()) {
            change_is_safe(&case, &v2, &deletes, clean)?;
        }
    }

    proptest! {
        #![proptest_config(config(1000))]

        /// Schema change safety, ≥ 1 000 cases.
        #[test]
        #[ignore = "slow: 1 000+ cases; run with --ignored"]
        fn schema_change_leaves_no_stale_tuple_at_head_full(
            (case, v2, deletes, clean) in changes()
        ) {
            change_is_safe(&case, &v2, &deletes, clean)?;
        }
    }
}

/// The trace property (T4.1, `docs/04-evaluation.md` §3.8): on every generated case, cyclic
/// data included, on both stores, `check_with_trace` answers exactly as `check` and the
/// reference evaluator do (or fails with the same error), its root's result is the answer,
/// its stats match `check`'s, and every trace invariant holds. A second memory engine with
/// a tiny node cap checks that truncation never changes the answer.
mod trace {
    use pemba_core::model::SubjectRef;
    use pemba_core::model::{Consistency, WriteOp, WriteRequest};
    use pemba_core::store::WritableStore;
    use pemba_core::{CheckRequest, CheckTrace, Engine, TraceKind, TraceNode, TraceSource};
    use pemba_store_memory::MemoryStore;
    use pemba_testkit::generate::{self, Case, SubSides};
    use pemba_testkit::reference::Reference;
    use pemba_testkit::trace::violations;
    use proptest::prelude::*;
    use proptest::test_runner::TestRunner;

    use super::{ambiguity_accepted, compile, config, query, unlimited};

    /// Recorded nodes on the capped engine: small enough that most traces truncate.
    const CAP: usize = 6;

    fn engine<S: WritableStore>(store: S, src: &str, case: &Case, cap: usize) -> Engine<S> {
        let engine = Engine::builder()
            .store(store)
            .config(unlimited().with_max_trace_nodes(cap))
            .build()
            .unwrap();
        engine.write_schema(src).unwrap();
        if !case.tuples.is_empty() {
            engine
                .write({
                    let mut api_request = WriteRequest::new(
                        case.tuples.iter().cloned().map(WriteOp::Touch).collect(),
                    );
                    api_request.preconditions = Vec::new();
                    api_request
                })
                .unwrap();
        }
        engine
    }

    /// Whether `n` is a member node (`type:id#member`, its value `S(o, m)`), not a point
    /// query, an `undefined` leaf, a skipped node or an operand of the permission above it.
    fn member_like(n: &TraceNode, parent: Option<&TraceNode>) -> bool {
        let operator = |k: TraceKind| {
            matches!(
                k,
                TraceKind::Computed
                    | TraceKind::Union
                    | TraceKind::Intersection
                    | TraceKind::Exclusion
                    | TraceKind::ArrowAny
                    | TraceKind::ArrowAll
            )
        };
        let operand = operator(n.kind)
            && n.source == TraceSource::Evaluated
            && parent.is_some_and(|p| p.node == n.node && operator(p.kind));
        n.result.is_some()
            && !operand
            && !matches!(
                n.kind,
                TraceKind::Direct | TraceKind::Wildcard | TraceKind::Undefined
            )
    }

    /// The hard rule of `04` §3.8: every member node shows its settled value (the oracle's)
    /// or carries a label saying it does not (`provisional`), in the tree, in the JSON and
    /// on its rendered line.
    fn settled_or_labelled(
        trace: &CheckTrace,
        oracle: &Reference,
        subject: &SubjectRef,
    ) -> Vec<String> {
        fn drawn<'a>(
            n: &'a TraceNode,
            parent: Option<&'a TraceNode>,
            out: &mut Vec<(&'a TraceNode, &'a TraceNode, Option<&'a TraceNode>)>,
        ) {
            let shown = match (n.kind, n.children.as_slice()) {
                (TraceKind::SubjectSet, [m]) => m,
                _ => n,
            };
            out.push((n, shown, parent));
            for c in &shown.children {
                if shown.kind == TraceKind::Relation
                    && matches!(c.kind, TraceKind::Direct | TraceKind::Wildcard)
                {
                    continue;
                }
                drawn(c, Some(shown), out);
            }
        }
        fn flat<'a>(v: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Value>) {
            out.push(v);
            for c in v["children"].as_array().unwrap() {
                flat(c, out);
            }
        }
        let mut out = Vec::new();
        let settled = |node: &str| -> bool {
            let (object, member) = node.split_once('#').unwrap();
            oracle
                .check(&object.parse().unwrap(), &member.parse().unwrap(), subject)
                .unwrap()
        };

        // The tree, and the rendered line of each drawn node (as `render` draws them: a
        // subject set on its member's line, a relation's point queries folded away).
        let text = trace.render();
        let mut lines = text
            .lines()
            .skip_while(|l| !l.is_empty())
            .skip(1)
            .filter(|l| !l.contains("… (not recorded"));
        let mut nodes = Vec::new();
        drawn(&trace.root, None, &mut nodes);
        for (n, shown, parent) in nodes {
            let Some(line) = lines.next() else {
                out.push(format!("no rendered line for #{}", n.id));
                break;
            };
            let glyph = match n.result {
                Some(true) => '✓',
                Some(false) => '✗',
                None => '·',
            };
            let labelled = n.provisional || shown.provisional;
            if !line
                .trim_start_matches(['│', '├', '└', '─', ' '])
                .starts_with(glyph)
            {
                out.push(format!(
                    "#{} {}: line `{line}` does not show {:?}",
                    n.id, n.node, n.result
                ));
            }
            if labelled && !line.contains("provisional") {
                out.push(format!(
                    "#{} {}: provisional but line `{line}` says nothing",
                    n.id, n.node
                ));
            }
            for (node, p) in [(n, parent), (shown, Some(n))] {
                if member_like(node, p) && !labelled && node.result != Some(settled(&node.node)) {
                    out.push(format!(
                        "#{} {}: shows {:?} unlabelled, settled value is {}\n{text}",
                        node.id,
                        node.node,
                        node.result,
                        settled(&node.node)
                    ));
                }
            }
        }

        // The JSON: the same nodes, results and labels as the tree.
        let json: serde_json::Value = serde_json::from_str(&trace.to_json()).unwrap();
        let mut js = Vec::new();
        flat(&json["root"], &mut js);
        let tree = trace.nodes();
        if js.len() != tree.len() {
            out.push(format!(
                "JSON has {} nodes, the tree {}",
                js.len(),
                tree.len()
            ));
        }
        for (j, n) in js.iter().zip(&tree) {
            if j["node"] != n.node.as_str()
                || j["result"].as_bool() != n.result
                || j["provisional"].as_bool() != Some(n.provisional)
            {
                out.push(format!("JSON node {j} differs from #{} {}", n.id, n.node));
            }
        }
        out
    }

    /// Property 7 for one case; returns each check's `cycle_passes`, for the distribution.
    #[allow(
        clippy::too_many_lines,
        reason = "one assertion list per store; splitting it would hide which store failed"
    )]
    fn agrees(case: &Case) -> Result<Vec<u64>, TestCaseError> {
        let src = case.schema.source();
        let schema = compile(&src);
        let oracle = Reference::new(&schema, &case.tuples)
            .map_err(|e| TestCaseError::fail(format!("oracle refused a generated case: {e}")))?;
        let universe = oracle.universe();
        let queries: Vec<_> = case
            .queries
            .iter()
            .map(|&q| query(&schema, &oracle, &universe, q))
            .collect();

        let memory = engine(MemoryStore::new(), &src, case, usize::MAX);
        let capped = engine(MemoryStore::new(), &src, case, CAP);
        let mut dir = super::prop5::TempSqlite::new();
        let sqlite = engine(dir.store.take().unwrap(), &src, case, usize::MAX);
        let mut pg_dir = super::pg::temp();
        let pg = pg_dir
            .as_mut()
            .map(|t| engine(t.store.take().unwrap(), &src, case, usize::MAX));
        let mut passes = Vec::new();

        for (resource, member, subject) in &queries {
            let req = {
                let mut api_request =
                    CheckRequest::new(resource.clone(), member.clone(), subject.clone());
                api_request.consistency = Consistency::Latest;
                api_request
            };
            let at = format!("{resource}#{member}@{subject}");
            let want = oracle.check(resource, member, subject).unwrap();
            let mut outcomes = vec![
                (
                    "memory",
                    memory.check(req.clone()),
                    memory.check_with_trace(req.clone()),
                ),
                (
                    "sqlite",
                    sqlite.check(req.clone()),
                    sqlite.check_with_trace(req.clone()),
                ),
                (
                    "capped",
                    capped.check(req.clone()),
                    capped.check_with_trace(req.clone()),
                ),
            ];
            if let Some(pg) = &pg {
                outcomes.push((
                    "postgres",
                    pg.check(req.clone()),
                    pg.check_with_trace(req.clone()),
                ));
            }
            for (store, plain, traced) in outcomes {
                match (plain, traced) {
                    (Ok(plain), Ok((response, trace))) => {
                        if store == "memory" {
                            passes.push(plain.stats.cycle_passes);
                        }
                        prop_assert_eq!(plain.allowed, want, "[{}] check {}", store, at);
                        prop_assert_eq!(response.allowed, want, "[{}] traced {}", store, at);
                        prop_assert_eq!(trace.root.result, Some(want), "[{}] root {}", store, at);
                        let (mut a, mut b) = (plain.stats, response.stats);
                        a.elapsed = std::time::Duration::ZERO;
                        b.elapsed = a.elapsed;
                        prop_assert_eq!(a, b, "[{}] stats {}", store, at);
                        let mut v = violations(&trace);
                        v.extend(settled_or_labelled(&trace, &oracle, subject));
                        prop_assert!(
                            v.is_empty(),
                            "[{}] {}:\n{}\n{}",
                            store,
                            at,
                            v.join("\n"),
                            trace.render()
                        );
                        // The one-line reason agrees with the answer and names only
                        // relationships the trace recorded.
                        let reason = trace.reason();
                        let verb = if want { "has" } else { "does not have" };
                        let head = format!(
                            "{} {verb} {} on {}",
                            trace.subject, trace.permission, trace.resource
                        );
                        prop_assert!(
                            reason.starts_with(&head) && !reason.contains('\n'),
                            "[{}] {}: {}",
                            store,
                            at,
                            reason
                        );
                        if let Some(granted) = reason
                            .strip_suffix(" (trace incomplete: node limit reached)")
                            .unwrap_or(&reason)
                            .split(": granted by ")
                            .nth(1)
                        {
                            let tuples: Vec<&str> = trace
                                .nodes()
                                .iter()
                                .filter_map(|n| n.tuple.as_deref())
                                .collect();
                            for t in granted.split(" and ").next().unwrap_or("").split(", ") {
                                prop_assert!(tuples.contains(&t), "[{}] {}: {}", store, at, t);
                            }
                        }
                        if store == "capped" {
                            prop_assert!(trace.nodes().len() <= 2 * CAP, "[capped] {}", at);
                        } else {
                            prop_assert!(!trace.truncated, "[{}] {}", store, at);
                        }
                    }
                    (Err(a), Err(b)) => {
                        prop_assert_eq!(a.code(), b.code(), "[{}] {}", store, at);
                        prop_assert!(
                            ambiguity_accepted(&oracle, resource, member, subject, a.code()),
                            "[{}] {} failed: {}",
                            store,
                            at,
                            a
                        );
                    }
                    (plain, traced) => {
                        return Err(TestCaseError::fail(format!(
                            "[{store}] {at}: check gave {:?}, check_with_trace {:?}",
                            plain.map(|r| r.allowed),
                            traced.map(|(r, _)| r.allowed)
                        )));
                    }
                }
            }
        }
        drop(sqlite);
        Ok(passes)
    }

    /// Keeps the property from passing vacuously: over fixed samples of both variants and
    /// of [`generate::cyclic_case`] (the general generators almost never make a head
    /// re-run), traces must contain every kind of source, provisional values, heads that
    /// re-ran and truncation.
    #[test]
    fn generated_traces_exercise_every_feature() {
        use std::collections::BTreeMap;

        use pemba_core::{TraceKind, TraceSource};

        let mut seen = BTreeMap::<&str, u32>::new();
        let cases = super::sample(generate::case(), 300)
            .into_iter()
            .chain(super::sample(generate::case_with(SubSides::Recursive), 300))
            .chain(super::sample(generate::cyclic_case(), 300));
        for case in cases {
            let src = case.schema.source();
            let schema = compile(&src);
            let Ok(oracle) = Reference::new(&schema, &case.tuples) else {
                continue;
            };
            let universe = oracle.universe();
            let memory = engine(MemoryStore::new(), &src, &case, usize::MAX);
            let capped = engine(MemoryStore::new(), &src, &case, CAP);
            for &q in &case.queries {
                let (resource, permission, subject) = query(&schema, &oracle, &universe, q);
                let req = {
                    let mut api_request = CheckRequest::new(resource, permission, subject);
                    api_request.consistency = Consistency::Latest;
                    api_request
                };
                if let Ok((_, t)) = capped.check_with_trace(req.clone())
                    && t.truncated
                {
                    *seen.entry("truncated").or_default() += 1;
                }
                let Ok((_, t)) = memory.check_with_trace(req) else {
                    continue;
                };
                for n in t.nodes() {
                    let mut add = |k: &'static str| *seen.entry(k).or_default() += 1;
                    match n.source {
                        TraceSource::MemoHit { .. } => add("memo_hit"),
                        TraceSource::CycleHit { of } => {
                            add("cycle_hit");
                            match of {
                                None => add("cycle_hit unresolved"),
                                Some(of) if of > n.id => add("cycle_hit forward"),
                                Some(_) => {}
                            }
                        }
                        TraceSource::Cycle { passes: 1 } => add("cycle"),
                        TraceSource::Cycle { .. } => add("cycle 2+ passes"),
                        TraceSource::Skipped => add("skipped"),
                        _ => {}
                    }
                    if n.provisional {
                        add("provisional");
                    }
                    match n.kind {
                        TraceKind::SubjectSet => add("subject_set"),
                        TraceKind::Exclusion => add("exclusion"),
                        TraceKind::ArrowAll => add("arrow_all"),
                        TraceKind::SelfMembership => add("self"),
                        TraceKind::Wildcard if n.result == Some(true) => add("wildcard hit"),
                        _ => {}
                    }
                }
            }
        }
        eprintln!("trace features over the samples: {seen:?}");
        for key in [
            "memo_hit",
            "cycle_hit",
            "cycle",
            "cycle 2+ passes",
            "skipped",
            "provisional",
            "subject_set",
            "exclusion",
            "arrow_all",
            "self",
            "wildcard hit",
            "truncated",
        ] {
            assert!(seen.get(key).copied().unwrap_or(0) >= 5, "{key}: {seen:?}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..config(0) })]

        /// The trace property, quick: 64 cases per generator variant.
        #[test]
        fn trace_matches_check_and_reference(case in generate::case()) {
            agrees(&case)?;
        }

        /// Quick, with monotone recursion beneath subtracted sides.
        #[test]
        fn trace_recursive_sub_matches_check_and_reference(
            case in generate::case_with(SubSides::Recursive)
        ) {
            agrees(&case)?;
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..config(0) })]

        /// The trace property, quick, on cases built so cyclic heads re-run.
        #[test]
        fn trace_cyclic_matches_check_and_reference(case in generate::cyclic_case()) {
            agrees(&case)?;
        }
    }

    /// The trace property on [`generate::cyclic_case`], ≥ 1 000 cases, printing how many
    /// cases (and checks) made a head re-run, and failing if too few did to test it.
    #[test]
    #[ignore = "slow: 1 000+ cases; run with --ignored"]
    fn trace_cyclic_matches_check_and_reference_full() {
        use std::collections::BTreeMap;
        use std::sync::Mutex;

        let seen: Mutex<(u32, u32, BTreeMap<u64, u32>)> = Mutex::new((0, 0, BTreeMap::new()));
        let config = config(1000);
        // At least 1 000, or exactly PROPTEST_CASES on Postgres (`config`).
        let want = config.cases;
        let mut runner = TestRunner::new(config);
        let result = runner.run(&generate::cyclic_case(), |case| {
            let passes = agrees(&case)?;
            let mut s = seen.lock().unwrap();
            s.0 += 1;
            if passes.iter().any(|&p| p > 1) {
                s.1 += 1;
            }
            for p in passes {
                *s.2.entry(p).or_default() += 1;
            }
            Ok(())
        });
        if let Err(e) = result {
            panic!("{e}");
        }
        let (cases, reran, per_check) = seen.into_inner().unwrap();
        eprintln!(
            "cyclic cases: {cases}; with a check whose head re-ran (cycle_passes > 1): {reran}; \
             checks by cycle_passes: {per_check:?}"
        );
        assert!(cases >= want);
        // About 20% re-run a head; 10% leaves room for seed variance (17% seen).
        assert!(
            reran * 10 >= cases,
            "only {reran} of {cases} cases re-ran a head"
        );
    }

    proptest! {
        #![proptest_config(config(1000))]

        /// The trace property, ≥ 1 000 cases.
        #[test]
        #[ignore = "slow: 1 000+ cases; run with --ignored"]
        fn trace_matches_check_and_reference_full(case in generate::case()) {
            agrees(&case)?;
        }

        /// With monotone recursion beneath subtracted sides, ≥ 1 000 cases.
        #[test]
        #[ignore = "slow: 1 000+ cases; run with --ignored"]
        fn trace_recursive_sub_matches_check_and_reference_full(
            case in generate::case_with(SubSides::Recursive)
        ) {
            agrees(&case)?;
        }
    }
}
