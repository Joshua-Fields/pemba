# 0.4.0 release record

**0.4.0 is tagged: `v0.4.0` on `f4294d2afd361be0478ce5f320e6d61a9db5e4e7`, the merge of PR
#119, on 2026-12-09.** The [publication record](#publication-record) below says what is published
and what is still open. This document supplies no approval. Published 0.3.0 and its
[record](RELEASE-0.3.0.md) remain unchanged. The text after the publication record is kept as
evidence.

## Publication record

Read from public sources on 2026-12-09, and the PyPI part on 2026-12-11. The first three
post-publication checks were run on 2026-12-11, after the wheels reached PyPI.

**Approval.** The maintainer approved merging PR #119 at `fc23a1d` and tagging its merge, in a
Claude Code session on 2026-12-09. There is no public approval comment.

**Git and GitHub.** Tag `v0.4.0` is a lightweight tag on
`f4294d2afd361be0478ce5f320e6d61a9db5e4e7`, the merge of PR #119. It was pushed by the maintainer;
the session that prepared the release could not push tags. The
[GitHub Release](https://github.com/Joshua-Fields/pemba/releases/tag/v0.4.0) was published at
2026-12-09T16:14:46Z, is neither a draft nor a pre-release, and has `playground-0.4.0.tar.gz`. CI
and Playground passed on `f4294d2` on `main`.

**PyPI** (`pypi.org/pypi/pemba/0.4.0/json`). Published on 2026-12-11 by attempt 4 of the
[wheels run](https://github.com/Joshua-Fields/pemba/actions/runs/48346157449), whose `pypi`
environment deployment shows as approved by `Joshua-Fields`. Earlier attempts uploaded nothing:

- Attempt 1 (2026-12-09): `build (macos-arm64)` was never acquired by a hosted runner, so the
  smoke jobs and `publish to PyPI` were skipped.
- Attempt 2 (2026-12-09): all four macOS smoke jobs were never acquired by a hosted runner, so
  `publish to PyPI` was skipped.
- Attempt 3 (started 2026-12-09): every smoke job passed that day. The deployment was approved
  on 2026-12-11, and `publish to PyPI` then failed while generating attestations, before any
  upload, in `pypa/gh-action-pypi-publish`:
  `rekor.sigstore.dev` answered `500 Server Error` ("unexpected result from transparency log").
- Attempt 4 (2026-12-11): `publish to PyPI` re-ran on the same artifacts and passed.

None of these files is yanked:

| File | Uploaded (UTC) |
|---|---|
| `pemba-0.4.0-cp311-abi3-macosx_10_12_x86_64.whl` | 2026-12-11T09:46:21Z |
| `pemba-0.4.0-cp311-abi3-macosx_11_0_arm64.whl` | 2026-12-11T09:46:23Z |
| `pemba-0.4.0-cp311-abi3-manylinux_2_17_aarch64.manylinux2014_aarch64.whl` | 2026-12-11T09:46:24Z |
| `pemba-0.4.0-cp311-abi3-manylinux_2_17_x86_64.manylinux2014_x86_64.whl` | 2026-12-11T09:46:26Z |
| `pemba-0.4.0-cp311-abi3-win_amd64.whl` | 2026-12-11T09:46:27Z |
| `pemba-0.4.0.tar.gz` | 2026-12-11T09:46:29Z |

**crates.io** (`crates.io/api/v1/crates/<name>/0.4.0`). All nine shipping crates have 0.4.0, none
yanked. They were uploaded with `cargo publish --workspace`, which chose its own order: it differs
from the sequence in step 4 of the 0.3.0 record (`pemba-fixtures` before `pemba-store-sqlite`, and
`pemba` before `pemba-store-postgres`), and every upload was accepted. They went up two days before
the PyPI files, while the wheels run was still building.

| Crate | Uploaded (UTC) |
|---|---|
| `pemba-schema` | 2026-12-09T16:14:36Z |
| `pemba-core` | 2026-12-09T16:14:39Z |
| `pemba-sqlite-common` | 2026-12-09T16:14:41Z |
| `pemba-store-memory` | 2026-12-09T16:14:42Z |
| `pemba-fixtures` | 2026-12-09T16:14:45Z |
| `pemba-store-sqlite` | 2026-12-09T16:14:45Z |
| `pemba` | 2026-12-09T16:14:48Z |
| `pemba-store-postgres` | 2026-12-09T16:14:49Z |
| `pemba-cli` | 2026-12-09T16:14:51Z |

### Post-publication checks

The first three were run on 2026-12-11 in a clean Linux x86_64 container, from the public
registries only (Python 3.13 in a fresh venv; Rust 1.99.0, the declared MSRV). The rest are still
for the maintainer:

- [x] `pip install "pemba[fastapi]==0.4.0"`; import `pemba.testing` and `pemba.contrib.fastapi.Authz`
  (installed the manylinux x86_64 wheel; the README example also ran on `Engine.memory()` and
  `Engine.sqlite()`)
- [x] `cargo install pemba-cli --version 0.4.0 --locked`; `pemba --version` prints `pemba 0.4.0`
  (on rustc 1.97 it refuses with "requires rustc 1.99 or newer", as the MSRV says)
- [x] `cargo add pemba@0.4.0`, `cargo check` (also passed with all eight library crates added;
  every one resolved to 0.4.0)
- [ ] docs.rs pages for the eight library crates and `pemba-cli`
- [ ] `joshua-fields.github.io/pemba/` and `/pemba/v/0.4.0/` show 0.4.0 and `f4294d2`
- [ ] `examples/django` from the tag against pemba 0.4.0 from PyPI

## Decisions for the maintainer

Ticked items are decisions the maintainer stated. Neither this record nor green CI makes any of
them.

- [x] **Delete-in-transaction is in this release.** Accepted by the maintainer on 2026-11-04. It
  reached `main` when #107 merged, and OQ-069 is accepted. Needle does not need it.
- [x] **What the next versions are called.** Decided by the maintainer on 2026-11-04: 0.5.0 is the
  Django helper (`pemba.contrib.django`, Tasks 3 and 4 of its plan), and 0.6.0 is authorised
  queries (M8). `docs/08-milestones.md` and `ROADMAP.md` say so.
- [x] **The release date.** 2026-12-09, set by the maintainer on 2026-12-09. The release notes
  are extracted from that `CHANGELOG.md` section.
- [x] **Explicit approval of the exact candidate SHA.** On 2026-12-09 the maintainer approved,
  in a Claude Code session, merging PR #119 at `fc23a1d` and tagging the merge, `f4294d2`. There
  is no public approval comment, as 0.3.0 had.
- [ ] **Text on `main` between merge and publication.** `README.md` and the guides name 0.4.0
  and point to the releases page for what is published, and `ROADMAP.md` lists 0.4.0 under
  releases. That text stays true after publication and is visible on `main` before it. Merge
  close to publication if this matters.

Still open, for the maintainer alone:

- [x] Protected `pypi` environment review of the tag artifacts. Approved by the maintainer on
  2026-12-11, per the wheels run's deployment record.
- [x] Authenticated registry ownership, publisher, access and 2FA settings. Confirmed by the
  maintainer on 2026-12-11: sole owner on PyPI and of all nine crates on crates.io, the only
  PyPI trusted publisher is `Joshua-Fields/pemba` `wheels.yml` (environment `pypi`), no
  unexpected PyPI or crates.io tokens, and 2FA on for PyPI and GitHub (crates.io signs in
  through GitHub). The crates.io owner list was also checked publicly that day.
- [ ] Announcement decision.

## Added after the candidate (2026-12-09)

The maintainer chose on 2026-12-09 to ship PR #118 in 0.4.0: `CheckTrace.reason()`,
`pemba.testing` and `pemba.pytest_plugin`, and the `rusqlite` 0.41 bump for RUSTSEC-2026-0459
with the lockfile updates for the `serde_json`/`serde` advisories. #118's CI passed except
`smoke (macos-x86_64, Python 3.14)`, which GitHub cancelled twice because no hosted macOS runner
acquired it ("not acquired by Runner of type hosted"). It never ran, so this release has no
result for that cell from #118; the tag's wheel workflow runs it again before PyPI.

## Scope and compatibility

- **In:** `pinned_certificate_pem` (T10.5, ADR-017, OQ-070), `Engine::close` (T10.3, OQ-068),
  delete-in-transaction (T10.4, OQ-069), and from #118 the `CheckTrace` reason line
  (`CheckTrace::reason`, Python `CheckTrace.reason()`, `06` §3.2) and `pemba.testing` with
  `pemba.pytest_plugin` (`06` §2.6). #118 also moved the SQLite store to `rusqlite` 0.41 (SQLite
  3.54.1, RUSTSEC-2026-0459) and updated `serde_json` and `serde` past their advisories.
- **Out:** the Django helper (0.5.0) and authorised queries (M8, 0.6.0).
- **Compatibility:** additive. `PostgresConfig` is `#[non_exhaustive]`, `WritableStore::close` is
  a provided method, and storage formats and migrations are unchanged from 0.3.0.
- **Behaviour without the new options:** unchanged, including verification against the platform
  trust store and `sslmode=prefer` continuing in plaintext when a server refuses TLS.

**The reason for this release is confirmed in production.** Needle's Railway service logged
`invalid peer certificate: Other(OtherError(CaUsedAsEndEntity))`, and the tests reproduce that
message on Railway's public `postgres-ssl` image. **A pinned connection has not been tested
against a real Railway database,** only against that image. Needle's first pinned deployment is
that test.

## Verification record

Run locally on Windows on 2026-11-04, on `fee47e2` (this candidate rebased on `main` at `a62cdcf`)
plus text-only changes to `CHANGELOG.md`, `ROADMAP.md`, `docs/MAINTAINER-STATUS.md` and this
record, against disposable Postgres 18 containers: plain, snakeoil and Railway's image by digest.

| Check | Result |
|---|---|
| `cargo fmt`, clippy, `cargo doc`, `cargo deny`, fuzz fmt and check | Pass |
| `cargo test --workspace --all-features` with services | Pass |
| `pemba-store-postgres` without TLS; `revision_order -- --ignored` | Pass |
| pytest with CI drivers and services | 594 passed, 8 skipped |
| pytest in a tool-only venv, no services | 206 passed, 4 skipped |
| `mypy --strict tests`, both venvs | Pass |
| `examples/django`, Postgres and SQLite | Pass |
| Docs site tests and build | Pass |
| `cargo publish --workspace --dry-run --locked` | Pass, nothing uploaded |
| `playground/conformance/run.sh` | Native and WASM transcripts identical (45,323 lines) |
| Playground `npm audit --omit=dev` | 0 vulnerabilities |
| Playground `wasm`, `test`, `build`, `size`, `e2e` | Pass; 174 unit tests; 585.4 KB of a 700 KB budget; 72 e2e passed |
| `release.mjs notes 0.4.0` and `prerelease 0.4.0` | Extracts the section; `false` |

### Python 3.14 smoke test

`wheels.yml` failed on Python 3.14, on all four platforms that ran it on an early commit of #109:
`test_cancelling_aio_close_still_closes[memory]` raced. On 3.14 the close finished before the
cancel in 232 of 300 runs, against 0 of 300 on 3.11, and the engine closed in all 600. The test
was wrong, not `close`. #109 fixed the test, and `wheels.yml` passed on #109 afterwards. PyPI
publishing waits for every smoke job, so check `wheels.yml` is green on this candidate before
tagging.

### Only remote CI can prove

- `wheels.yml` on this candidate's own `Cargo.lock`, on every platform.
- The Postgres job on 15 and 18, including Railway's image by digest.

### Not run

- A pinned connection to a real Railway database.
- The wider `--ignored` suite beyond `revision_order`.
