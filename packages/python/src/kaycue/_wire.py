"""Checks the application's options and converts them to messages for the core.

The results share nothing with the options, so a later change to the options has no effect.
"""

import math
from collections.abc import Mapping
from typing import Any

from ._core import KayCueConfigError


def _mapping(value: object, what: str) -> dict[str, Any]:
    """Copies a mapping whose keys are strings."""
    if not isinstance(value, Mapping):
        raise KayCueConfigError(f"{what} must be a dict, but it is a value of type {type(value).__name__}.")
    copy = dict(value.items())
    for key in copy:
        if not isinstance(key, str):
            # JSON would silently turn a key such as 1 or None into text.
            raise KayCueConfigError(f"{what} has a key of type {type(key).__name__}. Use only strings.")
    return copy


def _options(value: object, allowed: list[str], what: str) -> dict[str, Any]:
    """Rejects misspelled options. Ignoring them would be dangerous, because `{"wehre": ...}`
    would silently remove a row filter.
    """
    options = _mapping(value, what)
    for key in options:
        if key not in allowed:
            raise KayCueConfigError(f"{what} has the unknown option '{key}'. Use {', '.join(allowed)}.")
    return options


def _names(value: object, what: str) -> list[str]:
    # A string is also a sequence of strings, so this accepts only a list or a tuple.
    if not isinstance(value, (list, tuple)) or not all(isinstance(name, str) for name in value):
        raise KayCueConfigError(f"{what} must be a list of strings.")
    return list(value)


def _value(value: object, what: str) -> dict[str, Any]:
    # This must come before int, because True and False are also integers in Python.
    if isinstance(value, bool):
        return {"bool": value}
    if isinstance(value, str):
        return {"string": value}
    if isinstance(value, int):
        if not -(2**63) <= value < 2**63:
            raise KayCueConfigError(f"{what} is too large for a 64-bit integer.")
        return {"bigInt": str(int(value))}
    if isinstance(value, float) and math.isfinite(value):
        return {"number": float(value)}
    # This includes None, which often means that a user has no tenant.
    kind = "not a finite number" if isinstance(value, float) else f"a value of type {type(value).__name__}"
    raise KayCueConfigError(f"{what} must be a bool, int, finite float, or str, but it is {kind}.")


def access(tables: object) -> list[dict[str, Any]]:
    return [_rule(table, rule) for table, rule in _mapping(tables, "'tables'").items()]


def _rule(table: str, value: object) -> dict[str, Any]:
    what = f"The access rule for '{table}'"
    rule = _options(value, ["where", "all_rows", "hide"], what)
    hide = _names(rule.get("hide", []), f"{what}: 'hide'")
    if "where" not in rule and rule.get("all_rows") is True:
        return {"table": table, "rows": "all", "hide": hide}
    if "where" not in rule or "all_rows" in rule:
        raise KayCueConfigError(f"{what} needs either 'where' or 'all_rows': True.")
    where = _mapping(rule["where"], f"{what}: 'where'")
    if not where:
        raise KayCueConfigError(f"{what}: 'where' needs at least one column.")
    filters = [{"column": column, "test": _test(test, f"{what}: '{column}'")} for column, test in where.items()]
    return {"table": table, "rows": {"where": filters}, "hide": hide}


def _test(value: object, what: str) -> dict[str, Any]:
    if isinstance(value, (list, tuple)):
        return {"in": [_value(item, what) for item in value]}
    return {"equals": _value(value, what)}


def schema(tables: object) -> list[dict[str, Any]]:
    return [_table(name, table) for name, table in _mapping(tables, "'tables'").items()]


def _table(name: str, value: object) -> dict[str, Any]:
    what = f"The table '{name}'"
    table = _options(value, ["source", "columns", "key"], what)
    if "columns" not in table:
        raise KayCueConfigError(f"{what} needs 'columns'.")
    columns = _mapping(table["columns"], f"{what}: 'columns'")
    source = table.get("source", name)
    parts = [source] if isinstance(source, str) else _names(source, f"{what}: 'source'")
    wire = {"name": name, "source": parts, "columns": [_column(c, v, what) for c, v in columns.items()]}
    if "key" in table:
        if not isinstance(table["key"], str):
            raise KayCueConfigError(f"{what}: 'key' must be the name of a column.")
        wire["key"] = table["key"]
    return wire


def _column(name: str, value: object, table: str) -> list[Any]:
    """A column is the name of its type, or a dict that can also have a unit, a storage, a
    source, and known paths.
    """
    if isinstance(value, str):
        return [name, value]
    what = f"{table}: The column '{name}'"
    if not isinstance(value, Mapping):
        raise KayCueConfigError(f"{what} must be a str or a dict, but it is a value of type {type(value).__name__}.")
    column = _options(value, ["type", "unit", "storage", "source", "paths"], what)
    kind = column.pop("type", None)
    if not isinstance(kind, str):
        raise KayCueConfigError(f"{what} needs a 'type', which must be a str.")
    if "paths" in column:
        paths = _mapping(column["paths"], f"{what}: 'paths'")
        _names(list(paths.values()), f"{what}: The types of 'paths'")
        column["paths"] = [[path, path_type] for path, path_type in paths.items()]
    for option, content in column.items():
        if option != "paths" and not isinstance(content, str):
            raise KayCueConfigError(f"{what}: '{option}' must be a str.")
    return [name, kind, column] if column else [name, kind]


def max_rows(value: object) -> int | None:
    if value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, int) or not 0 <= value <= 0xFFFFFFFF:
        raise KayCueConfigError("'max_rows' must be a non-negative integer of at most 32 bits, or None.")
    return int(value)
