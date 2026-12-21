"""The type stub's docstrings must match the compiled module's.

Editors (Pylance, PyCharm, Jedi) read `cgg/_cgg.pyi` for hover help, not
the compiled module, while `help()` and `__doc__` read the compiled
module, whose docstrings come from the PyO3 `///` comments in
`crates/cgg-py/src/lib.rs`. Two copies of one text drift unless something
compares them, so this test does: every public class, function, method
and property in the stub carries a docstring equal to the runtime one,
and every public runtime object has a docstring and a stub entry.

To fix a failure, change the Rust doc comment, rebuild, and copy its
text into the stub.
"""

from __future__ import annotations

import ast
import inspect
from pathlib import Path

import pytest
from cgg import _cgg

STUB = Path(__file__).resolve().parents[1] / "python" / "cgg" / "_cgg.pyi"


def _public(name: str) -> bool:
    return not name.startswith("_")


def _stub_docs() -> dict[str, str | None]:
    """Docstring per public stub def, keyed `name` or `Class.member`.

    `ast.get_docstring` cleans with `inspect.cleandoc`, the same cleaning
    the runtime side gets below.
    """
    tree = ast.parse(STUB.read_text(encoding="utf-8"))
    out: dict[str, str | None] = {}
    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.ClassDef)) and _public(node.name):
            out[node.name] = ast.get_docstring(node)
        if isinstance(node, ast.ClassDef) and _public(node.name):
            for sub in node.body:
                if isinstance(sub, ast.FunctionDef) and _public(sub.name):
                    out[f"{node.name}.{sub.name}"] = ast.get_docstring(sub)
    return out


def _runtime_docs() -> dict[str, str | None]:
    """Docstring per public runtime class, function, method and property.

    Members are read with `vars()`, never `getattr`, so a property yields
    its descriptor's docstring rather than being called, and inherited
    members (`Exception`'s, `object`'s) are left out.
    """
    out: dict[str, str | None] = {}
    for name, obj in vars(_cgg).items():
        if not _public(name) or not (inspect.isclass(obj) or callable(obj)):
            continue
        out[name] = obj.__doc__
        if inspect.isclass(obj):
            for member, value in vars(obj).items():
                if _public(member):
                    out[f"{name}.{member}"] = getattr(value, "__doc__", None)
    return out


STUB_DOCS = _stub_docs()
RUNTIME_DOCS = _runtime_docs()


def test_the_stub_parsed_into_something():
    # Non-vacuity: a broken path or parse would make every test below pass.
    assert "analyze" in STUB_DOCS
    assert "Graph.to_mermaid" in STUB_DOCS
    assert "Callable.qualified_name" in STUB_DOCS


@pytest.mark.parametrize("key", sorted(STUB_DOCS))
def test_stub_docstring_matches_runtime(key: str):
    stub = STUB_DOCS[key]
    assert stub, f"{key} has no docstring in _cgg.pyi"
    assert key in RUNTIME_DOCS, f"{key} is in _cgg.pyi but not in the compiled module"
    runtime = RUNTIME_DOCS[key]
    assert runtime, f"{key} has no runtime __doc__ (add a /// comment in cgg-py)"
    assert stub == inspect.cleandoc(runtime), (
        f"{key}: the _cgg.pyi docstring differs from the Rust doc comment"
    )


@pytest.mark.parametrize("key", sorted(RUNTIME_DOCS))
def test_every_runtime_object_is_documented_in_the_stub(key: str):
    assert RUNTIME_DOCS[key], (
        f"{key} has no runtime __doc__ (add a /// comment in cgg-py)"
    )
    assert key in STUB_DOCS, (
        f"{key} is in the compiled module but missing from _cgg.pyi"
    )
