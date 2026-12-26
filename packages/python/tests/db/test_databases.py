"""Checks that the real drivers accept KayCue's parameters.

The SQL itself is tested in crates/kaycue-db-tests, which uses the same environment variables.
"""

import asyncio
import json
import os
import sys
from collections.abc import Callable, Iterator
from datetime import datetime, timezone
from typing import Any

import database
import pytest

from kaycue import KayCue

TABLE = "kaycue_python_test"
kaycue = KayCue(
    tables={
        "T": {
            "source": TABLE,
            "columns": {
                "id": "long",
                "name": "string",
                "ts": "datetime",
                "v": "real",
                "ok": "bool",
                "odd %s ? $1 %": "long",
            },
        },
        "J": {"source": TABLE, "columns": {"id": "long", "j": "dynamic"}},
    },
)
BIG = 9007199254740993
user = kaycue.for_user(tables={"T": {"where": {"id": [1, 2, BIG]}}, "J": {"all_rows": True}}, max_rows=100)


def address(variable: str) -> str:
    url = os.environ.get(variable)
    if not url:
        pytest.fail(f"Set {variable} to run this test.")
    return url


OPEN: dict[str, Callable[[], database.Database]] = {
    "sqlite3": lambda: database.open_sqlite(":memory:"),
    "psycopg": lambda: database.open_postgres(address("KAYCUE_POSTGRES_URL"), kaycue),
    "mysql-connector": lambda: database.open_mysql(address("KAYCUE_MYSQL_URL"), kaycue),
    "pymysql": lambda: database.open_pymysql(address("KAYCUE_MYSQL_URL"), kaycue),
}


@pytest.fixture(params=OPEN)
def db(request: pytest.FixtureRequest) -> Iterator[database.Database]:
    db = OPEN[request.param]()
    try:
        db.run(f"DROP TABLE IF EXISTS {TABLE}", ())
        timestamp = {"postgres": "timestamptz", "mysql": "datetime(6)", "sqlite": "text"}[db.dialect]
        odd = "`odd %s ? $1 %`" if db.dialect == "mysql" else '"odd %s ? $1 %"'
        db.run(
            f"CREATE TABLE {TABLE} (id bigint, name varchar(20), ts {timestamp}, v double precision, ok boolean,"
            f" {odd} bigint)",
            (),
        )
        try:
            db.run(
                f"""INSERT INTO {TABLE} VALUES (1, 'a', '2024-01-01 10:00:00', 0.1, true, 5),
                (2, 'é😀', '2024-01-01 11:00:00.123456', 1e300, false, 6), ({BIG}, 'A', NULL, NULL, NULL, NULL),
                (3, 'b', NULL, 1, true, 5)""",
                (),
            )
            yield db
        finally:
            db.run(f"DROP TABLE {TABLE}", ())
    finally:
        db.close()


def run(db: database.Database, query: str) -> list[dict[str, Any]]:
    compiled = user.compile(query, db.dialect)
    rows = db.run(compiled.sql, compiled.params)
    assert all(list(row) == [column.name for column in compiled.columns] for row in rows)
    return rows


def test_parameters(db: database.Database) -> None:
    def ids(query: str) -> list[int]:
        return [row["id"] for row in run(db, f"{query} | project id")]

    assert ids("T | sort by id asc") == [1, 2, BIG]
    assert ids(f"T | where id == {BIG}") == [BIG]
    assert ids("T | where v == 0.1 and ok == true") == [1]
    assert ids("T | where v == 1e300 and ok == false") == [2]
    assert ids("T | where v < 3.0") == [1]
    assert ids("T | where name == 'é😀'") == [2]
    assert ids("T | where name =~ 'a' | sort by id asc | take 1") == [1]
    assert ids("T | where ts between (datetime(2024-01-01T10:30:00Z) .. 1h)") == [2]
    assert ids("T | where id % 2 == 0") == [2]
    # Two uses of a value, and parameters both before and inside a projection.
    assert ids("T | extend n = iff(name == 'a', 7, 8) | where n == 7 or v == 1e300 | sort by n asc") == [1, 2]
    # Characters that drivers may take for placeholders or escapes.
    assert ids("T | where ['odd %s ? $1 %'] == 5") == [1]


@pytest.mark.parametrize("text", ["%s", "100%", "?", "$1", 'it\'s "quoted"', "back\\slash\\", "' OR 1=1 -- ", "\n\t`"])
def test_text_arrives_unchanged(db: database.Database, text: str) -> None:
    literal = text.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\t", "\\t")
    query = f'T | where id == 1 | project text = strcat("{literal}", name), same = "{literal}" == "{literal}"'
    [row] = run(db, query)
    assert row["text"] == text + "a"
    assert row["same"] == 1


def test_json(db: database.Database) -> None:
    db.run(f"ALTER TABLE {TABLE} ADD COLUMN j json", ())
    db.run(f"""UPDATE {TABLE} SET j = '{{"é k": "😀", "n": [5, 1.5, 7]}}' WHERE id = 1""", ())
    [row] = run(db, "J | where tolong(j.n[0]) == 5 and tostring(j['é k']) == '😀' | project s = tostring(j['é k']), n = tolong(j.n[-1]), j")
    assert row["s"] == "😀"
    assert row["n"] == 7
    assert isinstance(row["j"], str)
    assert json.loads(row["j"]) == {"é k": "😀", "n": [5, 1.5, 7]}


def test_results(db: database.Database) -> None:
    [row] = run(db, "T | where id == 2 | extend day = bin(ts, 1d), after = ts - datetime(2024-01-01)")
    moment = datetime(2024, 1, 1, 11, 0, 0, 123456, timezone.utc)
    microseconds = (11 * 3600) * 1_000_000 + 123456
    assert row["after"] == microseconds
    assert type(row["id"]) is int
    assert type(row["v"]) is float
    assert row["name"] == "é😀"
    if db.dialect == "postgres":
        assert row["ts"] == moment
        assert row["ts"].utcoffset().total_seconds() == 0
        assert row["day"] == datetime(2024, 1, 1, tzinfo=timezone.utc)
        assert row["ok"] is False
    elif db.dialect == "mysql":
        assert row["ts"] == moment.replace(tzinfo=None)
        assert row["day"] == datetime(2024, 1, 1)
        assert (type(row["ok"]), row["ok"]) == (int, 0)
    else:
        assert row["ts"] == "2024-01-01T11:00:00.123456Z"
        assert row["day"] == "2024-01-01T00:00:00.000000Z"
        assert (type(row["ok"]), row["ok"]) == (int, 0)


def test_stops_slow_queries(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(database, "TIMEOUT_SECONDS", 1)
    slow = {
        "sqlite3": "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT max(i) FROM n",
        "psycopg": "SELECT pg_sleep(20)",
        "mysql-connector": "SELECT COUNT(*) FROM information_schema.tables WHERE SLEEP(20) = 0",
        "pymysql": "SELECT COUNT(*) FROM information_schema.tables WHERE SLEEP(20) = 0",
    }
    for name, open_driver in OPEN.items():
        db = open_driver()
        try:
            with pytest.raises(Exception, match=r"interrupt|timeout|maximum statement execution time"):
                db.run(slow[name], ())
        finally:
            db.close()


def test_async_psycopg() -> None:
    import psycopg

    async def query() -> list[Any]:
        url = address("KAYCUE_POSTGRES_URL")
        async with await psycopg.AsyncConnection.connect(url, cursor_factory=psycopg.AsyncRawCursor) as connection:
            await connection.execute(kaycue.session_setup("postgres"))
            await connection.execute("CREATE TEMPORARY TABLE kaycue_python_async (id bigint, name text) ON COMMIT DROP")
            await connection.execute("INSERT INTO kaycue_python_async VALUES (1, 'a'), (2, 'b')")
            local = KayCue(tables={"A": {"source": "kaycue_python_async", "columns": {"id": "long", "name": "string"}}})
            compiled = local.for_user(tables={"A": {"where": {"id": 2}}}).compile("A | where name != 'a'", "postgres")
            cursor = await connection.execute(compiled.sql, compiled.params)
            return await cursor.fetchall()

    # psycopg does not support the default event loop of Windows.
    factory = asyncio.SelectorEventLoop if sys.platform == "win32" else asyncio.new_event_loop
    loop = factory()
    try:
        assert loop.run_until_complete(query()) == [(2, "b")]
    finally:
        loop.close()
