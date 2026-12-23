# Compare compiled dataclasses and statically bound descriptors with CPython.

#--- classmethod_recursion_called
#: raises RecursionError
from dataclasses import dataclass, field
@dataclass
class Item:
    value: int
    @classmethod
    def make(cls, value: int) -> "Item":
        return cls.make(value)
Item.make(3)

#--- object_bad_index
from dataclasses import dataclass, field
@dataclass(slots=True)
class Item:
    value: int

def hold(value: object) -> object:
    return value
def observe(value: object) -> object:
    return value['invalid']  # error: expected int, got str
observe(hold(Item(2)))

#--- struct_identity
from imre import struct
@struct
class Point:
    x: float
p = Point(1.0)
print(p is p)  # error: imre.struct values have no observable identity; compare them with ==

#--- struct_id
from imre import struct
@struct
class Point:
    x: float
print(id(Point(1.0)))  # error: id has no fixed native implementation for these operands

#--- struct_subclass
from imre import struct
@struct
class Point:
    x: float
class Child(Point):  # error: an imre.struct is final and cannot inherit fields
    pass

#--- struct_python_int
from imre import struct
@struct
class Point:
    x: int  # error: imre.struct fields must be float or bool

#--- struct_weakref
from imre import struct
@struct
class Point:
    x: float
from weakref import ref  # error: unsupported sealed standard-library export weakref.ref
ref(Point(1.0))

#--- struct_post_init
from imre import struct
@struct
class Point:
    x: float
    def __post_init__(self) -> None:  # error: imre.struct supports required fields and ordinary instance methods
        print(self.x)

#--- struct_erased_identity
from imre import struct
@struct
class Point:
    x: float

def hold(value: object) -> object:
    return value
p = Point(1.0)
print(hold(p) is hold(p))  # error: operand has no fixed native type. Use a concrete type

#--- unproven_post_init_conversion
from dataclasses import dataclass
@dataclass(frozen=True)
class Wrapper:
    value: dict[str, int]
    def __post_init__(self) -> None:
        print("wrapper callback")
@dataclass(frozen=True)
class Holder:
    data: Wrapper
    def __post_init__(self) -> None:
        if isinstance(self.data, dict):
            object.__setattr__(self, "data", Wrapper(value=self.data))  # error: __setattr__ has no fixed native implementation for these operands
Holder({"a": 1})

#--- asdict_copy_unknown_keyword
from dataclasses import asdict, dataclass
from typing import Self
@dataclass(frozen=True)
class Option:
    preview: bool = False
    def updated(self: Self, **kwargs) -> Self:
        return type(self)(**{**asdict(self), **kwargs})
Option().updated(unknown=True)  # error: unknown field in asdict constructor expansion

#--- post_init_parameter
from dataclasses import dataclass, field
@dataclass
class Item:
    value: int
    def __post_init__(self, argument: int) -> None:  # error: __post_init__ must be an instance method taking only self
        pass

#--- post_init_return
from dataclasses import dataclass, field
@dataclass
class Item:
    value: int
    def __post_init__(self) -> int:  # error: __post_init__ must return None
        return 1

#--- keyword_only_positional
from dataclasses import dataclass, field
@dataclass(kw_only=True)
class Item:
    value: int
Item(1)  # error: too many positional arguments

#--- non_default_after_default
from dataclasses import dataclass, field
@dataclass
class Item:
    first: int = 1
    second: int  # error: a required positional dataclass field cannot follow a field with a default

#--- mutable_default
from dataclasses import dataclass, field
@dataclass
class Item:
    values: list[int] = []  # error: dataclass defaults must be scalar literals; use field(default_factory=list, dict, or set) for fresh containers

#--- wrong_factory
from dataclasses import dataclass, field
@dataclass
class Item:
    values: list[int] = field(default_factory=dict)  # error: a default factory must match its exact list, dict, set, or Counter field type

#--- default_and_factory
from dataclasses import dataclass, field
@dataclass
class Item:
    values: list[int] = field(default=None, default_factory=list)  # error: field cannot specify both default and default_factory

#--- field_hash
from dataclasses import dataclass, field
@dataclass
class Item:
    value: int = field(hash=False)  # error: unsupported dataclass field option "hash"

#--- nonliteral_option
from dataclasses import dataclass, field
@dataclass(frozen=bool(1))  # error: dataclass flags require literal True or False
class Item:
    value: int

#--- ordering
from dataclasses import dataclass, field
@dataclass(order=True)  # error: unsupported dataclass option "order"
class Item:
    value: int

#--- duplicate_decorator
from dataclasses import dataclass, field
@dataclass  # error: class decorators cannot be stacked
@dataclass
class Item:
    value: int

#--- frozen_explicit_initializer
from dataclasses import dataclass, field
@dataclass(frozen=True)  # error: frozen dataclasses require a generated initializer
class Item:
    value: int
    def __init__(self, value: int) -> None:
        self.value = value

#--- property_call
from dataclasses import dataclass, field
@dataclass
class Item:
    value: int
    @property
    def double(self) -> int:
        return self.value * 2
Item(1).double()  # error: an indirect call requires a nonoptional exact Callable value

#--- property_extra_parameter
from dataclasses import dataclass, field
@dataclass
class Item:
    value: int
    @property  # error: a property getter must take only self
    def double(self, extra: int) -> int:
        return self.value * 2

#--- frozen_property_setter_assignment
from dataclasses import dataclass, field
@dataclass(frozen=True)
class Item:
    value: int
    @property
    def double(self) -> int:
        return self.value * 2
    @double.setter
    def double(self, value: int) -> None:
        print(value)
Item(1).double = 4  # error: frozen dataclass fields cannot be reassigned

#--- cached_property_has_no_setter
from functools import cached_property
from dataclasses import dataclass, field
@dataclass
class Item:
    value: int
    @cached_property
    def double(self) -> int:
        return self.value * 2
    @double.setter  # error: a property setter needs its preceding getter
    def double(self, value: int) -> None:
        self.value = value // 2

#--- classmethod_missing_receiver
from dataclasses import dataclass, field
@dataclass
class Item:
    value: int
    @classmethod  # error: this method's first positional parameter must be named "cls"
    def make(value: int) -> "Item":
        return cls(value)

#--- mixed_descriptors
from dataclasses import dataclass, field
@dataclass
class Item:
    value: int
    @staticmethod  # error: method decorators cannot be stacked
    @classmethod
    def make(cls, value: int) -> "Item":
        return cls(value)

#--- self_outside_method
from typing import Self
def identity(value: Self) -> Self:  # error: Self is supported only inside a fixed class
    return value

#--- compared_float_list
from dataclasses import dataclass, field
@dataclass
class Item:
    values: list[float]  # error: generated dataclass equality cannot compare float-containing containers; use field(compare=False) or dataclass(eq=False)

#--- loop_method_starred_arguments
from dataclasses import dataclass, field
@dataclass
class Item:
    value: int
    def items(self, value: int) -> list[int]:
        return [value]
for value in Item(1).items(*[2]):  # error: starred argument requires a fixed tuple
    print(value)

#--- unknown_export
from dataclasses import unknown_export  # error: unsupported sealed standard-library export dataclasses.unknown_export
