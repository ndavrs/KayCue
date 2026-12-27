"""Runs the cases that every language wrapper shares through this package's public API.

Each case is a message to the core and its response, as described in PROTOCOL.md.
"""

import json
from dataclasses import asdict
from pathlib import Path
from typing import Any

import pytest

from kaycue import KayCue, KayCueConfigError, KqlError

path = Path(__file__).resolve().parents[3] / "crates" / "kaycue-wasm" / "cases.json"
file = json.loads(path.read_text(encoding="utf-8"))


def to_schema(tables: Any) -> KayCue:
    def to_table(name: str, columns: Any, **options: Any) -> Any:
        return name, {"columns": to_columns(columns), **options}

    return KayCue(tables=dict(to_table(**t) for t in tables))


def to_columns(columns: Any) -> Any:
    def to_options(options: Any) -> Any:
        return {key: dict(value) if key == "paths" else value for key, value in options.items()}

    return {name: {"type": kind, **to_options(options[0])} if options else kind for name, kind, *options in columns}


def to_value(value: Any) -> Any:
    [(kind, content)] = value.items()
    # JSON does not say whether a whole number such as 42 is a float.
    return {"bigInt": int, "number": float}.get(kind, type(content))(content)


def to_test(test: Any) -> Any:
    [(kind, content)] = test.items()
    if kind == "in":
        return [to_value(value) for value in content]
    assert kind == "equals"
    return to_value(content)


def to_rule(rule: Any) -> Any:
    if rule["rows"] == "all":
        return {"all_rows": True, "hide": rule["hide"]}
    return {"where": {f["column"]: to_test(f["test"]) for f in rule["rows"]["where"]}, "hide": rule["hide"]}


shared = to_schema(file["tables"])


def send(request: Any) -> Any:
    method = request["method"]
    if method == "setSchema":
        to_schema(request["tables"])
        return {}
    if method == "sessionSetup":
        return {"sql": shared.session_setup(request["dialect"])}
    access = {rule["table"]: to_rule(rule) for rule in request["access"]}
    user = shared.for_user(tables=access, max_rows=request.get("maxRows"))
    if method == "checkAccess":
        return {}
    if method == "compile":
        try:
            out = asdict(user.compile(request["query"], request["dialect"]))
        except KqlError as error:
            return {"diagnostics": [asdict(d) for d in error.diagnostics]}
        out["params"] = [{"bigInt": str(p)} if type(p) is int else p for p in out["params"]]
        return out
    if method == "check":
        return {"diagnostics": [asdict(d) for d in user.check(request["query"])]}
    if method == "complete":
        completions = asdict(user.complete(request["query"], request["offset"]))
        for item in completions["items"]:
            item["insertText"] = item.pop("insert_text")
        return completions
    if method == "hover":
        hover = user.hover(request["query"], request["offset"])
        return {"hover": hover and asdict(hover)}
    raise NotImplementedError(f"This test does not support the method '{method}'.")


def in_code_points(request: Any, response: Any) -> Any:
    """Converts the positions, which the file gives in UTF-16 units, without using the package."""
    if "query" not in request:
        return request, response
    units = request["query"].encode("utf-16-le")

    def convert(value: Any, key: str = "") -> Any:
        if isinstance(value, dict):
            return {k: convert(v, k) for k, v in value.items()}
        if isinstance(value, list):
            return [convert(v) for v in value]
        if key in ("start", "end", "offset"):
            return len(units[: value * 2].decode("utf-16-le", "ignore"))
        return value

    return convert(request), convert(response)


@pytest.mark.parametrize("case", file["cases"], ids=lambda case: case["name"])
def test_case(case: Any) -> None:
    request, response = in_code_points(case["request"], case["response"])
    if "configError" in response:
        with pytest.raises(KayCueConfigError):
            send(request)
    else:
        # The text also shows differences between 1, 1.0, and True, which Python considers equal.
        assert json.dumps(send(request), sort_keys=True) == json.dumps(response, sort_keys=True)
