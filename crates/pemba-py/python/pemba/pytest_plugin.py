"""pytest fixtures for testing permissions against a real Postgres (``docs/06-api.md`` §2.6).

Opt in from your ``conftest.py``; pemba does not load it into every test run::

    pytest_plugins = ["pemba.pytest_plugin"]

Fixtures:

- ``pemba_postgres_url``: the server to use, from ``PEMBA_TEST_POSTGRES_URL``. Tests that need
  it are skipped when it is unset. Override the fixture to supply your own URL, for example
  from a container your suite already starts.
- ``pemba_authz_schema``: the pemba schema source to write, ``None`` by default. Override it to
  return your schema, e.g. ``Path("authz.zed").read_text()``.
- ``pemba_postgres_schema``: a fresh Postgres schema for one test, dropped afterwards. Create
  your own tables in it to test writes inside your transaction.
- ``pemba_engine``: an engine on a migrated store in that schema, with ``pemba_authz_schema``
  written, closed after the test.

``assert_allowed`` and ``assert_denied`` are in ``pemba.testing``.
"""

from __future__ import annotations

import os
from collections.abc import Iterator

import pytest

from pemba import Engine
from pemba.testing import postgres_engine, postgres_schema

__all__ = ["pemba_authz_schema", "pemba_engine", "pemba_postgres_schema", "pemba_postgres_url"]

URL_ENV = "PEMBA_TEST_POSTGRES_URL"


@pytest.fixture(scope="session")
def pemba_postgres_url() -> str:
    """The Postgres server to test against, from ``PEMBA_TEST_POSTGRES_URL``."""
    url = os.environ.get(URL_ENV, "")
    if not url:
        pytest.skip(f"set {URL_ENV} to run tests against Postgres")
    return url


@pytest.fixture
def pemba_authz_schema() -> str | None:
    """The pemba schema to write into ``pemba_engine``; override it to supply yours."""
    return None


@pytest.fixture
def pemba_postgres_schema(pemba_postgres_url: str) -> Iterator[str]:
    """A fresh Postgres schema for this test, dropped with everything in it afterwards."""
    with postgres_schema(pemba_postgres_url) as name:
        yield name


@pytest.fixture
def pemba_engine(
    pemba_postgres_url: str, pemba_postgres_schema: str, pemba_authz_schema: str | None
) -> Iterator[Engine]:
    """An engine on a migrated store in ``pemba_postgres_schema``, closed after the test."""
    with postgres_engine(
        pemba_postgres_url, pemba_authz_schema, schema=pemba_postgres_schema
    ) as engine:
        yield engine
