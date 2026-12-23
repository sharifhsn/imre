# Compare closed module graphs against CPython and exercise rejected import boundaries.

#--- explicit_field_skips_factory_and_conversion
from config import Build, Defaults
print(Defaults.size, len(Build().target.data), Build({'id': 2}).target.data['id'])
#+++ artifacts.py
from dataclasses import dataclass, field
@dataclass(frozen=True)
class Artifact:
    data: dict[str, int] = field(default_factory=dict)
#+++ config.py
from dataclasses import dataclass, field
import artifacts
@dataclass(frozen=True)
class Build:
    target: artifacts.Artifact = field(default_factory=lambda: Artifact())
    def __post_init__(self) -> None:
        if isinstance(self.target, dict):
            object.__setattr__(self, 'target', Artifact(data=self.target))
class Defaults:
    size = len(Build(artifacts.Artifact({'id': 3})).target.data)
from artifacts import Artifact

#--- explicit_child_overrides_builtin_attribute
import pkg.__subclasshook__
from pkg import __subclasshook__ as child
print(pkg.__subclasshook__.protocol, child.__name__)
#+++ pkg/__init__.py

#+++ pkg/__subclasshook__.py
protocol = 'Reader'

#--- class_method_hides_import
from helper import ord
class Width:
    @staticmethod
    def ord(s: str) -> int: return len(s)
    chars = ord(s='é')
print(Width.chars, ord('é'))
#+++ helper.py
def ord(s: str) -> int: return len(s.encode())

#--- override_module_metadata
import jobs
def main():
    jobs.describe()
    print(__package__)
__package__ = 'runner'
main()
#+++ jobs/defaults.py
DESCRIPTION = 'Runtime settings'
#+++ jobs/__init__.py
"""Job defaults."""
from .defaults import DESCRIPTION
print(__package__, __doc__)
def describe(): print(__package__, __doc__)
__package__ = 'runner.jobs'
__doc__ = DESCRIPTION

#--- bisect_native_integer_tuples
from bisect import bisect_left, bisect_right
from collections import namedtuple

Row = namedtuple("Row", "left right")


def search(values: tuple[int, ...], needle: int) -> None:
    print(bisect_left(values, needle), bisect_right(values, needle))
    print(
        bisect_left(values, needle, 0, -1),
        bisect_right(values, needle, lo=0, hi=None, key=None),
    )


search((), 0)
search(tuple([-2**100, 1, 2, 2, 2**100]), 2)
search(tuple([-2**100, 1, 2, 2, 2**100]), 2**100)
search(Row(1, 3), 2)

#--- imported_leading_method_mixin
from helper import Methods
class Storage:
    def __init__(self, n: int): self.number = n
    def value(self) -> int: return self.number
class Child(Methods, Storage):
    def total(self) -> int: return super().extra() + super().value()
item = Child(5)
print(item.total())
print(isinstance(item, Methods))
print(isinstance(item, Storage))
#+++ helper.py
OFFSET = 7
class Methods:
    def extra(self) -> int: return OFFSET

#--- imported_method_mixin
from helper import Methods
OFFSET = 200
class Storage:
    def __init__(self, value: int): self.value = value
    def common(self) -> int: return self.value
class Child(Storage, Methods): pass
class Override(Child):
    def extra(self) -> int: return 12
def via(m: Methods) -> int: return m.common() + m.extra()
print(via(Child(4)))
print(via(Override(4)))
print(issubclass(Override, Methods))
#+++ helper.py
OFFSET = 7
class Methods(object):
    def common(self) -> int: return 99
    def extra(self) -> int: return OFFSET

#--- entry_module_attribute_guard
import feature
if not feature.available:
    raise ValueError('guard fired')
def value() -> int:
    print('initializer')
    return 17
after = value()
def read() -> int:
    return after
print(read())
#+++ feature.py
import sys
available = 'deny' not in sys.argv
print('feature loaded')

#--- reexported_child_module
import pkg.middle.last as alias
from pkg.middle.last import answer
print(alias.answer)
print(answer)
#+++ pkg/__init__.py
from .middle import middle
#+++ pkg/middle/__init__.py
from .. import alternate as middle
#+++ pkg/middle/last.py
answer = 41
#+++ pkg/alternate/__init__.py
from . import last
#+++ pkg/alternate/last.py
answer = 73

#--- struct_clearcache_evaluates_rejected_arguments
from struct import _clearcache
def touch(n: int) -> int:
    print(n)
    return n
try:
    _clearcache(touch(1), key=touch(2))
except TypeError as exc:
    print(str(exc))

#--- struct_clearcache_with_typed_call
import struct
from struct import _clearcache as clear
from scores import take
assert struct._clearcache() is None and clear() is None
print(take(6))
#+++ scores.py
def take(value: int) -> int: return value + 1

#--- namespace_package
import package.child
from package.nested import sibling
print(package.child.f())
print(sibling.read())
#+++ package/child.py
def f() -> int:
    return 41
#+++ package/nested/sibling.py
from ..child import f
def read() -> int:
    return f() + 1

#--- project_typing_module
import typing
print(typing.value())
#+++ typing.py
def value() -> int:
    return 1

#--- partial_child_shared_storage
import pkg.parent
#+++ pkg/__init__.py

#+++ pkg/parent.py
shared = [1]
from . import child
print(shared[-1])
#+++ pkg/child.py
from . import parent as first
from . import parent as second
print(first is second)
first.shared.append(42)
print(second.shared[-1])

#--- type_aliases
from pathlib import Path
from types_used import Name, named, mode, leaf
data = named(Name("alias"))
print(data[0])
print(data[1])
print(mode("read"))
print(leaf(Path("one/two")))
#+++ types_used.py
from typing import NewType, TYPE_CHECKING
if TYPE_CHECKING:
    import pathlib as p
    from typing import Literal
    Mode = Literal["read", "write"]
Name = NewType("Name", str)
Pair = tuple[Name, int]
def named(value: Name) -> Pair:
    return value, 7
def mode(value: "Mode") -> str:
    return value
def leaf(value: "p.Path") -> str:
    return value.name

#--- module_literal_before_import
from parentlib import labels
from visitorlib import shared
print(labels is shared)
print(labels[-1])
#+++ parentlib.py
labels = ["one", "two", "three", "four"]
def expose() -> list[str]:
    return labels
import visitorlib
#+++ visitorlib.py
from parentlib import expose
shared = expose()
shared.append("visited")

#--- literal_entry_prefix
"""A command-line tool."""
from __future__ import absolute_import, division, print_function, with_statement, unicode_literals
__all__ = ("main",)
from helper import f
template = "{}: {}"
import math
def main():
    rows = []
    for key in ["a", "b"]:
        rows.append([key, __all__[0]])
    print(rows)
    print(template.format(f(2), math.sqrt(9.0)))
main()
#+++ helper.py
print("initialized")
def f(value: int) -> int:
    return value + 1

#--- listdir_fd
import os as fs
fs.listdir(3)  # error: os.listdir requires a fixed text or bytes path, or None. File descriptors are unsupported

#--- bisect_accelerator_shadow
import bisect  # error: standard-library shadowing is unsupported: "_bisect"
print(bisect.bisect_right([1, 2, 2], 2))
#+++ _bisect.py
def bisect_right(a, x): return 1234

#--- concurrent_initialization
import concurrent.futures  # error: concurrent.futures requires runtime import initialization

#--- unused_optional_import
import helper  # error: helper.py:1:1: Imre: optional imports have no native lowering
#+++ helper.py
try:
    import sys
except ImportError:
    sys = None

#--- optional_from_import
try:  # error: optional imports have no native lowering
    from os.path import basename
except ImportError:
    basename = None

#--- wildcard_import
from helper import *  # error: wildcard imports require runtime binding
#+++ helper.py
def f(value: int) -> int:
    return value + 1

#--- wraps_preserves_imported_return
from functools import wraps
import scores
def wrapper(func):
    @wraps(func)
    def invoke(): return func()
    return invoke
result = wrapper(scores.measure)
print(result(), result.__name__, result.__doc__, result.__wrapped__ is scores.measure)
#+++ scores.py
def measure() -> int:
    return 'bad'  # error: expected int, got str

#--- futures_does_not_activate_unused_calendar
import features  # error: features.py:2:1: Imre: concurrent.futures requires runtime import initialization
def scale(x: float) -> float: return 1.5 * x
print(scale(2.5))
#+++ features.py
import calendar
import concurrent.futures

#--- reload_needs_a_module_object
import importlib, scores
def unused() -> None: importlib.reload(scores)  # error: importlib.reload has no fixed native implementation for these operands
print(scores.take(7))
#+++ scores.py
def take(value: int) -> int: return value

#--- generator_local_keeps_typed_call
from helper import values, typed
print(next(values()))
typed('wrong')  # error: expected int, got str
#+++ helper.py
def values():
    def pair(left, right): return left + right
    yield pair(2, 3)
def typed(n: int) -> int: return n

#--- leading_mixin_preserves_assignment_check
from helper import invalid
class Methods:
    def extra(self) -> int: return 1
class Storage:
    def __init__(self, n: int): self.x = n
class Child(Methods, Storage): pass
print(Child(3).extra())
#+++ helper.py
def invalid() -> int:
    value: int = 'wrong'  # error: expected int, got str
    return value

#--- second_base_has_storage
class Left:
    def __init__(self, x: int): self.left = x
class Right:
    def __init__(self, y: int): self.right = y
class Both(Left, Right): pass  # error: multiple independent base classes are unsupported

#--- email_message_from_bytes_preserves_typed_call
from email import message_from_bytes
def typed(n: int) -> int: return n
message_from_bytes(b'body')
typed('wrong')  # error: expected int, got str

#--- function_wildcard
def invalid():
    from helper import *  # error: SyntaxError: import * only allowed at module level
#+++ helper.py
def f(value: int) -> int:
    return value + 1

#--- warning_scope_keeps_call_contracts
import warnings
def identity(n: int) -> int: return n
with warnings.catch_warnings(record=True):
    identity('wrong')  # error: [invalid-argument-type] Argument to function `identity` is incorrect

#--- shutdown_keeps_checked_initializer
from logging import shutdown as finish
result = finish()
invalid: int = 'wrong'  # error: expected int, got str
print(invalid)

#--- shutdown_with_supplied_weak_refs_requires_object_imports
import logging, weakref
handler = logging.NullHandler()
logging.shutdown(handlerList=[weakref.ref(handler)])  # error: native lowering of logging.shutdown supports only the no-argument form

#--- pkgutil_resolve_name_preserves_checked_calls
from pkgutil import resolve_name
def take(n: int) -> int:
    return n
print(resolve_name('builtins:int'), take('wrong'))  # error: expected int, got str

#--- platform_iot_preserves_checked_calls
import helper
def typed(value: int) -> int:
    return value + 1
print(helper.win32_is_iot(), typed('wrong'))  # error: expected int, got str
#+++ helper.py
from platform import win32_is_iot

#--- unused_queue_listener_preserves_assignment
from logging.handlers import QueueListener
def run() -> None:
    value: int = 'wrong'  # error: expected int, got str
    print(value)
run()

#--- captured_chdir_checks_nested_missing_argument
from os import chdir
def path(n: int) -> str:
    return '.'
move = chdir
move(path())  # error: [missing-argument] No argument provided for required parameter `n` of function `path`

#--- chdir_keeps_subsequent_checks
import os
def path(n: int) -> int:
    return n
os.chdir('.')
path('wrong')  # error: expected int, got str

#--- unready_partial_function
import pkg.parent  # error: pkg/parent.py:3:1: Imre: pkg/child.py:1:1: Imre: module "pkg.parent" has no static binding "later"
#+++ pkg/__init__.py

#+++ pkg/parent.py
def ready() -> int:
    return 1
from . import child
def later() -> int:
    return 42
#+++ pkg/child.py
from .parent import later
print(later())

#--- unready_partial_attribute
import pkg.parent
#+++ pkg/__init__.py

#+++ pkg/parent.py
from . import child
def later(n: int) -> int:
    return n + 1
#+++ pkg/child.py
from . import parent
print(parent.later(41))  # error: this statement may use "later" before the definition at pkg/parent.py:2 runs

#--- partial_child_custom_getattr
import pkg.http  # error: pkg/http.py:1:1: Imre: pkg/child.py:1:1: Imre: cannot resolve "pkg.http" without calling the package's __getattr__
#+++ pkg/__init__.py
def __getattr__(name: str) -> str:
    print(name)
    return "custom"
#+++ pkg/http.py
import pkg.child as child
#+++ pkg/child.py
from . import http as partial
print("child finished")

#--- package_hook_can_hide_child
from plugins import ext  # error: cannot resolve "plugins.ext" without calling the package's __getattr__
#+++ plugins/__init__.py
import sys
def disabled(name: str): return 'disabled'
if len(sys.argv) == 1:
    __getattr__ = disabled
#+++ plugins/ext/__init__.py
from . import __version__
print('loaded ext', __version__.number)
#+++ plugins/ext/__version__.py
number = '0.1'

#--- from_import_checks_module_path
from plugin import version  # error: from-import checks "plugin" for __path__, which may call the module's __getattr__
print(version)
#+++ plugin.py
version = 3
def __getattr__(name: str) -> int:
    print('missing', name)
    return 0

#--- builtin_attribute_hides_child
from pkg import __repr__  # error: "__repr__" is a builtin module attribute of "pkg", so this from-import cannot select "pkg.__repr__"
#+++ pkg/__init__.py

#+++ pkg/__repr__.py
print('loaded formatter')

#--- unpublished_class_in_same_fromlist
import pkg  # error: pkg/__init__.py:1:1: Imre: pkg/api/child.py:1:1: Imre: cyclic import through "pkg"
#+++ pkg/__init__.py
from .api import Item as Published, child
#+++ pkg/api/__init__.py
from .origin import Item
#+++ pkg/api/origin.py
class Item:
    pass
#+++ pkg/api/child.py
from pkg import Published

#--- partial_source_value
import pkg.parent  # error: pkg/parent.py:2:1: Imre: pkg/child.py:1:1: Imre: cyclic import through "pkg.parent"
#+++ pkg/__init__.py

#+++ pkg/parent.py
answer = 42
from . import child
#+++ pkg/child.py
from .parent import answer
print(answer)

#--- private_textwrap_module
import __imre_textwrap_wrapper__  # error: the private textwrap implementation is not an importable module

#--- private_textwrap_helper
from textwrap import _chunk_text  # error: unsupported sealed standard-library export textwrap._chunk_text

#--- unsupported_stdlib
import turtle  # error: unsupported standard-library import "turtle" (local shadowing is disabled)

#--- html_qualified_unescape
import html as h
h.unescape('&amp;')  # error: unsupported module member `html.unescape`

#--- dynamic
__import__("helper")  # error: __import__ has no fixed native implementation for these operands
#+++ helper.py
def f(value: int) -> int:
    return value + 1

#--- cycle
import first  # error: first.py:1:1: Imre: second.py:1:1: Imre: cyclic import through "first" (the entry module cannot import itself)
#+++ first.py
import second
#+++ second.py
import first

#--- relative_beyond_root
from .helper import f  # error: relative import goes beyond the first-party package root
#+++ helper.py
def f(value: int) -> int:
    return value + 1

#--- module_rebinding
from helper import f
def f(value: int) -> int:  # error: static binding "f" cannot be rebound
    return value
#+++ helper.py
def f(value: int) -> int:
    return value + 1

#--- default_factory_before_import
from config import Build, Defaults
print(Defaults.size, len(Build().target.data), Build({'id': 2}).target.data['id'])
#+++ artifacts.py
from dataclasses import dataclass, field
@dataclass(frozen=True)
class Artifact:
    data: dict[str, int] = field(default_factory=dict)
#+++ config.py
from dataclasses import dataclass, field
import artifacts
@dataclass(frozen=True)
class Build:
    target: artifacts.Artifact = field(default_factory=lambda: Artifact())
    def __post_init__(self) -> None:
        if isinstance(self.target, dict):
            object.__setattr__(self, 'target', Artifact(data=self.target))
class Defaults:  # error: this statement may use "Artifact" before the import on line 11 runs
    size = len(Build().target.data)
from artifacts import Artifact

#--- copy_before_asdict_import
from dataclasses import dataclass
from typing import Self
@dataclass(frozen=True)
class Options:
    jobs: int = 1
    def copy(self, **changes) -> Self:
        return type(self)(**{**asdict(self), **changes})
class Defaults: jobs = Options().copy(jobs=2).jobs  # error: this statement may use "asdict" before the import on line 9 runs
from dataclasses import asdict
print(Defaults.jobs)

#--- unpublished_child_attribute
import pkg.child
#+++ pkg/__init__.py

#+++ pkg/other.py

#+++ pkg/child.py
import pkg
def f(value: int) -> int:
    return value + 1
observed = pkg.child.f(1)  # error: this statement may use "pkg.child" before the module finishes importing
from . import other

#--- class_initializer_calls_before_import
import scores
print(scores.First.value, scores.read())
#+++ scores.py
def read():
    def score(): return floor(1.8)
    try: return score()
    except NameError: return -1
class First:  # error: this statement may use "floor" before the import on line 7 runs
    value = read()
from math import floor

#--- module_loaded_before_alias
import backend
import config
print(config.Summary.label)
#+++ backend.py
def text(): return 'ready'
#+++ config.py
def report(): return ops.text()
class Summary: label = report()  # error: this statement may use "ops" before the import on line 3 runs
import backend as ops

#--- computed_entry_prefix
label = str(7)
import sys  # error: imports must precede executable module statements

#--- entry_import_overwrite
sys = 3
import sys  # error: main.py:2:8: Imre: static binding "sys" cannot be rebound

#--- late_future
name = 'hi'
from __future__ import division  # error: from __future__ imports must occur at the beginning of the file

#--- future_feature_value
from __future__ import division as feature
print(feature)  # error: the __future__ feature object has no native representation

#--- rebound_format_template
template = "{}"
import sys
template = "{0!r}"
print(template.format("x"))  # error: positional str.format requires a literal template

#--- module_rebound_before_import
import helper  # error: helper.py:3:1: Imre: imports must precede executable module statements
#+++ helper.py
labels = [1]
labels = [2]
import os

#--- library_computed_before_import
import package  # error: package/__init__.py:2:1: Imre: imports must precede executable module statements
#+++ package/__init__.py
metadata = str(7)
from .child import f
#+++ package/child.py
def f(value: int) -> int:
    return value + 1

#--- missing_namespace_child
import package.missing  # error: cannot resolve first-party module "package.missing" under .
#+++ package/child.py
def f(value: int) -> int:
    return value + 1

#--- previously_bound_child
import package  # error: package/__init__.py:2:1: Imre: package/__init__.py:2:20: Imre: static binding "token" cannot be rebound
#+++ package/__init__.py
from . import token
from .token import token
#+++ package/token.py
token = 42

#--- child_overwrites_definition
import package.child  # error: importing "package.child" would overwrite a fixed package binding
#+++ package/__init__.py
def child() -> int:
    return 1
#+++ package/child.py
def f(value: int) -> int:
    return value + 1

#--- entry_self_import
import main  # error: cyclic import through "main" (the entry module cannot import itself)

#--- reserved_alias
from helper import f as int  # error: a static binding uses a reserved builtin name
#+++ helper.py
def f(value: int) -> int:
    return value + 1

#--- call_before_class_alias_assignment
from dataclasses import dataclass
@dataclass
class Letter:
    text: str
def show(): print(ord('B'))
show()  # error: this statement may read "ord" before its module assignment runs
ord = Letter
show()

#--- relative_import_after_package_override
import jobs  # error: jobs/__init__.py:2:1: Imre: relative import may use a rebound __package__
print(jobs.LABEL)
#+++ jobs/__init__.py
__package__ = 'other'
from .settings import LABEL
#+++ jobs/settings.py
LABEL = 'original'
#+++ other/__init__.py

#+++ other/settings.py
LABEL = 'redirected'

#--- clear_package_search_path
import jobs.worker
print(jobs.worker.NAME)
#+++ jobs/__init__.py
__path__: list[str] = []  # error: native modules cannot change __path__
#+++ jobs/worker.py
NAME = 'local'

#--- closure_created_without_builtins
def count():
    def size(): return len('abc')
    return size()
__builtins__: dict[str, int] = {}  # error: native modules cannot change __builtins__
try: print(count())
except NameError: print('len is unavailable')

#--- child_import_replaces_builtins
import jobs.__builtins__  # error: native modules cannot change __builtins__ by importing "jobs.__builtins__"
print(jobs.count())
#+++ jobs/__init__.py
def count():
    def size(): return len('abc')
    return size()
#+++ jobs/__builtins__.py
def len(s: str): return 1

#--- class_method_hides_builtin_type
class C:
    @staticmethod
    def int(): return 2
    origin = int.__module__  # error: the class-local binding 'int' has no native value
print(C.origin)

#--- operator_provider_shadow
import consumer  # error: consumer.py:1:1: Imre: standard-library shadowing is unsupported: "_operator"
#+++ consumer.py
from _operator import _compare_digest
#+++ _operator.py
def f(value: int) -> int:
    return value + 1

#--- fractions_dependency_shadow
import fractions  # error: standard-library shadowing is unsupported: "numbers"
#+++ numbers.py
def f(value: int) -> int:
    return value + 1

#--- ntpath_shadow
from helper import parts  # error: helper.py:1:1: Imre: standard-library shadowing is unsupported: "ntpath"
print(parts())
#+++ helper.py
import ntpath
def parts(): return ntpath.splitdrive('C:/a')
#+++ ntpath.py
def f(value: int) -> int:
    return value + 1

#--- email_address_parser_unknown_name
from email._header_value_parser import missing_parser  # error: unsupported sealed standard-library export email._header_value_parser.missing_parser

#--- inspect_shadow_invalid_return
from inspect import f
print(f(2))
#+++ inspect.py
def f(value: int) -> int:
    return value + 1

def uncalled() -> int:
    return 'wrong'  # error: expected int, got str

#--- opcode_unknown_operation
from _opcode import not_an_opcode_operation  # error: unsupported sealed standard-library export _opcode.not_an_opcode_operation
