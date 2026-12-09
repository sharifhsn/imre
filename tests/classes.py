"""Compare fixed-class programs with CPython and reject unsafe class shapes."""

import argparse
import ast
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tokenize

sys.path.insert(0, str(Path(__file__).resolve().parent))
from class_data_sources import write_class_data_sources
from comprehensions import check_programs


FIXTURES = Path(__file__).resolve().parent / "fixtures" / "classes"
PROJECT = FIXTURES.parents[2]
CELL = """class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

"""


HOOK = """class Build:
    value: int
    def __init__(self) -> None:
        self.prepare()
    def prepare(self) -> None:
        self.value = 1
"""


SUBCLASS_LAYOUT = """class Base: pass
class A(Base):
    label: str
    def __init__(self) -> None: self.label = "only A"
class B(Base): pass
"""


FORMAT_INIT = '''class Formatted:
    def __init__(self):
        self.path = "{v}".format(v=1)
'''


# These build reference cycles and drop them; reference counting leaks them.
LEAKED_CYCLES = ("cyclic_tree.py", "linked_list.py", "recursive_dataclass.py")


INVALID_OBJECT_BASES = {
    "non_type_object": 'object = 7\nclass Child(object): pass\nprint("done")\n',
    "duplicate_object": 'class Child(object, object): pass\nprint("done")\n',
    "inconsistent_object_mro": 'class Base: pass\nclass Child(object, Base): pass\nprint("done")\n',
}


REJECTED = {
    "further_base_initializer_missing": """
class A:
    x: int

    def __init__(self) -> None:
        self.x = 1


class B:
    y: int

    def __init__(self) -> None:
        self.y = 2


class C(A, B):
    def __init__(self) -> None:
        A.__init__(self)


print(C().x)
""",
    "further_base_without_initializer": """
class A:
    x: int

    def __init__(self) -> None:
        self.x = 1


class B:
    y: int

    def __init__(self) -> None:
        self.y = 2


class C(A, B):
    pass


print(C().x)
""",
    "cooperative_chain_stops_early": """
class Left:
    left: int

    def __init__(self) -> None:
        self.left = 1


class Right:
    right: str

    def __init__(self) -> None:
        self.right = "r"


class Both(Left, Right):
    def __init__(self) -> None:
        super().__init__()


print(Both().right)
""",
    "cooperative_chain_broken": """
class Base:
    def __init__(self) -> None:
        pass


class Left(Base):
    left: int

    def __init__(self) -> None:
        super().__init__()
        self.left = 1


class Right(Base):
    right: int

    def __init__(self) -> None:
        self.right = 2


class Diamond(Left, Right):
    pass


print(Diamond().left)
""",
    "inconsistent_base_order": """
class A:
    x: int

    def __init__(self) -> None:
        self.x = 1


class B:
    y: int

    def __init__(self) -> None:
        self.y = 2


class D(A):
    pass


class C(A, D):
    pass


print(C().x)
""",
    "further_base_initializer_late": """
class A:
    x: int

    def __init__(self) -> None:
        self.x = 1


class B:
    y: int

    def __init__(self) -> None:
        self.y = 2


class C(A, B):
    z: int

    def __init__(self) -> None:
        A.__init__(self)
        self.z = self.x
        B.__init__(self)


print(C().z)
""",
    "further_base_initializer_uses_instance": """
class A:
    x: int

    def __init__(self) -> None:
        self.x = 1


class B:
    y: int

    def __init__(self) -> None:
        self.y = 2
        self.report()

    def report(self) -> None:
        print(self.y)


class C(A, B):
    def __init__(self) -> None:
        A.__init__(self)
        B.__init__(self)

    def report(self) -> None:
        print(self.x, self.y)


C()
""",
    "further_base_field_types_differ": """
class A:
    x: int

    def __init__(self) -> None:
        self.x = 1


class B:
    x: str

    def __init__(self) -> None:
        self.x = "b"


class C(A, B):
    def __init__(self) -> None:
        A.__init__(self)
        B.__init__(self)


print(C().x)
""",
    "union_member_result_layouts": """
class Cat:
    sound: str

    def __init__(self) -> None:
        self.sound = "meow"

    def speak(self) -> str:
        return self.sound

class Robot:
    code: int

    def __init__(self) -> None:
        self.code = 42

    def speak(self) -> int:
        return self.code

def pick(flag: bool):
    if flag:
        return Cat()
    return Robot()

print(pick(True).speak())
""",
    "contextlib_dormant_bad_annotation": "from contextlib import ExitStack\ndef dormant():\n    status: int = True\n",
    "contextlib_wrong_instance": "from contextlib import ExitStack\ndef consume(stack: ExitStack): pass\nconsume(True)\n",
    "early_class_alias_default": "class Message: pass\ndef create(factory=Alias): return factory()\nAlias = Message\n",
    "nested_class_bad_return": "class Outer:\n    class Inner:\n        def label(self) -> str:\n            return 42\n",
    "nested_class_with_invalid_sibling": "class Outer:\n    class Inner: pass\n    x: int\n    x: str\n",
    "nested_class_duplicate_name": "class Outer:\n    class Inner: pass\n    class Inner: pass\n",
    "nested_class_before_invalid_class": "class Outer:\n    class Inner: pass\nclass Bad:\n    x: int\n    x: str\n",
    "nested_class_after_invalid_class": "class Bad:\n    x: int\n    x: str\nclass Outer:\n    class Inner: pass\n",
    **INVALID_OBJECT_BASES,
    "local_shadowed_super_base": "def f(super: int):\n    class Proxy(super): pass\n    return Proxy.__name__\nprint(f(7))\n",
    "shadowed_super_base": "super = 7\nclass Child(super): pass\n",
    "weak_proxy_callback": "import weakref\nclass Target:\n    pass\ndef callback(proxy: Target) -> None:\n    pass\ntarget = Target()\nweakref.proxy(target, callback)\n",
    "constructor_uninitialized_container": "class C:\n    data: dict[int, int]\n    def __init__(self):\n        self.data[0] = 1\n        self.data = {}\n",
    "constructor_uninitialized_index": "class C:\n    data: dict[int, int]\n    key: int\n    def __init__(self):\n        self.data = {}\n        self.data[self.key] = 1\n        self.key = 0\n",
    "inferred_field_reads_itself": FORMAT_INIT.replace("v=1", "v=self.path"),
    "inferred_field_invalid_format_arg": FORMAT_INIT.replace("v=1", "v=[1]"),
    "inferred_field_type_is_shadowed": "class str: pass\n" + FORMAT_INIT,
    "inferred_field_incompatible_store": FORMAT_INIT + "item = Formatted()\nitem.path = False\n",
    "inferred_field_custom_format": (
        "class Other:\n    def format(self) -> int: return 7\n"
        "class C:\n    def __init__(self, other: Other): self.path = other.format()\n"
    ),
    "partially_initialized_self_in_class_data_store": 'class C:\n    shared = [1]\n    n: int\n    def __init__(self):\n        self.shared = expose(self)\n        self.n = 0\ndef expose(v: C) -> list[int]: return [v.n]\nC()\n',
    "class_local_shadows_module_callable": 'def make() -> int: return 1\nclass C:\n    make = [1]\n    wrong = make()\n',
    "read_computed_class_data_before_definition": 'def get() -> list[int]: return Later.items\nvalue = get()\nclass Later:\n    items = [1]\n',
    "class_data_rebinding_changes_type": 'class C:\n    items = [1]\nC.items = "wrong"\n',
    "frozen_inherited_class_data": 'from dataclasses import dataclass\nclass Base:\n    items = [1]\n@dataclass(frozen=True)\nclass Child(Base):\n    n: int\nChild(1).items = [2]\n',
    "sibling_guard_field": SUBCLASS_LAYOUT + "def f(x: Base) -> str:\n    if isinstance(x, (A, B)): return x.label\n    return 'other'\n",
    "reassigned_subclass_field": SUBCLASS_LAYOUT + "def f(x: Base, replacement: Base) -> str:\n    if isinstance(x, A):\n        x = replacement\n        return x.label\n    return 'other'\n",
    "init_popped_pair_does_not_type_unrelated_fields": """class Values:
    def make(self): return {"key": "value"}
    def __init__(self):
        self.data = self.make().copy()
        key, value = self.data.popitem()
        self.unrelated = {"a": 1, "b": (1, 2)}
""",
    "init_hook_value_reads_uninitialized": """class Base:
    value: int
    def __init__(self) -> None:
        self.value = self.make()
    def make(self) -> int:
        return 1
class Child(Base):
    def make(self) -> int:
        return self.value
""",
    "init_hook_skips_field": HOOK + "class Child(Build):\n    def prepare(self) -> None: pass\n",
    "init_hook_reads_before_write": HOOK + "class Child(Build):\n    def prepare(self) -> None: self.value = self.value + 1\n",
    "init_hook_leaks_receiver": HOOK + "def observe(value: Build) -> int: return value.value\nclass Child(Build):\n    def prepare(self) -> None: self.value = observe(self)\n",
    "init_hook_observes_pending_field": HOOK + "class Child(Build):\n    def prepare(self) -> None:\n        print(self.value)\n        super().prepare()\n",
    "init_hook_super_reads_pending_field": HOOK + "    def read(self) -> int: return self.value\nclass Child(Build):\n    def prepare(self) -> None: self.value = super().read()\n",
    "read_class_tuple_before_definition": 'def get() -> tuple[str]:\n    return Later.words\nvalue = get()\nclass Later:\n    words = ("late",)\n',
    "instance_shadows_class_string": 'class C:\n    label = "fixed"\n    def __init__(self, value: str) -> None:\n        self.label = value\nC("instance")\n',
    "incompatible_subclass_class_string": 'class C:\n    label = "first"\nclass D(C):\n    label = 2\n',
    "inherited_name_in_class_expression": 'class C:\n    words = ("a",)\nclass D(C):\n    longer = words + ("b",)\n',
    "copy_hook_wrong_arity": 'import copy\nclass C:\n    def __copy__(self, extra: int) -> int: return extra\ncopy.copy(C())\n',
    "overridden_static_binding": "import hashlib\nclass Base:\n    make = staticmethod(hashlib.sha256)\nclass Child(Base):\n    def make(self, x: int) -> int:\n        return x\n",
    "literal_unknown_value": 'from typing import Literal\ndef f(s: Literal["a", "b"]) -> str:\n    return s\nf("c")\n',
    "literal_unproven_string": 'from typing import Literal\ndef f(s: str) -> Literal["a"]:\n    return s\n',
    "literal_wider_domain": 'from typing import Literal\ndef f(s: Literal["a", "b"]) -> Literal["a"]:\n    return s\n',
    "literal_invalid_default": 'from typing import Literal\ndef f(s: Literal["a"] = "b") -> str:\n    return s\n',
    "literal_mutable_alias": 'from typing import Literal\na: list[Literal["a"]] = ["a"]\nb: list[str] = a\nb.append("b")\n',
    "literal_non_string": 'from typing import Literal\nx: Literal["a", 7] = "a"\n',
    "literal_invalidated_guard": 'from typing import Literal\ndef f(s: str) -> Literal["a"]:\n    if s == "a":\n        s = input()\n        return s\n    return "a"\n',
    "direct_base_misnamed_receiver": CELL + "class Child(Cell):\n    def __init__(other, self: Cell) -> None:\n        Cell.__init__(self, 1)\n",
    "forwarded_initializer_pack_escapes": CELL + "class Child(Cell):\n    def __init__(self, *args, **kw):\n        super().__init__(*args, **kw)\n        self.value = len(args)\n",
    "forwarded_initializer_shadows_super": CELL + "class Child(Cell):\n    def __init__(self, *super, **kw):\n        super().__init__(*super, **kw)  # ty: ignore[call-non-callable]\n",
    "direct_base_wrong_receiver": CELL + "class Child(Cell):\n    def __init__(self, other: Cell) -> None:\n        Cell.__init__(other, 1)\n",
    "direct_base_shadowed_parameter": CELL + "class Child(Cell):\n    def __init__(self, Cell: int) -> None:\n        Cell.__init__(self, 1)\n",
    "direct_base_bad_argument": CELL + "class Child(Cell):\n    def __init__(self) -> None:\n        Cell.__init__(self, wrong=1)\n",
    "root_super_wrong_arity": CELL.replace("self.value = value", "super().__init__(value)\n        self.value = value"),
    "init_alias_partial_self": CELL.replace("self.value = value", "alias = self\n        self.value = value"),
    "init_rebind_self": CELL.replace("self.value = value", "self = self\n        self.value = value"),
    "init_assert_unset_field": CELL.replace("self.value = value", "assert self.value\n        self.value = value"),
    "init_eager_message_escape": CELL.replace("self.value = value", "assert value, self\n        self.value = value"),
    "wrong_field_type": CELL + 'value = Cell(1)\nvalue.value = "wrong"\n',
    "wrong_alias_type": CELL + "value = Cell(1)\nalias = value\nalias.value = True\n",
    "ignored_field_type": CELL + 'value = Cell(1)\nvalue.value = "wrong"  # type: ignore\n',
    "wrong_constructor_type": CELL + 'Cell("wrong")\n',
    "wrong_constructor_arity": CELL + "Cell()\n",
    "wrong_method_type": CELL + 'value = Cell(1)\nvalue.add("wrong")\n',
    "wrong_method_arity": CELL + "value = Cell(1)\nvalue.add()\n",
    "indirect_constructor_unknown_keyword": CELL + """    def copy(self, fields: dict[str, int]):
        return type(self)(**fields)
Cell(1).copy({"unknown": 2})
""",
    "explicit_initializer_call": CELL + "value = Cell(1)\nvalue.__init__(2)\n",
    "wrong_method_return": CELL.replace("return self.value", 'return "wrong"'),
    "wrong_self_name": CELL.replace("def __init__(self,", "def __init__(other,").replace("self.value = value", "other.value = value"),
    "wrong_self_annotation": CELL.replace("def __init__(self,", "def __init__(self: int,"),
    "missing_self": CELL.replace("def add(self, amount: int)", "def add(amount: int)"),
    "method_expression_default": CELL.replace("amount: int)", "amount: int = 1 + 1)"),
    "method_unknown_keyword": CELL + "Cell(1).add(unknown=2)\n",
    "dynamic_attribute": CELL + "value = Cell(1)\nvalue.extra = 2\n",
    "dynamic_lookup": CELL + 'print(getattr(Cell(1), "value"))\n',
    "instance_dictionary": CELL + "print(Cell(1).__dict__)\n",
    "field_default": CELL.replace("    value: int\n", "    value: int = 0\n", 1),
    "duplicate_field": CELL.replace("    value: int\n", "    value: int\n    value: int\n", 1),
    "field_method_collision": CELL.replace("def add(", "def value("),
    "missing_initializer": "class Cell:\n    value: int\n",
    "missing_field": CELL.replace("self.value = value", "pass"),
    "duplicate_initialization": CELL.replace("self.value = value", "self.value = value\n        self.value = value"),
    "undeclared_initialization": CELL.replace("self.value = value", "self.other = value"),
    "constructor_self_read": CELL.replace("self.value = value", "self.value = self.add(value)"),
    "constructor_self_escape": CELL.replace("self.value = value", "self.value = escape(self)")
        + "def escape(value: Cell) -> int:\n    return 0\n",
    "constructor_control_flow": CELL.replace("self.value = value", "if value > 0:\n            self.value = value\n        else:\n            self.value = 0"),
    "constructor_ellipsis_call": CELL.replace("self.value = value", "...()\n        self.value = value"),
    "constructor_side_effect": CELL.replace("self.value = value", "print(value)\n        self.value = value"),
    "constructor_return": CELL.replace("self.value = value", "self.value = value\n        return"),
    "inheritance": CELL + "class Child(Cell):\n    def __init__(self, value: int) -> None:\n        self.value = value\n",
    "metaclass": CELL.replace("class Cell:", "class Cell(metaclass=type):"),
    "unrelated_abc_meta": "class ABCMeta: pass\nclass C(metaclass=ABCMeta): pass\n",
    "abc_meta_late_import": "class C(metaclass=ABCMeta): pass\nfrom abc import ABCMeta\n",
    "abc_meta_dataclass_generated": "import abc\nfrom dataclasses import dataclass\nclass A(metaclass=abc.ABCMeta):\n    @abc.abstractmethod\n    def __init__(self): pass\n@dataclass\nclass B(A):\n    n: int\n",
    "abc_meta_eager_default": "import abc\ndef init() -> int: return 42\nclass A(metaclass=abc.ABCMeta):\n    @abc.abstractmethod\n    def f(self, *, n: int = init()): pass\n",
    "abc_meta_registry_collision": "import abc\nclass Parent: _abc_impl = 42\nclass B(Parent, metaclass=abc.ABCMeta): pass\n",
    "strenum_keeps_its_type_at_a_str_parameter": (
        'from enum import StrEnum\nclass Token(StrEnum):\n    KEY = "value"\n'
        "def is_plain(value: str) -> bool:\n    return type(value) is str\n"
        "print(is_plain(Token.KEY))\n"
    ),
    "abc_meta_enum_conflict": "import abc\nfrom enum import Enum\nclass C(Enum, metaclass=abc.ABCMeta): pass\n",
    "magic_method": CELL + '    def __bytes__(self) -> bytes:\n        return b"Cell"\n',
    "str_extra_parameter": CELL + '    def __str__(self, detail: bool = False) -> str:\n        return "Cell"\n',
    "str_static_method": CELL + '    @staticmethod\n    def __str__() -> str:\n        return "Cell"\n',
    "str_wrong_result": CELL + '    def __str__(self) -> int:\n        return self.value\n',
    "str_wrong_body": CELL + '    def __str__(self):\n        return self.value\n',
    "private_mangling": CELL.replace("value", "__value"),
    "class_surrogate_docstring": CELL.replace("class Cell:\n", 'class Cell:\n    "\\ud800"\n'),
    "classmethod": CELL.replace("    def add(", "    @classmethod\n    def add("),
    "property": CELL.replace("    def add(", "    @property\n    def add("),
    "read_only_assignment": "class C:\n    @property\n    def value(self) -> int: return 1\nC().value = 2\n",
    "orphan_setter": "class C:\n    @value.setter\n    def value(self, n: int) -> None: pass\n",
    "property_setter_arity": "class C:\n    def get(self) -> int: return 1\n    def put(self) -> None: pass\n    value = property(get, put)\n",
    "unused_dynamic_method": CELL.replace("return self.value", 'if False:\n            eval("1")\n        return self.value'),
    "same_shape_different_nominal_type": CELL
        + CELL.replace("Cell", "Other")
        + "def consume(value: Cell) -> int:\n    return value.value\nconsume(Other(1))\n",
}


# Refusals of the straight-line `__init__` rules, which --strict keeps. Without it
# fixtures/classes/initializer_shapes.py runs the same shapes against CPython.
STRICT_INITIALIZERS = {
    "constructor_return",
    "constructor_self_escape",
    "constructor_self_read",
    "constructor_side_effect",
    "constructor_uninitialized_container",
    "constructor_uninitialized_index",
    "duplicate_initialization",
    "inferred_field_reads_itself",
    "init_alias_partial_self",
    "init_assert_unset_field",
    "init_rebind_self",
    "missing_field",
    "partially_initialized_self_in_class_data_store",
    "undeclared_initialization",
    "unused_imported_bad_class",
}

# `getattr` by a constant name on a temporary of a fixed class reads the field.
# --strict keeps the refusal.
STRICT_LOOKUPS = {"dynamic_lookup"}

CHECKED = {
    "missing_method_annotation": CELL.replace("amount: int", "amount"),
    "untyped_constructor": CELL.replace("def __init__(self, value: int)", "def __init__(self, value)"),
    "staticmethod": CELL.replace("    def add(", "    @staticmethod\n    def add("),
    "recursive_method": CELL.replace("return self.value", "return self.add(amount)"),
    "mutual_method_recursion": CELL.replace("return self.value", "return self.other(amount)")
        + "    def other(self, amount: int) -> int:\n        return self.add(amount)\n",
    "constructor_factory_recursion": CELL.replace("self.value = value", "self.value = construct_value(value)")
        + "def construct_value(value: int) -> int:\n    return Cell(value).value\n",
    "recursive_str": CELL + '    def __str__(self) -> str:\n        return str(self)\n',
    # Fields may refer back to their own class; such cycles are never released.
    "direct_field_cycle": 'class Node:\n    next: "Node"\n    def __init__(self, next: "Node") -> None:\n        self.next = next\n',
    "mutual_field_cycle": 'class Left:\n    right: "Right"\n    def __init__(self, right: "Right") -> None:\n        self.right = right\n\nclass Right:\n    left: Left\n    def __init__(self, left: Left) -> None:\n        self.left = left\n',
}

IMPORTED_REJECTIONS = {
    "contextlib_imported_bad_annotation": {
        "main.py": "from contextlib import ExitStack\nimport model\n",
        "model.py": "status: int = True\n",
    },
    "imported_nominal_mismatch": {
        "main.py": "from first import Cell as First\nfrom second import Cell as Second\ndef consume(value: First) -> int:\n    return value.value\nconsume(Second(1))\n",
        "first.py": CELL,
        "second.py": CELL,
    },
    "imported_wrong_field": {
        "main.py": 'from model import Cell\nvalue = Cell(1)\nvalue.value = "wrong"\n',
        "model.py": CELL,
    },
    "unused_imported_bad_class": {
        "main.py": "import model\nprint(1)\n",
        "model.py": CELL.replace("self.value = value", "self.value = escape(self)")
            + "def escape(value: Cell) -> int:\n    return 0\n",
    },
}


def verify_upstream_definitions() -> None:
    def definitions(path: Path, names: set[str]) -> dict[str, str]:
        source = path.read_text()
        lines = source.splitlines(keepends=True)
        tree = ast.parse(source)
        nodes = [(node.name, node) for node in ast.walk(tree)
                 if isinstance(node, (ast.ClassDef, ast.FunctionDef))]
        nodes.extend((f"{cls.name}.{method.name}", method)
                     for cls in tree.body if isinstance(cls, ast.ClassDef)
                     for method in cls.body if isinstance(method, ast.FunctionDef))
        # A surrounding function indents Python code but must preserve multiline string contents.
        literal_lines = set()
        for token in tokenize.generate_tokens(io.StringIO(source).readline):
            if tokenize.tok_name[token.type] in {"STRING", "FSTRING_MIDDLE"}:
                literal_lines.update(range(token.start[0] + 1, token.end[0] + 1))

        result = {}
        for name, node in nodes:
            if name in names:
                start = min([node.lineno, *(d.lineno for d in node.decorator_list)])
                indent = " " * node.col_offset
                result[name] = "".join(
                    lines[i - 1] if i in literal_lines else lines[i - 1].removeprefix(indent)
                    for i in range(start, node.end_lineno + 1)
                )
        return result

    reporter = PROJECT / "examples" / "conformance_report"
    checks = [
        (reporter / "upstream/conformance.py", reporter / "model.py",
         {"Source", "Classification", "Change", "compute_stats", "change", "diagnostics_by_source",
          "classify", "key", "diagnostics_are_equivalent", "group_diagnostics_by_key", "collect_file_stats",
          "TyDiagnostic.__str__", "TyDiagnostic.severity_for_display", "Statistics"}),
        (reporter / "upstream/conformance.py", reporter / "parse.py", {"collect_expected_diagnostics"}),
        (reporter / "upstream/conformance.py", reporter / "render.py",
         {"collect_diagnostic_entries", "render_file_stats_table", "render_test_cases", "render_html_diff_row", "render_diff_row",
          "diff_format", "render_summary"}),
        (PROJECT / "examples/python_catalog/upstream/fetch-download-metadata.py",
         FIXTURES / "uv_variant.py", {"Variant", "variant_sort_key"}),
    ]
    for upstream, actual, names in checks:
        expected = definitions(upstream, names)
        assert expected.keys() == names
        assert definitions(actual, names) == expected, actual


def run(command: list[str], cwd: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        command,
        cwd=cwd,
        input="",
        text=True,
        capture_output=True,
        timeout=60,
        env={**os.environ, "ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1"},
    )


def write_files(root: Path, files: dict[str, str]) -> None:
    for name, source in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source, encoding="utf-8")


def require_success(result: subprocess.CompletedProcess[str]) -> None:
    assert result.returncode == 0 and not result.stderr, (result.args, result.stdout, result.stderr)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--runtime", required=True, type=Path)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--lto-linker", type=Path)
    parser.add_argument("--target")
    parser.add_argument("--opt-levels", nargs="+", choices=["0", "1", "2", "3"], default=["0", "3"])
    parser.add_argument("--sanitize", action="store_true")
    args = parser.parse_args()
    build_flags = ["--quiet"]
    if args.lto_linker is not None:
        build_flags += ["--lto-linker", str(args.lto_linker.absolute())]
    if args.target is not None:
        build_flags += ["--target", args.target]
    compiler = str(args.compiler.resolve())
    runtime = str(args.runtime.resolve())
    python = str(Path(args.python).resolve()) if "/" in args.python else args.python
    clang = str(Path(args.clang).resolve()) if "/" in args.clang else args.clang
    checks = 0
    with tempfile.TemporaryDirectory(prefix="imre-classes-") as directory:
        temporary = Path(directory)
        project = temporary / "project"
        shutil.copytree(FIXTURES, project, ignore=shutil.ignore_patterns("__pycache__"))
        verify_upstream_definitions()
        class_sources = write_class_data_sources(project, PROJECT / "benchmarks/cpython_stdlib/full")
        runtime_type_errors = ("inherited_copy_reduction.py", "copy_custom_getstate.py", "abc_meta_with_keywords.py")
        for relative in ["ownership.py", "record_reuse.py", "record_reuse_list.py", "imported/main.py", "string_literals.py", "constant_strings.py", "reassigned_class_string.py", "class_namespace.py", "factory_identity.py", "factory_default.py", "mutable_class_tuple.py", "nested_class_body.py", "class_data_setup.py", "class_scope_default.py", "string_enum_members.py", "string_enum_storage.py", "ordinary_enums.py", "enum_exhaustion.py", "conditional_lists.py", "conditional_methods/main.py", "uv_variant.py", "fixed_lineage.py", "class_ids.py", "class_id_mixins.py", "class_unions.py", "class_union_values.py", "class_union_stores.py", "class_union_nested_tests.py", "class_union_mixin_tests.py", "class_union_reprs.py", "class_union_equality.py", "multiple_storage_bases.py", "cooperative_super.py", "slot_subclasses.py", "dict_property.py", "type_checking_typed_dict.py", "class_attribute.py", "ordinary_init.py", "unbound_fields.py", "unbound_field_receivers.py", "initializer_shapes.py", *LEAKED_CYCLES, "object_base.py", "super_subclass.py", "local_super_subclass.py", "published_local_class.py", "instance_layout.py", "subclass_guard_fields.py", "property_setters.py", "initializer_hook.py", "constructor_fields.py", "constructor_locals.py", "direct_base_initializer.py", "weak_proxy.py", "shallow_copy_protocol.py", "implicit_copy.py", "plain_shallow_copy.py", *runtime_type_errors, "abstract_context_manager.py", "contextlib_exitstack.py", "abc_metaclass.py", "mapping_abc.py", "mapping_alias.py", "mapping_class_values.py", "collections_storage_bases.py", "local_collections_storage.py", "nested_class_with_type_params.py", "generic_parameter_tuple.py", *class_sources]:
            if args.sanitize and relative in LEAKED_CYCLES:
                # LeakSanitizer reports the cycles these programs deliberately abandon.
                continue
            source = project / relative
            reference = run([python, "-E", str(source)], temporary)
            if relative in runtime_type_errors:
                assert reference.returncode == 1 and not reference.stdout, reference
                assert reference.stderr and reference.stderr.splitlines()[-1].startswith("TypeError:"), reference
            else:
                require_success(reference)
            require_success(run([compiler, "check", str(source)], temporary))
            for level in args.opt_levels:
                executable = temporary / f"{source.parent.name}-{source.stem}-O{level}"
                command = [compiler, "build", str(source), "-o", str(executable),
                           "--runtime", runtime, "--clang", clang, "--opt-level", level]
                command += build_flags
                if args.sanitize:
                    command.append("--sanitize")
                modes = (False, True) if relative == "weak_proxy.py" or relative in runtime_type_errors else (relative == "implicit_copy.py",)
                for reachable in modes:
                    require_success(run(command + (["--reachable-only"] if reachable else []), temporary))
                    actual = run([str(executable)], temporary)
                    if reference.returncode:
                        assert actual.returncode == reference.returncode, (relative, level, reachable, actual)
                        assert actual.stderr.splitlines()[-1:] == reference.stderr.splitlines()[-1:], (actual, reference)
                    else:
                        require_success(actual)
                    assert actual.stdout == reference.stdout, (relative, level, reachable, actual.stdout, reference.stdout)
                    checks += 1
                executable.unlink()

        checks += check_programs(compiler, temporary, CHECKED)
        rejected = {name: {"main.py": source} for name, source in REJECTED.items()}
        rejected.update(IMPORTED_REJECTIONS)
        for name, files in rejected.items():
            case = temporary / name
            write_files(case, files)
            # Without --strict these initializers compile; a read of an unbound field raises.
            strict = ["--strict"] if name in STRICT_INITIALIZERS | STRICT_LOOKUPS else []
            result = run([compiler, "check", *strict, str(case / "main.py")], temporary)
            assert result.returncode > 0 and result.stderr, (name, result.stdout, result.stderr)
            assert "panicked" not in result.stderr and "AddressSanitizer" not in result.stderr, (name, result.stderr)
            if name in INVALID_OBJECT_BASES:
                reference = run([python, "-I", str(case / "main.py")], temporary)
                assert reference.returncode and not reference.stdout and "TypeError:" in reference.stderr, name
                reachable = run([compiler, "check", str(case / "main.py"), "--reachable-only"], temporary)
                for rejection in (result, reachable):
                    assert rejection.returncode and "the base must be a known fixed-layout class" in rejection.stderr, (name, rejection.stderr)
            checks += 1
    print(f"Passed {checks} class checks ({len(REJECTED) + len(IMPORTED_REJECTIONS)} rejections; optimization levels {args.opt_levels}; ASan={args.sanitize})")


if __name__ == "__main__":
    main()
