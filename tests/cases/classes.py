# Compare fixed-class programs with CPython and reject unsafe class shapes.

#--- early_class_alias_default
class Message: pass
def create(factory=Alias): return factory()  # error: defaults must be int, float, bool, str, bytes, or None literals; numbers may have one sign
Alias = Message

#--- private_global_in_class
__port = 80
_Net__port = 443
class Net:
    default = __port  # error: class-private name '__port' requires lookup as '_Net__port', which Imre cannot represent
print(Net.default)

#--- private_override
#: also --reachable-only
class Defaults:
    @staticmethod
    def _Net__timeout(): return 30
class Net(Defaults):
    @staticmethod  # error: unsupported special method on a fixed-layout class (__timeout)
    def __timeout(): return 1
print(Net._Net__timeout())

#--- super_with_global_class
class Reader:
    def text(self): return 'ok'
__class__ = Reader
class Stream(Reader):
    def text(self):
        global __class__
        return super().text()  # error: super() requires the defining method's __class__ cell and first argument
print(Stream().text())

#--- private_parameter_written_by_full_name
class Net:
    @staticmethod
    def offset(__port: int) -> int:  # error: '__port' and '_Net__port' can be two spellings of the same binding
        _Net__port = __port + 1
        return __port
print(Net.offset(80))

#--- nested_class_with_invalid_sibling
class Outer:
    class Inner: pass  # error: nested classes are unsupported. Move the class definition to module scope
    x: int
    x: str

#--- nested_class_after_invalid_class
class Bad:
    x: int
    x: str  # error: duplicate class member "x"
class Outer:
    class Inner: pass

#--- non_type_object
#: also --reachable-only
#: cpython-raises TypeError
object = 7
class Child(object): pass  # error: the base must be a known fixed-layout class
print("done")

#--- duplicate_object
#: also --reachable-only
#: cpython-raises TypeError
class Child(object, object): pass  # error: the base must be a known fixed-layout class
print("done")

#--- inconsistent_object_mro
#: also --reachable-only
#: cpython-raises TypeError
class Base: pass
class Child(object, Base): pass  # error: the base must be a known fixed-layout class
print("done")

#--- local_shadowed_super_base
def f(super: int):
    class Proxy(super): pass  # error: local class base requires supported native class metadata
    return Proxy.__name__
print(f(7))

#--- weak_proxy_callback
import weakref
class Target:
    pass
def callback(proxy: Target) -> None:
    pass
target = Target()
weakref.proxy(target, callback)  # error: weakref.proxy requires one fixed record and an optional None callback

#--- constructor_uninitialized_container
class C:
    data: dict[int, int]
    def __init__(self):
        self.data[0] = 1  # error: a subscript assignment cannot expose self or read an uninitialized field
        self.data = {}

#--- inferred_field_reads_itself
class Formatted:
    def __init__(self):
        self.path = "{v}".format(v=self.path)  # error: __init__ cannot expose self before construction or read an uninitialized field

#--- inferred_field_invalid_format_arg
class Formatted:
    def __init__(self):
        self.path = "{v}".format(v=[1])  # error: literal str.format fields require str, int, bool, float, or bytes

#--- inferred_field_incompatible_store
class Formatted:
    def __init__(self):
        self.path = "{v}".format(v=1)
item = Formatted()
item.path = False  # error: expected str, got bool

#--- class_local_shadows_module_callable
def make() -> int: return 1
class C:
    make = [1]
    wrong = make()  # error: this class-local call requires a previously defined, synchronous, non-generator static method

#--- class_data_rebinding_changes_type
class C:
    items = [1]
C.items = "wrong"  # error: expected list[int], got str

#--- frozen_inherited_class_data
from dataclasses import dataclass
class Base:
    items = [1]
@dataclass(frozen=True)
class Child(Base):
    n: int
Child(1).items = [2]  # error: frozen dataclass fields cannot be reassigned

#--- sibling_guard_field
class Base: pass
class A(Base):
    label: str
    def __init__(self) -> None: self.label = "only A"
class B(Base): pass
def f(x: Base) -> str:
    if isinstance(x, (A, B)): return x.label  # error: unknown field; dynamic attributes and first-class methods are unsupported
    return 'other'

#--- init_popped_pair_does_not_type_unrelated_fields
class Values:
    def make(self): return {"key": "value"}
    def __init__(self):
        self.data = self.make().copy()
        key, value = self.data.popitem()
        self.unrelated = {"a": 1, "b": (1, 2)}  # error: cannot infer a fixed native type for 'Values.unrelated'. Annotate the field or pass a concrete value to the constructor

#--- init_hook_value_reads_uninitialized
class Base:
    value: int
    def __init__(self) -> None:
        self.value = self.make()
    def make(self) -> int:
        return 1
class Child(Base):
    def make(self) -> int:  # error: an initializer value hook must return a literal without observing self
        return self.value

#--- init_hook_skips_field
class Build:
    value: int
    def __init__(self) -> None:
        self.prepare()
    def prepare(self) -> None:
        self.value = 1
class Child(Build):
    def prepare(self) -> None: pass  # error: a field initializer must write each initialized field once

#--- init_hook_reads_before_write
class Build:
    value: int
    def __init__(self) -> None:
        self.prepare()
    def prepare(self) -> None:
        self.value = 1
class Child(Build):
    def prepare(self) -> None: self.value = self.value + 1  # error: a field initializer cannot read or expose the incomplete instance

#--- init_hook_observes_pending_field
class Build:
    value: int
    def __init__(self) -> None:
        self.prepare()
    def prepare(self) -> None:
        self.value = 1
class Child(Build):
    def prepare(self) -> None:
        print(self.value)  # error: a field initializer cannot expose the incomplete instance
        super().prepare()

#--- init_hook_super_reads_pending_field
class Build:
    value: int
    def __init__(self) -> None:
        self.prepare()
    def prepare(self) -> None:
        self.value = 1
    def read(self) -> int: return self.value
class Child(Build):
    def prepare(self) -> None: self.value = super().read()  # error: a field initializer cannot read or expose the incomplete instance

#--- read_class_tuple_before_definition
def get() -> tuple[str]:
    return Later.words
value = get()  # error: this statement may use "Later" before the definition on line 4 runs
class Later:
    words = ("late",)

#--- instance_shadows_class_string
class C:  # error: an instance field cannot shadow a fixed class binding
    label = "fixed"
    def __init__(self, value: str) -> None:
        self.label = value
C("instance")

#--- incompatible_subclass_class_string
class C:
    label = "first"
class D(C):
    label = 2  # error: overriding a fixed class binding is unsupported

#--- copy_hook_wrong_arity
import copy
class C:
    def __copy__(self, extra: int) -> int: return extra  # error: __copy__ must be an instance method taking only self
copy.copy(C())

#--- literal_unknown_value
from typing import Literal
def f(s: Literal["a", "b"]) -> str:
    return s
f("c")  # error: expected Literal["a", "b"], got str

#--- literal_unproven_string
from typing import Literal
def f(s: str) -> Literal["a"]:
    return s  # error: expected Literal["a"], got str

#--- literal_wider_domain
from typing import Literal
def f(s: Literal["a", "b"]) -> Literal["a"]:
    return s  # error: expected Literal["a"], got Literal["a", "b"]

#--- literal_invalid_default
from typing import Literal
def f(s: Literal["a"] = "b") -> str:  # error: default requires exact type string-literal#0, got str
    return s

#--- literal_mutable_alias
from typing import Literal
a: list[Literal["a"]] = ["a"]
b: list[str] = a  # error: expected list[str], got list[Literal["a"]]
b.append("b")

#--- literal_non_string
from typing import Literal
x: Literal["a", 7] = "a"  # error: Literal requires fixed string values

#--- forwarded_initializer_pack_escapes
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

class Child(Cell):
    def __init__(self, *args, **kw):  # error: keyword rest parameters need an element annotation
        super().__init__(*args, **kw)
        self.value = len(args)

#--- forwarded_initializer_shadows_super
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

class Child(Cell):
    def __init__(self, *super, **kw):  # error: keyword rest parameters need an element annotation
        super().__init__(*super, **kw)  # ty: ignore[call-non-callable]

#--- root_super_wrong_arity
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        super().__init__(value)  # error: super().__init__ requires an explicit subclass initializer
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

#--- init_assert_unset_field
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        assert self.value  # error: an assertion cannot expose an incomplete instance
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

#--- indirect_constructor_unknown_keyword
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

    def copy(self, fields: dict[str, int]):
        return type(self)(**fields)  # error: argument unpacking is unsupported
Cell(1).copy({"unknown": 2})

#--- explicit_initializer_call
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

value = Cell(1)
value.__init__(2)  # error: special methods cannot be called directly

#--- wrong_self_annotation
class Cell:
    value: int

    def __init__(self: int, value: int) -> None:  # error: self annotation must name its exact class
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

#--- dynamic_lookup
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

print(getattr(Cell(1), "value"))  # error: getattr has no fixed native implementation for these operands

#--- field_default
class Cell:
    value: int = 0  # error: class bodies support field declarations, plain data assignments, methods, pass, and docstrings; annotated field defaults require @dataclass

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

#--- field_method_collision
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def value(self, amount: int) -> int:  # error: a method cannot replace fixed field "value"
        self.value += amount
        return self.value

#--- missing_initializer
class Cell:  # error: a fixed class requires an explicit or generated __init__ method
    value: int

#--- missing_field
class Cell:
    value: int

    def __init__(self, value: int) -> None:  # error: __init__ does not initialize fields: value
        pass

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

#--- inheritance
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

class Child(Cell):
    def __init__(self, value: int) -> None:  # error: an explicit subclass initializer must call super().__init__ to initialize inherited fields
        self.value = value

#--- unrelated_abc_meta
class ABCMeta: pass
class C(metaclass=ABCMeta): pass  # error: class metaclasses and keyword arguments are unsupported

#--- abc_meta_dataclass_generated
import abc
from dataclasses import dataclass
class A(metaclass=abc.ABCMeta):
    @abc.abstractmethod
    def __init__(self): pass
@dataclass  # error: a dataclass-generated override of an abstract method requires native class construction
class B(A):
    n: int

#--- abc_meta_eager_default
import abc
def init() -> int: return 42
class A(metaclass=abc.ABCMeta):
    @abc.abstractmethod  # error: an abstract method default requires executable initialization
    def f(self, *, n: int = init()): pass

#--- abc_meta_registry_collision
import abc
class Parent: _abc_impl = 42
class B(Parent, metaclass=abc.ABCMeta): pass  # error: the ABCMeta registry shadows the _abc_impl class binding

#--- strenum_keeps_its_type_at_a_str_parameter
from enum import StrEnum
class Token(StrEnum):
    KEY = "value"
def is_plain(value: str) -> bool:
    return type(value) is str
print(is_plain(Token.KEY))  # error: passing a StrEnum as plain str requires str(member) or member.value

#--- magic_method
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

    def __bytes__(self) -> bytes:  # error: unsupported special method on a fixed-layout class (__bytes__)
        return b"Cell"

#--- str_static_method
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

    @staticmethod  # error: __str__ must be an instance method taking only self
    def __str__() -> str:
        return "Cell"

#--- str_wrong_result
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

    def __str__(self) -> int:  # error: __str__ must return str
        return self.value

#--- private_mangling
class Cell:
    __value: int  # error: field names starting with '__' are reserved

    def __init__(self, __value: int) -> None:
        self.__value = __value

    def add(self, amount: int) -> int:
        self.__value += amount
        return self.__value

#--- read_only_assignment
class C:
    @property
    def value(self) -> int: return 1
C().value = 2  # error: properties are read-only

#--- orphan_setter
class C:
    @value.setter  # error: unsupported method decorator on a fixed-layout class
    def value(self, n: int) -> None: pass

#--- property_setter_arity
class C:
    def get(self) -> int: return 1
    def put(self) -> None: pass
    value = property(get, put)  # error: property accessor has the wrong number of positional parameters

#--- same_shape_different_nominal_type
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

class Other:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value

def consume(value: Cell) -> int:
    return value.value
consume(Other(1))  # error: expected main.Cell, got main.Other

#--- direct_field_cycle
class Node:  # error: cyclic heap types are unsupported; class fields must form an acyclic ownership graph
    next: "Node"
    def __init__(self, next: "Node") -> None:
        self.next = next

#--- contextlib_imported_bad_annotation
from contextlib import ExitStack  # error: unsupported sealed standard-library export contextlib.ExitStack
import model
#+++ model.py
status: int = True

#--- imported_nominal_mismatch
from first import Cell as First
from second import Cell as Second
def consume(value: First) -> int:
    return value.value
consume(Second(1))  # error: expected first.Cell, got second.Cell
#+++ first.py
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value
#+++ second.py
class Cell:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value
