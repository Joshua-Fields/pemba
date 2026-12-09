"""``CheckTrace.reason``, ``pemba.testing`` and ``pemba.pytest_plugin`` (``docs/06-api.md``
§2.6, §3.2).

The Postgres tests need ``PEMBA_PG_URL``, like ``test_postgres.py``, and psycopg 3; without
them they report "not run".
"""

from __future__ import annotations

import importlib
import importlib.util
import os
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

import pemba
from pemba.testing import assert_allowed, assert_denied, postgres_engine, postgres_schema

URL = os.environ.get("PEMBA_PG_URL", "")
needs_pg = pytest.mark.skipif(
    not URL or importlib.util.find_spec("psycopg") is None,
    reason="not run: set PEMBA_PG_URL and install psycopg",
)


# ---- CheckTrace.reason ----


def test_reason_names_the_granting_relationships(engine: pemba.Engine) -> None:
    engine.write(touch=["document:readme#viewer@group:eng#member", "group:eng#member@user:anne"])
    t = engine.check_with_trace("document:readme", "view", "user:anne")
    assert t.reason() == (
        "user:anne has view on document:readme: granted by "
        "document:readme#viewer@group:eng#member, group:eng#member@user:anne"
    )


def test_reason_names_what_removed_a_grant(engine: pemba.Engine) -> None:
    engine.write(touch=["document:readme#viewer@user:bob", "document:readme#banned@user:bob"])
    t = engine.check_with_trace("document:readme#view_not_banned@user:bob")
    assert t.reason() == (
        "user:bob does not have view_not_banned on document:readme: "
        "removed by document:readme#banned@user:bob"
    )


def test_reason_names_where_nothing_matched(engine: pemba.Engine) -> None:
    t = engine.check_with_trace("document:readme", "view", "user:zed")
    r = t.reason()
    assert r.startswith("user:zed does not have view on document:readme: no relationship found for ")
    assert "document:readme#viewer" in r and "document:readme#parent" in r
    assert "\n" not in r


# ---- assert_allowed / assert_denied ----


def test_assertions_pass_and_return_the_trace(engine: pemba.Engine) -> None:
    rev = engine.write(touch=["document:readme#owner@user:anne"])
    t = assert_allowed(engine, "document:readme", "view", "user:anne", at_least=rev)
    assert isinstance(t, pemba.CheckTrace) and t.allowed
    assert not assert_denied(engine, "document:readme#view@user:bob", at_least=rev).allowed


def test_a_wrong_answer_explains_itself(engine: pemba.Engine) -> None:
    engine.write(touch=["document:readme#owner@user:anne"])
    with pytest.raises(AssertionError) as denied:
        assert_allowed(engine, "document:readme#view@user:bob", msg="bob should see it")
    text = str(denied.value)
    assert text.startswith("bob should see it\nexpected allowed: user:bob does not have view")
    assert "denied: document:readme#view@user:bob" in text  # the --explain tree

    with pytest.raises(AssertionError) as allowed:
        assert_denied(engine, "document:readme", "view", "user:anne")
    assert str(allowed.value).startswith(
        "expected denied: user:anne has view on document:readme: granted by "
        "document:readme#owner@user:anne"
    )


def test_assertions_refuse_a_malformed_query(engine: pemba.Engine) -> None:
    with pytest.raises(TypeError):
        assert_allowed(engine, "document:readme", "view")


def test_errors_are_not_answers(engine: pemba.Engine) -> None:
    # An unknown permission is an error from check, never a pass or a failed assertion.
    with pytest.raises(pemba.PembaError):
        assert_denied(engine, "document:readme", "no_such_perm", "user:anne")


# ---- Postgres helpers ----


def _schemas(url: str, like: str) -> list[str]:
    psycopg = importlib.import_module("psycopg")
    with psycopg.connect(url, autocommit=True) as c:
        rows = c.execute(
            "SELECT nspname FROM pg_namespace WHERE nspname LIKE %s", (like,)
        ).fetchall()
    return [r[0] for r in rows]


@needs_pg
def test_postgres_engine_uses_and_drops_a_fresh_schema() -> None:
    from conftest import SCHEMA

    with postgres_schema(URL, prefix="pemba_tt") as name:
        assert _schemas(URL, name) == [name]
        with postgres_engine(URL, SCHEMA, schema=name) as engine:
            rev = engine.write(touch=["document:readme#owner@user:anne"])
            assert_allowed(engine, "document:readme#view@user:anne", at_least=rev)
        with pytest.raises(pemba.EngineClosedError):
            engine.check("document:readme#view@user:anne")
        assert _schemas(URL, name) == [name], "a given schema is left in place"
    assert _schemas(URL, name) == []

    with postgres_engine(URL, SCHEMA) as engine:
        engine.write(touch=["document:readme#owner@user:anne"])
    assert _schemas(URL, "pemba_test_%") == []


def test_postgres_schema_refuses_an_unsafe_prefix() -> None:
    with pytest.raises(ValueError):
        with postgres_schema("postgres://unused", prefix='x"; DROP SCHEMA public; --'):
            pass


# ---- the pytest plugin ----

PLUGIN_CONFTEST = """
from pathlib import Path

import pytest

pytest_plugins = ["pemba.pytest_plugin"]

@pytest.fixture
def pemba_authz_schema() -> str:
    return Path("authz.zed").read_text()
"""

PLUGIN_TESTS = """
from pemba.testing import assert_allowed, assert_denied

def test_engine(pemba_engine, pemba_postgres_schema):
    rev = pemba_engine.write(touch=["document:readme#owner@user:anne"])
    assert_allowed(pemba_engine, "document:readme#view@user:anne", at_least=rev)
    assert_denied(pemba_engine, "document:readme#view@user:bob", at_least=rev)
    assert pemba_postgres_schema.startswith("pemba_test_")

def test_fails_with_the_reason(pemba_engine):
    assert_allowed(pemba_engine, "document:readme#view@user:bob")
"""


def _run_plugin(tmp_path: Path, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    from conftest import SCHEMA

    (tmp_path / "authz.zed").write_text(SCHEMA)
    (tmp_path / "conftest.py").write_text(textwrap.dedent(PLUGIN_CONFTEST))
    (tmp_path / "test_app.py").write_text(textwrap.dedent(PLUGIN_TESTS))
    return subprocess.run(
        [sys.executable, "-m", "pytest", "-q", "-rs", "-p", "no:cacheprovider", str(tmp_path)],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        timeout=300,
    )


def test_plugin_skips_without_a_url(tmp_path: Path) -> None:
    env = {k: v for k, v in os.environ.items() if k != "PEMBA_TEST_POSTGRES_URL"}
    out = _run_plugin(tmp_path, env)
    assert out.returncode == 0, out.stdout + out.stderr
    assert "2 skipped" in out.stdout and "PEMBA_TEST_POSTGRES_URL" in out.stdout


@needs_pg
def test_plugin_fixtures_on_postgres(tmp_path: Path) -> None:
    out = _run_plugin(tmp_path, {**os.environ, "PEMBA_TEST_POSTGRES_URL": URL})
    assert out.returncode == 1, out.stdout + out.stderr
    assert "1 failed, 1 passed" in out.stdout, out.stdout
    assert "expected allowed: user:bob does not have view on document:readme" in out.stdout
    assert _schemas(URL, "pemba_test_%") == []
