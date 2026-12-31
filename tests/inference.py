"""Compare closed-program signature inference and its exact-type boundaries."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from assignments import main

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "inference"

REJECTED = {
    "mixed_list_bucket": 'd = {}\nd["x"] = []\nd["x"].append("first")\nalias = d["x"]\nalias.append(9)\n',
    "optional_mixed_loop": 'def f():\n    i = None\n    for i, x in enumerate(["one"]): pass\n    for j, i in enumerate(["one"]): pass\n    print(i)\nf()\n',
    "mixed_intersection": 'KNOWN = {"a"}\ndef matches(rows) -> list[str]:\n    words = set()\n    for row in rows:\n        fields = row.split()\n        if fields:\n            words.add(fields[-1])\n    alias = words\n    alias.add(9)\n    return sorted(words & KNOWN)\nprint(matches(["a"]))\n',
    "conflicting_returns": 'def choose(flag: bool):\n    if flag:\n        return 1\n    return "one"\nchoose(True)\n',
    "mixed_appends": 'items = []\nitems.append("one")\nitems.append(2)\n',
    "conflicting_row_writes": (
        "def row(text):\n    return text.split()\n"
        "def collect(text):\n    rows = []\n    rows.append(row(text))\n"
        '    rows.append([1])\ncollect("a b")\n'
    ),
    "annotated_extend": (
        "def collect(text):\n    fields: list[int] = []\n"
        '    fields.extend(text.partition(":"))\ncollect("a:b")\n'
    ),
    "typed_empty_caller": (
        "def count(items):\n    return len(items)\n"
        'numbers: list[int] = []\ncount(numbers)\ncount(["one"])\n'
    ),
    "live_loop_rebind": 'def f(xs: list[str]) -> None:\n    x = 1\n    for x in xs:\n        print(x)\n    print(x)\nf([])\n',
    "annotated_loop_rebind": 'def f(xs: list[str]) -> None:\n    x: int = 1\n    for x in xs:\n        print(x)\nf([])\n',
    "finally_loop_rebind": 'def f(xs: list[str]) -> None:\n    x = 1\n    try:\n        for x in xs:\n            print(x)\n    finally:\n        print(x)\nf([])\n',
    "captured_loop_rebind": 'def f() -> None:\n    x = 1\n    it = (str(x) + "!" for i in range(3))\n    for x in it:\n        print(x)\nf()\n',
    "dead_mixed_append": 'items = []\nitems.append(1)\nif False:\n    items.append("one")\n',
    "aliased_append": 'items = []\nalias = items\nitems.append("one")\nalias.append(2)\n',
    "inferred_dict_alias": 'd = {}\nalias = d\nd["x"] = 1\nalias["y"] = "two"\n',
    "inferred_dict_mixed_keys": 'd = dict()\nd["x"] = 1\nd[0] = 2\n',
    "inferred_dict_mixed_set": 'd = dict()\nd[1] = set()\nd[1].add("a")\nd[1].add(3)\n',
    "unused_parameter": "def unused(value) -> None:\n    pass\n",
    "unused_parameter_body_constraint": "def unused(value):\n    return value + 1\n",
    "unused_keyword_parameter": "def unused(*, value):\n    return 1\n",
    "conflicting_scalar_calls": 'def identity(value):\n    return value\nidentity(1)\nidentity("one")\n',
    "conflicting_unused_parameter": 'def ignore(value):\n    pass\nignore(1)\nignore("one")\n',
    "bool_is_not_int": "def identity(value):\n    return value\nidentity(True)\nidentity(1)\n",
    "conflicting_default": 'def identity(value=1):\n    return value\nidentity("one")\n',
    "conflicting_bool_default": "def identity(value=False):\n    return value\nidentity(1)\n",
    "dead_conflicting_call": 'def identity(value):\n    return value\nidentity(1)\nif False:\n    identity("one")\n',
    "conflicting_method_calls": "class Cell:\n    value: int\n    def __init__(self, value):\n        self.value = value\n    def take(self, value):\n        pass\ncell = Cell(1)\ncell.take(1)\ncell.take(False)\n",
    "conflicting_items_consumer_calls": 'class Box:\n    marker: int\n    def __init__(self, marker: int) -> None:\n        self.marker = marker\n    def items(self, value):\n        return [value]\nbox = Box(1)\nfirst = [*box.items(2)]\nsecond = [*box.items("wrong")]\n',
    "conflicting_container_calls": 'def first(values):\n    return values[0]\nfirst([1])\nfirst(["one"])\n',
    "explicit_none_default": 'def take(value: None = None):\n    return value\ntake("word")\n',
    "explicit_parameter_contract": 'def identity(value: int):\n    return value\nidentity("one")\n',
    "explicit_return_contract": 'def identity(value) -> int:\n    return value\nidentity("one")\n',
    "unused_explicit_return_contract": 'def unused() -> int:\n    return "one"\n',
    "unused_dynamic_body": 'def unused():\n    if False:\n        eval("1")\n    return 1\n',
    "annotated_append": 'items: list[int] = []\nitems.append("one")\n',
    "reassigned_layout": 'items = []\nitems = [1]\nitems.append("one")\n',
    "mutable_default": "def take(values=[]):\n    return len(values)\ntake()\n",
    "unknown_value": "def identity(value):\n    return value\nidentity(missing)\n",
    "missing_argument": "def identity(value):\n    return value\nidentity()\n",
    "unknown_keyword": "def identity(value):\n    return value\nidentity(other=1)\n",
    "direct_cycle": "def recurse(value):\n    return recurse(value)\nrecurse(1)\n",
    "mutual_cycle": "def first(value):\n    return second(value)\ndef second(value):\n    return first(value)\nfirst(1)\n",
    "inferred_constructor_field_contract": 'class Cell:\n    value: int\n    def __init__(self, value):\n        self.value = value\nCell("one")\n',
    "inferred_constructor_returns_value": "class Cell:\n    value: int\n    def __init__(self):\n        self.value = 1\n        return 1\nCell()\n",
}

IMPORTED_REJECTIONS = {
    "conflicting_reexports": {
        "main.py": 'from helper import identity\nfrom facade import identity as alias\nidentity(1)\nalias("one")\n',
        "helper.py": "def identity(value):\n    return value\n",
        "facade.py": "from helper import identity\n",
    },
    "unused_imported_ambiguity": {
        "main.py": "from helper import known\nprint(known())\n",
        "helper.py": "def known():\n    return 1\ndef unused(value):\n    return 1\n",
    },
    "returned_keyword_contract": {
        "main.py": (
            "from supplier import project\n"
            "def take(value: int) -> int:\n    return value\n"
            'print(take(project(1, selected="wrong")))\n'
            "import opcode\n"
        ),
        "supplier.py": "def project(first, *, selected):\n    return selected\n",
    },
    "unused_imported_invalid_body": {
        "main.py": "from helper import known\nprint(known())\n",
        "helper.py": 'def known():\n    return 1\ndef unused():\n    return eval("1")\n',
    },
}

ERRORS = {
    "handler_may_return": ('import sys\ndef stop(flag):\n    if flag:\n        return\n    sys.exit(1)\ndef f():\n    try:\n        value = int("bad")\n    except Exception:\n        stop(True)\n    print(value)\nf()\n', "UnboundLocalError"),
    "optional_unchecked_loop": ('def f():\n    i = None\n    for i, item in enumerate(range(0)): pass\n    return i + 1\nf()\n', "TypeError"),
    "inferred_failure": (
        'def parse(value):\n    print("before conversion")\n    return int(value)\nprint(parse("bad"))\n',
        "ValueError",
    ),
}


if __name__ == "__main__":
    main(
        fixtures=FIXTURES,
        rejections=REJECTED,
        imported_rejections=IMPORTED_REJECTIONS,
        errors=ERRORS,
        label="signature inference",
        description=__doc__,
    )
