"""Compare user-defined special methods on fixed-layout classes with CPython."""

from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import assignments

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "special_methods"
VALUE = "class Value:\n    def __init__(self, value: int) -> None:\n        self.value = value\n"
REJECTED = {
    "attribute_hook": VALUE + "    def __getattr__(self, name: str) -> int:\n        return 1\n",
    "attribute_store_hook": VALUE + "    def __setattr__(self, name: str, value: int) -> None:\n        pass\n",
    "descriptor": VALUE + "    def __get__(self, owner: object, kind: object) -> int:\n        return 1\n",
    "allocation_hook": VALUE + "    def __new__(cls, value: int) -> 'Value':\n        return object.__new__(cls)\n",
    "ordering_without_method": VALUE + "print(Value(1) < Value(2))\n",
    "operator_arity": VALUE + "    def __add__(self, other: int, extra: int) -> int:\n        return 1\nprint(Value(1) + 2)\n",
}

if __name__ == "__main__":
    assignments.main(
        fixtures=FIXTURES,
        rejections=REJECTED,
        imported_rejections={},
        errors={},
        label="special methods",
        description=__doc__,
    )
