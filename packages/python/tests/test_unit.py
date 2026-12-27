import copy
import json
import pickle
import threading
from collections import OrderedDict
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict
from datetime import datetime
from decimal import Decimal
from enum import Enum, IntEnum
from types import MappingProxyType
from typing import Any

import pytest

from kaycue import Column, DynamicColumn, KayCue, KayCueConfigError, KqlError, Span, StoredColumn, from_utf16, to_utf16

kaycue = KayCue(
    tables={
        "Events": {
            "source": ["app", "events"],
            "columns": {
                "tenant": "long",
                "id": "long",
                "name": "string",
                "ts": "datetime",
                "v": "real",
                "ok": "bool",
            },
        },
        "Secrets": {"columns": {"key": "string"}},
    },
)
user = kaycue.for_user(tables={"Events": {"where": {"tenant": 42}, "hide": ["tenant"]}})


def for_rule(rule: Any, source: KayCue = kaycue) -> Any:
    """Passes a rule without type checks, because these tests make mistakes on purpose."""
    return source.for_user(tables={"Events": rule})


def types(values: Any) -> list[tuple[type, Any]]:
    """Makes comparisons exact, because 1 == 1.0 == True in Python."""
    return [(type(value), value) for value in values]


def test_compiles_a_query() -> None:
    out = user.compile("Events | where id == 9007199254740993 and v > 3.0 and ok == true | project id", "postgres")
    assert out.sql.startswith('SELECT c1 AS "id" FROM ')
    assert '"app"."events"' in out.sql
    assert "$4" in out.sql
    assert types(out.params) == types([42, 9007199254740993, 3.0, True])
    assert out.columns == [Column("id", "long")]
    mysql = user.compile("Events", "mysql").sql
    assert "`app`.`events`" in mysql
    assert "?" in mysql
    # SQLite has no Boolean type, so the value becomes an integer.
    assert types(user.compile("Events | where ok == true", "sqlite").params) == types([42, 1])


def test_keeps_all_64_bits() -> None:
    for number in [2**63 - 1, -(2**63)]:
        params = for_rule({"where": {"tenant": number}}).compile("Events", "postgres").params
        assert types(params) == types([number])


def test_max_rows_limits_the_result() -> None:
    limited = kaycue.for_user(tables={"Events": {"all_rows": True}}, max_rows=10)
    assert limited.compile("Events", "mysql").params == (10,)
    none = kaycue.for_user(tables={"Events": {"all_rows": True}}, max_rows=0)
    assert none.compile("Events", "mysql").params == (0,)


def test_reports_errors_with_string_indexes() -> None:
    query = "Events | where name == '😀' and nope == 1"
    with pytest.raises(KqlError, match="nope") as caught:
        user.compile(query, "postgres")
    [diagnostic] = caught.value.diagnostics
    assert diagnostic.code == "unknown_column"
    assert query[diagnostic.span.start : diagnostic.span.end] == "nope"
    assert user.check("Events") == []
    assert user.check(query) == [diagnostic]
    # Applications send errors to web pages and to other processes.
    assert json.loads(json.dumps(asdict(diagnostic)))["span"] == {"start": 31, "end": 35}
    assert pickle.loads(pickle.dumps(caught.value)).diagnostics == [diagnostic]


def test_completes_and_describes_words_after_an_emoji() -> None:
    query = "Events | where name == '😀' and na"
    found = user.complete(query, len(query))
    assert query[found.replace.start : found.replace.end] == "na"
    assert [(i.label, i.kind, i.detail) for i in found.items] == [("name", "column", "string")]
    hover = user.hover(query + "me", len(query))
    assert hover is not None
    assert hover.title == "name: string"
    assert hover.span == Span(len(query) - 2, len(query) + 2)
    assert user.hover("Events | ", 100) is None
    assert user.complete("Events | ", 10**30) == user.complete("Events | ", 9)


def test_converts_positions_for_web_pages() -> None:
    text = "a😀b😀😀"
    assert [to_utf16(text, index) for index in range(7)] == [0, 1, 3, 4, 6, 8, 8]
    assert [from_utf16(text, offset) for offset in range(10)] == [0, 1, 1, 2, 3, 3, 4, 4, 5, 5]
    for convert in [to_utf16, from_utf16]:
        with pytest.raises(ValueError, match="negative"):
            convert(text, -1)


def test_hides_tables_without_a_rule_and_hidden_columns() -> None:
    assert user.check("Secrets")[0].code == "unknown_table"
    assert user.check("Events | project tenant")[0].code == "unknown_column"
    assert [item.label for item in user.complete("", 0).items] == ["Events"]


class Color(IntEnum):
    RED = 1


class Name(str, Enum):
    A = "a"


@pytest.mark.parametrize(
    "rule",
    [
        None,
        [],
        {},
        "all",
        True,
        {"where": None},
        {"where": {}},
        {"where": []},
        {"where": [("tenant", 42)]},
        {"where": "tenant"},
        {"where": {"tenant": None}},
        {"where": {"tenant": [None]}},
        {"where": {"tenant": [42, None]}},
        {"where": {"tenant": [[42]]}},
        {"where": {"tenant": float("nan")}},
        {"where": {"v": float("nan")}},
        {"where": {"v": float("inf")}},
        {"where": {"v": [1.0, float("-inf")]}},
        {"where": {"v": Decimal("1.5")}},
        {"where": {"ts": datetime(2024, 1, 1)}},
        {"where": {"name": b"a"}},
        {"where": {"name": "\ud800"}},
        # Two halves of a pair, which JSON would join into another string.
        {"where": {"name": "\ud83d\ude00"}},
        {"where": {"tenant": "42"}},
        # A bool is also an int in Python, but it is not a tenant.
        {"where": {"tenant": True}},
        {"where": {"tenant": [True]}},
        {"where": {"ok": 1}},
        {"where": {"tenant": 1.5}},
        {"where": {"tenant": 2.0**53}},
        {"where": {"tenant": 2**63}},
        {"where": {"tenant": -(2**63) - 1}},
        {"where": {"tenant": 10**5000}},
        {"where": {"tenant": {42}}},
        {"where": {"tenant": range(3)}},
        {"where": {"tenant": (n for n in [42])}},
        {"where": {"tenant": iter([42])}},
        {"where": {"tenant": {"equals": 42}}},
        {"where": {"tenant": lambda: 42}},
        {"where": {"typo": 42}},
        {"where": {"tenant": 42, None: 42}},
        {"where": {"tenant": 42, 1: 42}},
        {"wehre": {"tenant": 42}},
        {"wehre": {"tenant": 42}, "all_rows": True},
        {"where": {"tenant": 42}, "all_rows": True},
        {"where": {"tenant": 42}, "all_rows": False},
        {"where": {"tenant": 42}, "all_rows": None},
        {"where": None, "all_rows": True},
        {"where": {}, "all_rows": True},
        {"all_rows": False},
        {"all_rows": None},
        # These are equal to True or behave like it, but they are not the explicit choice.
        {"all_rows": 1},
        {"all_rows": 1.0},
        {"all_rows": "True"},
        {"allRows": True},
        {"all_rows": True, None: 1},
        {"all_rows": True, "hide": ["typo"]},
        {"all_rows": True, "hide": "tenant"},
        {"all_rows": True, "hide": None},
        {"all_rows": True, "hide": [None]},
        {"all_rows": True, "hide": {"tenant": True}},
        {"all_rows": True, "hide": (c for c in ["tenant"])},
    ],
)
def test_a_mistake_in_an_access_rule_never_allows_more_rows(rule: Any) -> None:
    with pytest.raises(KayCueConfigError):
        for_rule(rule)


def test_rejects_invalid_user_options() -> None:
    everything: Any = {"Events": {"all_rows": True}}
    invalid: list[Any] = [None, [], "Events", [("Events", {"all_rows": True})], {"Typo": {"all_rows": True}}, {1: {}}]
    for_user: Any = kaycue.for_user
    for tables in invalid:
        with pytest.raises(KayCueConfigError):
            for_user(tables=tables)
    for max_rows in [-1, 2**32, 1.0, True, False, "10", float("nan")]:
        with pytest.raises(KayCueConfigError):
            for_user(tables=everything, max_rows=max_rows)
    # Python itself reports missing and misspelled arguments.
    for options in [{}, {"tables": everything, "max_row": 1}, {"tables": everything, "maxRows": 1}]:
        with pytest.raises(TypeError):
            for_user(**options)


def test_changing_the_options_later_does_not_change_the_access() -> None:
    rule: Any = {"where": {"tenant": 42, "id": [1, 2]}, "hide": ["tenant"]}
    tables: dict[str, Any] = {"Events": rule}
    queries = kaycue.for_user(tables=tables)
    rule["where"]["tenant"] = 7
    rule["where"]["id"].append(3)
    rule["hide"].clear()
    rule["all_rows"] = True
    tables["Secrets"] = {"all_rows": True}
    assert queries.compile("Events", "postgres").params == (42, 1, 2)
    assert len(queries.check("Events | project tenant")) == 1
    assert len(queries.check("Secrets")) == 1


def test_changing_the_schema_later_has_no_effect() -> None:
    tables: Any = {"Events": {"source": ["a", "b"], "columns": {"id": "long"}}}
    local = KayCue(tables=tables)
    expected = for_rule({"all_rows": True}, local).compile("Events", "sqlite")
    tables["Events"]["source"][1] = "c"
    tables["Events"]["columns"]["secret"] = "string"
    # A new instance receives the schema again.
    local._core._instance = None
    assert for_rule({"all_rows": True}, local).compile("Events", "sqlite") == expected


def test_row_filters_accept_lists_and_common_mappings() -> None:
    def params(where: Any) -> list[tuple[type, Any]]:
        return types(for_rule({"where": where}).compile("Events", "postgres").params)

    assert params({"tenant": [1, 2], "v": 3.0, "ok": True, "name": "a"}) == types([1, 2, 3.0, True, "a"])
    # An integer for a real column becomes a float.
    assert params({"v": 3}) == types([3.0])
    assert params({"tenant": (1, 2)}) == types([1, 2])
    assert params(MappingProxyType(OrderedDict(tenant=1))) == types([1])
    # The column decides what a whole float means.
    assert params({"tenant": 42.0}) == types([42])
    # A string is one value, and not a list of characters.
    assert params({"name": "xyz"}) == types(["xyz"])
    assert params({"tenant": Color.RED, "name": Name.A}) == types([1, "a"])
    assert params({"tenant": []}) == []
    no_rows = for_rule({"where": {"tenant": []}}).compile("Events", "postgres").sql
    assert no_rows != for_rule({"all_rows": True}).compile("Events", "postgres").sql


@pytest.mark.parametrize(
    "tables",
    [
        None,
        [],
        {"T": None},
        {"T": {}},
        {"T": {"columns": {}}},
        {"T": {"columns": None}},
        {"T": {"columns": ["a"]}},
        {"T": {"columns": {"a": "integer"}}},
        {"T": {"columns": {"a": int}}},
        {"T": {"columns": {1: "long"}}},
        {"T": {"columns": {"a": None}}},
        {"T": {"columns": {"a": ("datetime", "seconds")}}},
        {"T": {"columns": {"a": {}}}},
        {"T": {"columns": {"a": {"unit": "seconds"}}}},
        {"T": {"columns": {"a": {"type": "datetime", "units": "seconds"}}}},
        {"T": {"columns": {"a": {"type": "datetime", "unit": None}}}},
        {"T": {"columns": {"a": {"type": "datetime", "unit": 1000}}}},
        {"T": {"columns": {"a": {"type": "datetime", "unit": "s"}}}},
        {"T": {"columns": {"a": {"type": "bool", "storage": None}}}},
        {"T": {"columns": {"a": {"type": "bool", "storage": "Text"}}}},
        {"T": {"columns": {"a": {"type": "long", "storage": "text"}}}},
        {"T": {"columns": {"a": "long"}, "key": None}},
        {"T": {"columns": {"a": "long"}, "key": ["a"]}},
        {"T": {"columns": {"a": "long"}, "key": "b"}},
        {"T": {"columns": {"a": {"type": "timespan"}}}},
        {"T": {"columns": {"a": {"type": "long", "source": None}}}},
        {"T": {"columns": {"a": {"type": "long", "source": ["b"]}}}},
        {"T": {"columns": {"a": {"type": "long", "source": ""}}}},
        {"T": {"columns": {"a": {"type": "dynamic", "paths": None}}}},
        {"T": {"columns": {"a": {"type": "dynamic", "paths": [["b", "long"]]}}}},
        {"T": {"columns": {"a": {"type": "dynamic", "paths": {"b": None}}}}},
        {"T": {"columns": {"a": {"type": "dynamic", "paths": {1: "long"}}}}},
        {"T": {"columns": {"a": {"type": "dynamic", "paths": {"b": "int"}}}}},
        {"T": {"columns": {"a": {"type": "dynamic", "paths": {"b c": "long"}}}}},
        {"T": {"columns": {"a": {"type": "long", "paths": {"b": "long"}}}}},
        {"T": {"columns": {"a": {"type": "long", "source": "b"}, "b": "long"}}},
        {"T": {"columns": {"a": "long"}, "sorce": "t"}},
        {"T": {"columns": {"a": "long"}, "source": [1]}},
        {"T": {"columns": {"a": "long"}, "source": None}},
        {"T": {"columns": {"a": "long"}, "source": []}},
        {"T": {"columns": {"a": "long"}, "source": "\ud800"}},
    ],
    ids=repr,
)
def test_rejects_an_invalid_schema(tables: Any) -> None:
    with pytest.raises(KayCueConfigError):
        KayCue(tables=tables)


def test_reads_datetimes_and_timespans_that_are_stored_as_integers() -> None:
    ts: StoredColumn = {"type": "datetime", "unit": "milliseconds"}
    calls = KayCue(tables={"Calls": {"columns": {"id": "long", "ts": ts, "d": {"type": "timespan", "unit": "seconds"}}}})
    ts["unit"] = "seconds"
    query = calls.for_user(tables={"Calls": {"all_rows": True}}).compile(
        "Calls | where ts > datetime(2024-01-01) and d > 1m", "sqlite"
    )
    assert query.params == (1704067200000, 60)
    assert [c.type for c in query.columns] == ["long", "datetime", "timespan"]


def test_reads_booleans_that_are_stored_as_text_and_carries_the_key() -> None:
    runs = KayCue(
        tables={"Runs": {"columns": {"id": "long", "failed": {"type": "bool", "storage": "text"}}, "key": "id"}}
    )
    user = runs.for_user(tables={"Runs": {"where": {"failed": True}}})
    query = user.compile("Runs | project failed", "sqlite")
    assert query.params == ("true",)
    assert query.columns == [Column("failed", "bool")]
    assert query.key == Column("kaycue_key", "long")
    assert user.compile("Runs | count", "sqlite").key is None
    with pytest.raises(KayCueConfigError):
        runs.for_user(tables={"Runs": {"all_rows": True, "hide": ["id"]}})


def test_suggests_the_known_paths_of_a_dynamic_column() -> None:
    column: DynamicColumn = {
        "type": "dynamic",
        "paths": {"command": "string", "exit.code": "long", "['file-path']": "string"},
    }
    docs = KayCue(tables={"Docs": {"columns": {"input": column}}}).for_user(tables={"Docs": {"all_rows": True}})
    items = docs.complete("Docs | where input.", 19).items
    assert [(i.insert_text, i.detail) for i in items] == [
        ("command", "string"),
        ("exit", "dynamic"),
        ("['file-path']", "string"),
    ]
    hover = docs.hover("Docs | where input.exit.code", 25)
    assert hover is not None and hover.title == "code: long"


def test_columns_can_have_another_name_in_the_database() -> None:
    calls = KayCue(
        tables={
            "Calls": {
                "columns": {
                    "level": {"type": "string", "source": "severity"},
                    "ts": {"type": "datetime", "unit": "seconds", "source": "created"},
                }
            }
        }
    )
    user = calls.for_user(tables={"Calls": {"where": {"level": "error"}}})
    query = user.compile("Calls | where ts > datetime(2024-01-01)", "postgres")
    assert [c.name for c in query.columns] == ["level", "ts"]
    assert 't."severity"' in query.sql and 't."created"' in query.sql
    with pytest.raises(KayCueConfigError):
        calls.for_user(tables={"Calls": {"where": {"severity": "error"}}})


def test_rejects_arguments_of_the_wrong_type() -> None:
    untyped: Any = user
    for query in [None, b"Events", 1]:
        with pytest.raises(TypeError):
            untyped.compile(query, "postgres")
    with pytest.raises(TypeError):
        untyped.compile("Events", None)
    with pytest.raises(KayCueConfigError):
        untyped.compile("Events", "oracle")
    for offset in [None, 1.0, True, "1"]:
        with pytest.raises(TypeError):
            untyped.complete("Events", offset)
    for method in [untyped.complete, untyped.hover]:
        with pytest.raises(ValueError, match="negative"):
            method("Events", -1)


def test_survives_unusual_text_and_keeps_schemas_separate() -> None:
    assert user.check("Events | where name == '\ud800'") == []
    # Invalid text does not move the positions after it, even if it looks like a pair.
    query = "Events | where name == '\ud83d\ude00\udfff' and nope == 1"
    [diagnostic] = user.check(query)
    assert query[diagnostic.span.start : diagnostic.span.end] == "nope"
    assert user.compile("Events | where name == '\ud83d\ude00'", "sqlite").params == (42, "\ufffd\ufffd")
    assert len(user.check("(" * 60_000)) > 0
    assert user.check(f"Events | where {'(' * 60_000}")[0].code == "limit_exceeded"
    assert user.check("x" * 1_000_000)[0].code == "limit_exceeded"
    other = KayCue(tables={"Other": {"columns": {"a": "long"}}})
    assert other.for_user(tables={"Other": {"all_rows": True}}).check("Other") == []
    assert user.check("Events") == []


def test_provides_the_session_setup_statements() -> None:
    assert kaycue.session_setup("postgres") == "SET TIME ZONE 'UTC'"
    assert kaycue.session_setup("mysql") == "SET time_zone = '+00:00'"


def test_starts_a_new_instance_after_a_crash() -> None:
    local = KayCue(tables={"Events": {"columns": {"tenant": "long"}}})
    queries = local.for_user(tables={"Events": {"where": {"tenant": 42}}})
    expected = queries.compile("Events", "sqlite")
    broken = local._core._instance
    assert broken is not None
    # Reserving the whole address space makes the core run out of memory, which is a real crash.
    broken.send = lambda request: broken._call("kaycue_reserve", 0xFFFFFFFF)  # type: ignore[method-assign, assignment, return-value]
    with pytest.raises(Exception, match="wasm"):
        queries.compile("Events", "sqlite")
    assert local._core._instance is None
    assert queries.compile("Events", "sqlite") == expected
    assert local._core._instance is not broken


def test_threads_never_see_the_access_of_another_user() -> None:
    barrier = threading.Barrier(8)

    def work(tenant: int) -> None:
        barrier.wait()
        for round in range(100):
            queries = for_rule({"where": {"tenant": tenant}})
            shared = users[(tenant + round) % 8]
            assert queries.compile(f"Events | where id == {round}", "postgres").params == (tenant, round)
            assert shared.compile("Events", "postgres").params == ((tenant + round) % 8,)

    users: list[Any] = [for_rule({"where": {"tenant": tenant}}) for tenant in range(8)]
    with ThreadPoolExecutor(8) as pool:
        list(pool.map(work, range(8)))


def test_objects_cannot_be_copied_by_accident() -> None:
    # A copy would share the WebAssembly instance without sharing its lock.
    with pytest.raises(TypeError):
        copy.deepcopy(kaycue)


def test_reads_a_changing_mapping_once() -> None:
    class Changing(dict[str, Any]):
        """Returns another value each time, like a mapping that another thread changes."""

        reads = 0

        def items(self) -> Any:
            self.reads += 1
            return {"tenant": self.reads}.items()

        def __iter__(self) -> Iterator[str]:
            raise AssertionError("This would be a second read.")

    where = Changing()
    assert for_rule({"where": where}).compile("Events", "postgres").params == (1,)
    assert where.reads == 1
