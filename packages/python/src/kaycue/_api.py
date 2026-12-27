from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import Any, Literal, TypeAlias, TypedDict

from . import _wire
from ._core import Core
from ._text import Positions, replace_surrogates, to_utf16

Dialect: TypeAlias = Literal["postgres", "mysql", "sqlite"]
ColumnType: TypeAlias = Literal["bool", "long", "real", "string", "datetime", "dynamic"]
TimeUnit: TypeAlias = Literal["seconds", "milliseconds", "microseconds"]
"""The unit of a datetime or timespan that the database stores as an integer."""
FilterValue: TypeAlias = bool | int | float | str


class _Source(TypedDict, total=False):
    source: str
    """The column's name in the database. The default is its KQL name, which access rules always use."""


class NativeColumn(_Source):
    """A column that has the database's own type."""

    type: ColumnType


class _DynamicType(_Source):
    type: Literal["dynamic"]


class DynamicColumn(_DynamicType, total=False):
    """A JSON column whose usual paths are known."""

    paths: Mapping[str, Literal[ColumnType, "timespan"]]
    """The paths and their types, such as `{"exit.code": "long", "items[0].id": "long"}`. An index
    stands for every element. This only helps `complete` and `hover`, and changes no query."""


class StoredColumn(_Source):
    """A datetime or timespan that the database stores as an integer number of units."""

    type: Literal["datetime", "timespan"]
    unit: TimeUnit
    """For a datetime, the number counts from 1970-01-01 UTC."""


class TextColumn(_Source):
    """A bool that the database stores as the text `true` or `false`."""

    type: Literal["bool"]
    storage: Literal["text"]


class _TableColumns(TypedDict):
    columns: Mapping[str, ColumnType | NativeColumn | DynamicColumn | StoredColumn | TextColumn]
    """The columns and their types. Without a `source`, the name must match the database exactly. A
    timespan always needs a unit, such as `{"type": "timespan", "unit": "milliseconds"}`."""


class TableDefinition(_TableColumns, total=False):
    source: str | Sequence[str]
    """The name in the database, such as `["public", "events"]`. The default is the table's KQL name."""
    key: str
    """The column that identifies a row, such as `id`. Results then have its value for every row, even
    if the query drops the column. An access rule cannot hide it."""


class _Hide(TypedDict, total=False):
    hide: Sequence[str]
    """A list of columns that the user cannot see. `where` can still use them."""


class FilteredRows(_Hide):
    """Allows the rows that meet every condition."""

    where: Mapping[str, FilterValue | Sequence[FilterValue]]
    """The value that each column must have. A list or tuple matches any of its values, and an
    empty one matches no rows."""


class AllRows(_Hide):
    """Allows every row."""

    all_rows: Literal[True]


AccessRule: TypeAlias = FilteredRows | AllRows
"""What one user may read in one table."""


@dataclass(frozen=True)
class Span:
    """A range of string indexes, from `start` up to but not including `end`."""

    start: int
    end: int


@dataclass(frozen=True)
class Diagnostic:
    """An error in a query."""

    code: str
    """A stable identifier, such as `unknown_column`."""
    message: str
    """An explanation for the person who wrote the query."""
    span: Span


@dataclass(frozen=True)
class Column:
    name: str
    type: Literal[ColumnType, "timespan"]
    """A `timespan` is a whole number of microseconds, and a `dynamic` is JSON text."""


@dataclass(frozen=True)
class CompiledQuery:
    sql: str
    params: tuple[bool | int | float | str, ...]
    """The values to bind, in order."""
    columns: list[Column]
    key: Column | None = None
    """The column that identifies the table row behind each result row. The database returns it as one
    more column after `columns`, and the user did not ask for it, so do not show it. Its name can differ
    between queries. It is None if the table has no `key`, and after `summarize`, `distinct`, and `count`."""


@dataclass(frozen=True)
class CompletionItem:
    label: str
    insert_text: str
    """The text to insert, which has quotes if the name needs them."""
    kind: Literal["table", "column", "operator", "function", "aggregate", "keyword"]
    detail: str
    documentation: str


@dataclass(frozen=True)
class Completions:
    replace: Span
    """The text that the chosen item replaces."""
    items: list[CompletionItem]


@dataclass(frozen=True)
class Hover:
    span: Span
    title: str
    documentation: str


class KqlError(Exception):
    """The user's query has errors."""

    def __init__(self, diagnostics: list[Diagnostic]) -> None:
        super().__init__(diagnostics)
        self.diagnostics = diagnostics

    def __str__(self) -> str:
        return "\n".join(d.message for d in self.diagnostics)


class KayCue:
    """Holds the schema. Create one when the application starts, and reuse it.

    Several threads can share this object and the objects that `for_user` returns.
    """

    def __init__(self, *, tables: Mapping[str, TableDefinition]) -> None:
        self._core = Core(_wire.schema(tables))

    def for_user(self, *, tables: Mapping[str, AccessRule], max_rows: int | None = None) -> "UserQueries":
        """Applies one user's access rules. This is cheap enough to call for each request.

        `tables` names the tables that the user can query. Every other table looks as if it does
        not exist. `max_rows` is the most rows that any query can return, and None means no limit.
        """
        access = _wire.access(tables)
        limit = _wire.max_rows(max_rows)
        self._core.call({"method": "checkAccess", "access": access})
        return UserQueries(self._core, access, limit)

    def session_setup(self, dialect: Dialect) -> str:
        """Returns the statement that must run once on each new database connection.

        For SQLite, it does nothing.
        """
        sql: str = self._core.call({"method": "sessionSetup", "dialect": _text(dialect, "dialect")})["sql"]
        return sql


class UserQueries:
    """Translates and analyzes the queries of one user. `KayCue.for_user` creates it."""

    def __init__(self, core: Core, access: list[dict[str, Any]], max_rows: int | None) -> None:
        self._core = core
        self._access = access
        self._max_rows = max_rows

    def _call(self, method: str, **fields: object) -> dict[str, Any]:
        return self._core.call({"method": method, "access": self._access, **fields})

    def compile(self, query: str, dialect: Dialect) -> CompiledQuery:
        """Translates a query. Raises a `KqlError` if the query has errors."""
        query = replace_surrogates(_text(query, "query"))
        dialect_name = _text(dialect, "dialect")
        result = self._call("compile", query=query, dialect=dialect_name, maxRows=self._max_rows)
        if "diagnostics" in result:
            raise KqlError(_diagnostics(query, result["diagnostics"]))
        key = result["key"]
        return CompiledQuery(
            sql=result["sql"],
            params=tuple(int(p["bigInt"]) if isinstance(p, dict) else p for p in result["params"]),
            columns=[Column(c["name"], c["type"]) for c in result["columns"]],
            key=key and Column(key["name"], key["type"]),
        )

    def check(self, query: str) -> list[Diagnostic]:
        """Returns the errors in a query, or an empty list."""
        query = replace_surrogates(_text(query, "query"))
        return _diagnostics(query, self._call("check", query=query)["diagnostics"])

    def complete(self, query: str, offset: int) -> Completions:
        """Suggests what can be typed at a string index."""
        query = replace_surrogates(_text(query, "query"))
        result = self._call("complete", query=query, offset=_offset(query, offset))
        items = [
            CompletionItem(i["label"], i["insertText"], i["kind"], i["detail"], i["documentation"])
            for i in result["items"]
        ]
        return Completions(_span(Positions(query), result["replace"]), items)

    def hover(self, query: str, offset: int) -> Hover | None:
        """Describes the word at a string index."""
        query = replace_surrogates(_text(query, "query"))
        found = self._call("hover", query=query, offset=_offset(query, offset))["hover"]
        if found is None:
            return None
        return Hover(_span(Positions(query), found["span"]), found["title"], found["documentation"])


def _text(value: object, name: str) -> str:
    if not isinstance(value, str):
        raise TypeError(f"The {name} must be a string.")
    return value


def _offset(query: str, offset: object) -> int:
    if isinstance(offset, bool) or not isinstance(offset, int):
        raise TypeError("The offset must be an integer.")
    if offset < 0:
        raise ValueError("The offset must not be negative.")
    return to_utf16(query, offset)


def _span(positions: Positions, span: dict[str, int]) -> Span:
    return Span(positions.index(span["start"]), positions.index(span["end"]))


def _diagnostics(query: str, found: list[dict[str, Any]]) -> list[Diagnostic]:
    positions = Positions(query)
    return [Diagnostic(d["code"], d["message"], _span(positions, d["span"])) for d in found]
