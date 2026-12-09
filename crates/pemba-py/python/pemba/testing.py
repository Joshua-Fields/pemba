"""Helpers for testing an application's permissions (``docs/06-api.md`` §2.6).

``assert_allowed`` and ``assert_denied`` check one permission and, when the answer is not the
expected one, fail with the trace's one-line reason and the full ``--explain`` tree, so a
failing test says why without a second run. ``postgres_schema`` and ``postgres_engine`` give
each test a fresh Postgres schema that is dropped afterwards, for test suites that run
against a real server.

None of this needs pytest. The fixtures that wrap it are in ``pemba.pytest_plugin``.
"""

from __future__ import annotations

import importlib
import re
import uuid
from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any

from pemba import CheckTrace, Engine, PendingRevision

__all__ = ["assert_allowed", "assert_denied", "postgres_engine", "postgres_schema"]

# Lower case so it needs no quoting rules beyond the double quotes always used; short enough
# that a 32-character suffix stays under Postgres's 63-byte identifier limit.
_PREFIX = re.compile(r"[a-z_][a-z0-9_]{0,29}")


def _check(
    engine: Engine,
    query: tuple[str, ...],
    want: bool,
    at_least: int | PendingRevision | None,
    at_exactly: int | None,
    msg: str | None,
) -> CheckTrace:
    __tracebackhide__ = True
    if len(query) not in (1, 3):
        raise TypeError(
            "pass a tuple string ('doc:a#view@user:anne') or resource, permission and subject"
        )
    if len(query) == 1:
        trace = engine.check_with_trace(query[0], at_least=at_least, at_exactly=at_exactly)
    else:
        resource, permission, subject = query
        trace = engine.check_with_trace(
            resource, permission, subject, at_least=at_least, at_exactly=at_exactly
        )
    if trace.allowed is not want:
        expected = "allowed" if want else "denied"
        head = f"{msg}\n" if msg else ""
        raise AssertionError(f"{head}expected {expected}: {trace.reason()}\n\n{trace.render()}")
    return trace


def assert_allowed(
    engine: Engine,
    *query: str,
    at_least: int | PendingRevision | None = None,
    at_exactly: int | None = None,
    msg: str | None = None,
) -> CheckTrace:
    """Assert that ``engine.check(*query)`` is ``True``; return the trace.

    ``query`` is a tuple string (``"doc:a#view@user:anne"``) or resource, permission and
    subject, as for ``Engine.check``. On a deny, raises ``AssertionError`` with ``msg`` (if
    given), the trace's reason and its ``--explain`` tree. Evaluation errors propagate as
    they do from ``check``: an error is never an allow or a deny."""
    __tracebackhide__ = True
    return _check(engine, query, True, at_least, at_exactly, msg)


def assert_denied(
    engine: Engine,
    *query: str,
    at_least: int | PendingRevision | None = None,
    at_exactly: int | None = None,
    msg: str | None = None,
) -> CheckTrace:
    """Assert that ``engine.check(*query)`` is ``False``; return the trace.

    The counterpart of ``assert_allowed``: on an allow, the message names the relationships
    that granted it."""
    __tracebackhide__ = True
    return _check(engine, query, False, at_least, at_exactly, msg)


def _admin(url: str) -> Any:
    """An autocommit connection with psycopg 3 or psycopg2, whichever is installed."""
    # Imported by name: both are optional, and neither is needed by the rest of pemba.
    try:
        psycopg = importlib.import_module("psycopg")
    except ModuleNotFoundError as exc:
        if exc.name != "psycopg":
            raise
    else:
        return psycopg.connect(url, autocommit=True)
    try:
        psycopg2 = importlib.import_module("psycopg2")
    except ModuleNotFoundError as exc:
        if exc.name != "psycopg2":
            raise
        raise ImportError(
            "pemba.testing's Postgres helpers need psycopg 3 or psycopg2 to create and drop "
            "schemas; install one, for example: pip install 'psycopg[binary]'"
        ) from None
    conn = psycopg2.connect(url)
    conn.autocommit = True
    return conn


def _execute(url: str, sql: str) -> None:
    conn = _admin(url)
    try:
        cur = conn.cursor()
        try:
            cur.execute(sql)
        finally:
            cur.close()
    finally:
        conn.close()


@contextmanager
def postgres_schema(url: str, *, prefix: str = "pemba_test") -> Iterator[str]:
    """Create a uniquely named Postgres schema, yield its name, then drop it with everything
    in it.

    Create your application's tables in it as well, so a test can write a row and its
    relationships in one transaction (``Engine.write(conn=...)``). ``url`` needs the right to
    create schemas. Needs psycopg 3 or psycopg2."""
    if not _PREFIX.fullmatch(prefix):
        raise ValueError(f"prefix must match {_PREFIX.pattern}, got {prefix!r}")
    name = f"{prefix}_{uuid.uuid4().hex}"
    _execute(url, f'CREATE SCHEMA "{name}"')
    try:
        yield name
    finally:
        _execute(url, f'DROP SCHEMA IF EXISTS "{name}" CASCADE')


@contextmanager
def postgres_engine(
    url: str,
    authz_schema: str | None = None,
    *,
    schema: str | None = None,
    pool_size: int = 2,
    max_depth: int = 50,
) -> Iterator[Engine]:
    """Yield an engine on a migrated Postgres store, and close it afterwards.

    With ``schema=None`` the store goes in a fresh schema from ``postgres_schema``, dropped
    on exit; pass a name to use a schema you manage. ``authz_schema`` is the pemba schema
    source to write, if any. The engine is closed before the schema is dropped, so no pooled
    connection holds it open."""
    with postgres_schema(url) if schema is None else _given(schema) as name:
        engine = Engine.postgres(
            url, schema=name, auto_migrate=True, pool_size=pool_size, max_depth=max_depth
        )
        try:
            if authz_schema is not None:
                engine.write_schema(authz_schema)
            yield engine
        finally:
            engine.close()


@contextmanager
def _given(name: str) -> Iterator[str]:
    yield name
