# Compare the explicit typed JSON boundary with its checked CPython implementation.

#--- non_string_get_key
import json
print(json.loads("{}").get(1))  # error: get() on a parsed table requires a string key

#--- asdict_mutable
from dataclasses import asdict, dataclass
@dataclass
class Row:
    items: list[int]
print(asdict(Row([1])))  # error: asdict requires scalar dataclass fields and no custom factory

#--- escaping_json_row
import json
from enum import StrEnum
from dataclasses import asdict, dataclass
class K(StrEnum):
    X = 'x'
@dataclass
class Item:
    n: int
def run() -> None:
    rows = {}
    alias = rows
    rows['a'] = {'item': asdict(Item(1)), 'k': K.X}
    print(json.dumps(rows), alias['a']['k'].name)  # error: json.dumps requires concrete builtin values
run()

#--- json_ordering
import json
rows = json.loads("[]")
print(rows[0] < rows[1])  # error: comparisons of parsed values require == or != with another parsed value or a literal string

#--- unhashable_json_key
import json
row = json.loads("{}")
print(row[["field"]])  # error: document lookups require an integer, string or parsed key

#--- nested_json_item_mutation
import json
from typing import Any
rows: list[dict[str, Any]] = json.loads("{}").get("rows", [])  # error: expected list[dict[str, Any]], got TOML or JSON value
rows[0] = rows[1]

#--- append_json_rows
from typing import Any
def mutate(rows: list[dict[str, Any]]) -> None:
    rows.append(rows[0])  # error: lists of read-only document object views cannot be mutated

#--- write_json_object
from typing import Any
def write(row: dict[str, Any]) -> None:
    row["field"] = 1  # error: cannot assign a field or item of a read-only document view. Construct a typed dict or list

#--- read_updated_root
import json
def change() -> None:
    row = json.loads("{}")
    row["x"] = json.loads("[1]")[0]  # error: An updated JSON document may only receive field assignments and go directly to json.dump or json.dumps. Keep read-only inputs in separate variables
    print(json.dumps(row), json.dumps(row["x"]))
change()

#--- detached_setdefault_alias
import json
def change() -> None:
    doc = json.loads('{"part":{}}')
    default = json.loads("{}")
    doc["part"].setdefault("saved", default)["x"] = 1  # error: cannot preserve aliases when storing a read-only document in mutable storage. Select a typed scalar or use a fresh parse
    print(json.dumps(default))
change()

#--- detached_null_map_alias
import json
def change() -> None:
    doc = json.loads('{"part":{}}')
    default: dict[str, None] = {"old": None}
    doc["part"].setdefault("saved", default)["new"] = None  # error: cannot preserve aliases when storing a typed dictionary in a mutable document. Use a fresh dictionary literal
    print(default)
change()

#--- setdefault_read_only_row
import json
from typing import Any
def change(row: dict[str, Any]) -> None:
    row.setdefault("key", {})["x"] = 1  # error: setdefault has no fixed native implementation for these operands
change(json.loads("{}"))

#--- temporary_updated_root
import json
json.loads("{}")["x"] = json.loads("[1]")[0]  # error: JSON field updates require a local assigned once directly from json.load or json.loads

#--- unknown_intrinsic
from imre.json import loads  # error: unsupported sealed standard-library export imre.json.loads

#--- shadowed_typing_schema
from imre.json import decode
import typing as cls
class Item:
    value: int
    def __init__(self, value: int) -> None:
        self.value = value
    @classmethod
    def parse(cls, text: str) -> None:
        decode(text, list[cls.Union[int, None]])  # error: JSON schemas require unshadowed static type expressions

#--- calling_constructor
from imre.json import decode
class Item:
    value: int
    def __init__(self, value: int) -> None:
        self.value = int(value)  # error: JSON constructors may only copy matching fields or replace a missing optional list with []
item = decode("{}", Item)

#--- missing_parameter
from imre.json import decode
class Item:
    value: int
    def __init__(self) -> None:  # error: JSON record parameters must match every declared field exactly
        self.value = 1
item = decode("{}", Item)

#--- unpacked_fields
from imre.json import decode
class Item:
    left: int
    right: int
    def __init__(self, left: int, right: int) -> None:
        self.left, self.right = left, right  # error: JSON constructors require individual self.field assignments
item = decode("{}", Item)

#--- infinite_default
from imre.json import decode
class Item:
    value: float
    def __init__(self, value: float = 1e999) -> None:
        self.value = value  # error: JSON defaults require finite scalar literals
item = decode("{}", Item)

#--- encode_set
from imre.json import encode
encode({1, 2})  # error: JSON values require int, float, bool, str, None, optional, list, dict[str, T], or fixed record types

#--- encode_integer_keys
from imre.json import encode
encode({1: "one"})  # error: JSON dictionaries require exact str keys

#--- encode_indent_type
from imre.json import encode
encode(1, indent=1.0)  # error: expected int, got float

#--- encode_ascii_type
from imre.json import encode
encode(1, ensure_ascii=1)  # error: expected bool, got int

#--- encode_unknown_keyword
from imre.json import encode
encode(1, sort_keys=True)  # error: unsupported or repeated JSON encoding option

#--- encode_missing_value
from imre.json import encode
encode()  # error: JSON encoding requires one positional value
