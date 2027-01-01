"""Check closed module graphs against CPython and exercise rejected import boundaries."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


FIXTURES = Path(__file__).resolve().parent / "fixtures" / "imports"
HELPER = "def f(value: int) -> int:\n    return value + 1\n"
IMPORT = "from helper import f\nprint(f(2))\n"
ORDERED_DEFINITIONS = (
    "from helper import f\n"
    "def scale(value: int) -> int: return value * 7 + 3\n"
    "print(scale(f(2)))\n"
    "def bound(value: int) -> int: return scale(value)\n"
    "print(bound(f(3)))\n"
)
SCORE_DEFAULT = (
    "def read():\n"
    "    def score(): return floor(1.8)\n"
    "    try: return score()\n"
    "    except NameError: return -1\n"
    "class First:\n    value = read()\n"
)
PLUGIN_FILES = {
    "plugins/__init__.py": (
        "import sys\n"
        "def disabled(name: str): return 'disabled'\n"
        "if len(sys.argv) == 1:\n"
        "    __getattr__ = disabled\n"
    ),
    "plugins/ext/__init__.py": "from . import __version__\nprint('loaded ext', __version__.number)\n",
    "plugins/ext/__version__.py": "number = '0.1'\n",
}

# The wrong call is never executed. Checked builds must diagnose it in either source order.
LOCALE_CALL = "def typed(n: int) -> int: return n\ndef unused() -> int: return typed({argument})\n"
LOCALE_CHAR_MAX = "from _locale import CHAR_MAX\n" + LOCALE_CALL + "print(CHAR_MAX)\n"
LOCALE_FORMAT = (
    LOCALE_CALL
    + "from _locale import CHAR_MAX\nfrom locale import format_string\n"
    + "print(format_string('%d', CHAR_MAX))\n"
)


WRAPPED_MEASURE = (
    "from functools import wraps\nimport scores\n"
    "def wrapper(func):\n"
    "    @wraps(func)\n"
    "    def invoke(): return func()\n"
    "    return invoke\n"
    "result = wrapper(scores.measure)\n"
    "print(result(), result.__name__, result.__doc__, result.__wrapped__ is scores.measure)\n"
)


def build_before_import(arguments: str) -> dict[str, str]:
    return {
        "artifacts.py": (
            "from dataclasses import dataclass, field\n"
            "@dataclass(frozen=True)\n"
            "class Artifact:\n"
            "    data: dict[str, int] = field(default_factory=dict)\n"
        ),
        "config.py": (
            "from dataclasses import dataclass, field\n"
            "import artifacts\n"
            "@dataclass(frozen=True)\n"
            "class Build:\n"
            "    target: artifacts.Artifact = field(default_factory=lambda: Artifact())\n"
            "    def __post_init__(self) -> None:\n"
            "        if isinstance(self.target, dict):\n"
            "            object.__setattr__(self, 'target', Artifact(data=self.target))\n"
            "class Defaults:\n"
            f"    size = len(Build({arguments}).target.data)\n"
            "from artifacts import Artifact\n"
        ),
        "main.py": (
            "from config import Build, Defaults\n"
            "print(Defaults.size, len(Build().target.data), Build({'id': 2}).target.data['id'])\n"
        ),
    }


REJECTED = {
    "generic_none_union": ({
        "main.py": "from api import Marker\nfrom entries import Entry\n\n\nclass Tagged(Marker[Entry]):\n    pass\n\n\nclass Empty(Marker[None | None]):\n    pass\n\n\nprint(Tagged().code(), Empty().code(), Entry(7).value)\n",
        "api.py": "from typing import Generic, TypeVar\n\n\nT = TypeVar(\"T\")\n\n\nclass Marker(Generic[T]):\n    def code(self) -> int:\n        return 40\n",
        "entries.py": "from dataclasses import dataclass\n\n\n@dataclass\nclass Entry:\n    value: int\n",
    }, "the base must be a known fixed-layout class"),
    "generic_replacement_class": ({
        "main.py": "from api import Marker\nfrom entries import Entry\n\n\nclass Tagged(Marker[Entry]):\n    pass\n\n\nclass Empty(Marker[None]):\n    pass\n\n\nprint(Tagged().code(), Empty().code(), Entry(7).value)\n",
        "api.py": "from typing import Generic, TypeVar\n\n\nT = TypeVar(\"T\")\n\n\nclass Marker(Generic[T]):\n    def code(self) -> int:\n        return 40\n",
        "entries.py": "from dataclasses import dataclass\n\n\n@dataclass(slots=True)\nclass Entry:\n    value: int\n",
    }, "the base must be a known fixed-layout class"),
    "exception_import_outside_handler": ({
        "main.py": "from parcel.faults import Missing\nfrom parcel.loader import load\n\nprint(load(False))\ntry:\n    print(load(True))\nexcept Missing as error:\n    print(str(error), str(error.__cause__))\n",
        "parcel/__init__.py": "",
        "parcel/faults.py": "print(\"loading exceptions\")\n\n\nclass Missing(ValueError):\n    pass\n",
        "parcel/loader.py": "def load(fail: bool) -> int:\n    try:\n        if fail:\n            raise OSError(\"cause\")\n    except OSError as exc:\n        from .faults import Missing as Problem\n        raise Problem(\"missing\") from exc\n    raise Problem(\"outside\")\n",
    }, "Problem has no fixed native implementation"),
    "exception_import_in_protected": ({
        "main.py": "from parcel.faults import Missing\nfrom parcel.loader import load\n\nprint(load(False))\ntry:\n    print(load(True))\nexcept Missing as error:\n    print(str(error), str(error.__cause__))\n",
        "parcel/__init__.py": "",
        "parcel/faults.py": "print(\"loading exceptions\")\n\n\nclass Missing(ValueError):\n    pass\n",
        "parcel/loader.py": "def load(fail: bool) -> int:\n    try:\n        from .faults import Missing as Problem\n        if fail:\n            raise Problem(\"missing\")\n    except ImportError:\n        return 0\n    return 19\n",
    }, "unsupported statement"),
    "listdir_fd": ({
        "main.py": "import os as fs\nfs.listdir(3)\n",
    }, "File descriptors are unsupported"),
    "bisect_accelerator_shadow": ({
        "main.py": "import bisect\nprint(bisect.bisect_right([1, 2, 2], 2))\n",
        "_bisect.py": "def bisect_right(a, x): return 1234\n",
    }, 'standard-library shadowing is unsupported: "_bisect"'),
    "concurrent_initialization": ({
        "main.py": "import concurrent.futures\n",
    }, "requires runtime import initialization"),
    "unused_optional_import": ({
        "main.py": "import helper\n",
        "helper.py": "try:\n    import sys\nexcept ImportError:\n    sys = None\n",
    }, "helper.py:1:1: Imre: optional imports have no native lowering"),
    "optional_from_import": ({
        "main.py": "try:\n    from os.path import basename\nexcept ImportError:\n    basename = None\n",
    }, "optional imports have no native lowering"),
    "wildcard_import": ({
        "main.py": "from helper import *\n", "helper.py": HELPER,
    }, "wildcard imports require runtime binding"),
    "pkgutil_get_data_preserves_imported_contract": ({
        "main.py": (
            "import pkgutil\nimport scores\n"
            "data = pkgutil.get_data('observedpkg', 'one.txt')\n"
            "print(scores.score('wrong'))\n"
        ),
        "scores.py": "def score(value: int) -> int:\n    return value\n",
        "observedpkg/__init__.py": "pass\n",
        "observedpkg/one.txt": "payload\n",
    }, "expected int, got str"),
    "pkgutil_get_data_checks_argument": ({
        "main.py": "from pkgutil import get_data as read\nread(1, 'resource')\n",
    }, "pkgutil.get_data has no fixed native implementation"),
    "pkgutil_get_data_checks_result": ({
        "main.py": "import pkgutil as tools\nstatus: int = tools.get_data('unknown', 'resource')\n",
    }, "expected int, got bytes | None"),
    "pkgutil_get_data_preserves_assignment": ({
        "main.py": "import pkgutil\npkgutil.get_data('unknown', 'resource')\nstatus: int = True\n",
    }, "expected int, got bool"),
    "wraps_preserves_imported_return": ({
        "main.py": WRAPPED_MEASURE,
        "scores.py": "def measure() -> int:\n    return 'bad'\n",
    }, "scores.py:2:12: Imre: expected int, got str"),
    "futures_does_not_activate_unused_calendar": ({
        "features.py": "import calendar\nimport concurrent.futures\n",
        "main.py": "import features\ndef scale(x: float) -> float: return 1.5 * x\nprint(scale(2.5))\n",
    }, "requires runtime import initialization"),
    "futures_requires_initializer": ({
        "main.py": "from concurrent.futures import Future\nprint(7)\n",
    }, "concurrent.futures requires runtime import initialization"),
    "unused_source_loader_preserves_typed_call": ({
        "scores.py": "def take(value: int) -> int: return value\n",
        "main.py": (
            "from importlib.abc import SourceLoader as Loader\n"
            "from scores import take\n"
            "def unused() -> int: return take('x')\n"
            "print(take(7))\n"
        ),
    }, "main.py:3:34: Imre: expected int, got str"),
    "unused_reload_preserves_typed_call": ({
        "scores.py": "def take(value: int) -> int: return value\n",
        "main.py": (
            "from importlib import reload\n"
            "from scores import take\n"
            "def unused() -> int: return take('x')\n"
            "print(take(7))\n"
        ),
    }, "expected int, got str"),
    "reload_needs_a_module_object": ({
        "scores.py": "def take(value: int) -> int: return value\n",
        "main.py": (
            "import importlib, scores\n"
            "def unused() -> None: importlib.reload(scores)\n"
            "print(scores.take(7))\n"
        ),
    }, "importlib.reload has no fixed native implementation"),
    "decimal_float_preserves_typed_call": ({
        "main.py": (
            "from decimal import Decimal\n"
            "def convert(value: Decimal) -> float: return float(value)\n"
            "def typed(n: int) -> int: return n\n"
            "def unused() -> int: return typed('wrong')\n"
            "print(convert(Decimal('1.25')))\n"
        ),
    }, "main.py:4:35: Imre: expected int, got str"),
    "clock_lookup_preserves_typed_call": ({
        "main.py": "import time\n" + HELPER + "f('wrong')\nprint(getattr(time, 'monotonic_ns')())\n",
    }, "expected int, got str"),
    "unused_strptime_preserves_typed_call": ({
        "main.py": "from time import strptime\n" + HELPER + "f('wrong')\n",
    }, "expected int, got str"),
    "frozen_importer_preserves_typed_call": ({
        "scores.py": "def take(value: int) -> int: return value\n",
        "main.py": (
            "from importlib.machinery import FrozenImporter\n"
            "from scores import take\n"
            "if False: FrozenImporter.find_spec('stat')\n"
            "print(take('x'))\n"
        ),
    }, "main.py:4:12: Imre: expected int, got str"),
    "builtin_importer_preserves_typed_call": ({
        "scores.py": "def take(value: int) -> int: return value\n",
        "main.py": (
            "from importlib.machinery import BuiltinImporter\n"
            "from scores import take\n"
            "if False: BuiltinImporter.find_spec('errno')\n"
            "print(take('x'))\n"
        ),
    }, "main.py:4:12: Imre: expected int, got str"),
    "methodcaller_preserves_typed_call": ({
        "main.py": (
            "from operator import methodcaller\n"
            "def typed(n: int) -> int: return n\n"
            "print(methodcaller('upper')('ok'))\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "unused_is_tracked_preserves_typed_call": ({
        "main.py": "from gc import is_tracked\n" + HELPER + "f('wrong')\n",
    }, "expected int, got str"),
    "later_is_tracked_preserves_missing_argument": ({
        "main.py": "from gc import is_tracked\n" + HELPER + "f()\nprint(is_tracked([]))\n",
    }, "missing required argument"),
    "unused_isclose_preserves_typed_call": ({
        "main.py": (
            "from math import isclose\n"
            "def typed(n: int) -> int: return n\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "isclose_call_preserves_typed_call": ({
        "main.py": (
            "from math import isclose\n"
            "def typed(n: int) -> int: return n\n"
            "print(isclose(1, 1))\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "unused_float_info_preserves_typed_call": ({
        "main.py": (
            "from sys import float_info\n"
            "def typed(n: int) -> int: return n\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "float_info_field_preserves_typed_call": ({
        "main.py": (
            "from sys import float_info\n"
            "def typed(n: int) -> int: return n\n"
            "print(float_info.mant_dig)\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "generator_local_keeps_typed_call": ({
        "helper.py": (
            "def values():\n"
            "    def pair(left, right): return left + right\n"
            "    yield pair(2, 3)\n"
            "def typed(n: int) -> int: return n\n"
        ),
        "main.py": "from helper import values, typed\nprint(next(values()))\ntyped('wrong')\n",
    }, "main.py:3:7: Imre: expected int, got str"),
    "leading_mixin_preserves_assignment_check": ({
        "helper.py": "def invalid() -> int:\n    value: int = 'wrong'\n    return value\n",
        "main.py": (
            "from helper import invalid\n"
            "class Methods:\n    def extra(self) -> int: return 1\n"
            "class Storage:\n    def __init__(self, n: int): self.x = n\n"
            "class Child(Methods, Storage): pass\n"
            "print(Child(3).extra())\n"
        ),
    }, "expected int, got str"),
    "second_base_shadows_field": ({
        "main.py": (
            "from typing import ClassVar\n"
            "class Storage:\n    value: int\n    def __init__(self, x: int): self.value = x\n"
            "class Cache:\n    value: ClassVar[list[int]] = [1]\n"
            "class Both(Storage, Cache): pass\n"
        ),
    }, "multiple independent base classes"),
    "second_base_with_cooperative_method": ({
        "main.py": (
            "class Storage:\n    def read(self) -> int: return 3\n"
            "class Cache:\n    values = [1]\n"
            "    def get(self) -> int: return super().read()\n"
            "class Both(Storage, Cache): pass\n"
        ),
    }, "super() needs a known parent descriptor"),
    "second_base_constructor_override": ({
        "main.py": (
            "class Root:\n    def __init__(self, x: int): self.x = x\n"
            "class Left(Root): pass\n"
            "class Right(Root):\n    def __init__(self, x: int): super().__init__(x + 1)\n"
            "class Both(Left, Right): pass\n"
            "print(Both(1).x)\n"
        ),
    }, "multiple independent base classes are unsupported"),
    "second_base_has_storage": ({
        "main.py": (
            "class Left:\n    def __init__(self, x: int): self.left = x\n"
            "class Right:\n    def __init__(self, y: int): self.right = y\n"
            "class Both(Left, Right): pass\n"
        ),
    }, "multiple independent base classes"),
    "math_lcm_preserves_typed_call": ({
        "main.py": (
            "from math import lcm\n"
            "def typed(n: int) -> int: return n\n"
            "print(lcm(6, 10))\n"
            "typed('wrong')\n"
        ),
    }, "main.py:4:7: Imre: expected int, got str"),
    "math_constants_preserve_typed_call": ({
        "main.py": (
            "from math import e, inf, nan, pi, tau\n"
            "def typed(value: int) -> int: return value\n"
            "print(inf, pi)\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "inspect_isdatadescriptor_preserves_typed_call": ({
        "main.py": (
            "from inspect import isdatadescriptor\n"
            "def typed(n: int) -> int: return n\n"
            "print(isdatadescriptor(property()))\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "inspect_classify_class_attrs_preserves_typed_call": ({
        "main.py": (
            "from inspect import classify_class_attrs\n"
            "class Subject: pass\n"
            "def typed(n: int) -> int: return n\n"
            "classify_class_attrs(Subject)\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "urlopen_keeps_typed_call_check": ({
        "main.py": (
            "from urllib.request import urlopen\n"
            "def typed(n: int) -> int: return n\n"
            "print(urlopen('data:,hello').read())\n"
            "print(typed('wrong'))\n"
        ),
    }, "expected int, got str"),
    "locale_char_max_keeps_unused_function_checked": ({
        "main.py": LOCALE_CHAR_MAX.format(argument="'wrong'"),
    }, "expected int, got str"),
    "locale_formatting_keeps_earlier_function_checked": ({
        "main.py": LOCALE_FORMAT.format(argument="'wrong'"),
    }, "expected int, got str"),
    "unused_randbytes_preserves_typed_call": ({
        "main.py": (
            "from random import randbytes\n"
            "def typed(n: int) -> int: return n\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "email_message_from_bytes_preserves_typed_call": ({
        "main.py": (
            "from email import message_from_bytes\n"
            "def typed(n: int) -> int: return n\n"
            "message_from_bytes(b'body')\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "randbytes_call_preserves_typed_call": ({
        "main.py": (
            "from random import randbytes\n"
            "def typed(n: int) -> int: return n\n"
            "randbytes(5)\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "fma_preserves_typed_arguments": ({
        "main.py": (
            "from math import fma\n"
            "def typed(n: int) -> int: return n\n"
            "fma(1.0, 2.0, 3.0)\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "function_wildcard": ({
        "main.py": "def invalid():\n    from helper import *\n", "helper.py": HELPER,
    }, "SyntaxError: import * only allowed at module level"),
    "warning_scope_keeps_call_contracts": ({
        "main.py": (
            "import warnings\n"
            "def identity(n: int) -> int: return n\n"
            "with warnings.catch_warnings(record=True):\n    identity('wrong')\n"
        ),
    }, "invalid-argument-type"),
    "class_wildcard": ({
        "main.py": "class Invalid:\n    from helper import *\n", "helper.py": HELPER,
    }, "SyntaxError: import * only allowed at module level"),
    "unused_resource_reader_keeps_return_check": ({
        "main.py": "from importlib.readers import MultiplexedPath\ndef wrong() -> int: return 'bad'\nwrong()\n",
    }, "int"),
    "glob_preserves_typed_call": ({
        "main.py": "import glob\nfrom scores import score\nprint(glob.translate('*.py'), score)\n",
        "scores.py": "def take(n: int) -> int: return 7\nscore = take('x')\n",
    }, "expected int, got str"),
    "type_checking_only_export": ({
        "main.py": "from helper import token\n",
        "helper.py": "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    token = 3\n",
    }, 'has no static binding "token"'),
    "weakref_of_imported_value_struct": ({
        "records.py": "from imre import struct as layout\n@layout\nclass Point:\n    x: float\n",
        "main.py": "from records import Point\nfrom weakref import ref\nref(Point(1.0))\n",
    }, "unsupported sealed standard-library export weakref.ref"),
    "deque_repr_checks_receiver_expression": ({
        "main.py": (
            "from collections import deque\ndef queue(n: int) -> int:\n    return n\n"
            "deque.__repr__(queue('wrong'))\n"
        ),
    }, "expected int, got str"),
    "shutdown_keeps_checked_initializer": ({
        "main.py": (
            "from logging import shutdown as finish\nresult = finish()\n"
            "invalid: int = 'wrong'\nprint(invalid)\n"
        ),
    }, "expected int"),
    "shutdown_with_supplied_weak_refs_requires_object_imports": ({
        "main.py": (
            "import logging, weakref\nhandler = logging.NullHandler()\n"
            "logging.shutdown(handlerList=[weakref.ref(handler)])\n"
        ),
    }, "native lowering of logging.shutdown supports only the no-argument form"),
    "saved_deque_repr_keeps_checked_calls": ({
        "main.py": (
            "from collections import deque\ndef identity(n: int) -> int:\n    return n\n"
            "render = deque.__repr__\nrender(deque([1]))\nidentity('wrong')\n"
        ),
    }, "main.py:6:10: Imre: expected int, got str"),
    "handler_names_preserves_assignment": ({
        "main.py": (
            "from logging import getHandlerNames\ndef run() -> None:\n"
            "    names = getHandlerNames()\n    print('handler' in names)\n"
            "    value: int = 'wrong'\n    print(value)\nrun()\n"
        ),
    }, "expected int, got str"),
    "pkgutil_resolve_name_preserves_checked_calls": ({
        "main.py": (
            "from pkgutil import resolve_name\n"
            "def take(n: int) -> int:\n    return n\n"
            "print(resolve_name('builtins:int'), take('wrong'))\n"
        ),
    }, "main.py:4:42: Imre: expected int, got str"),
    "platform_iot_preserves_checked_calls": ({
        "main.py": (
            "import helper\ndef typed(value: int) -> int:\n    return value + 1\n"
            "print(helper.win32_is_iot(), typed('wrong'))\n"
        ),
        "helper.py": "from platform import win32_is_iot\n",
    }, "main.py:4:36: Imre: expected int, got str"),
    "unused_queue_listener_preserves_assignment": ({
        "main.py": (
            "from logging.handlers import QueueListener\ndef run() -> None:\n"
            "    value: int = 'wrong'\n    print(value)\nrun()\n"
        ),
    }, "expected int, got str"),
    "saved_queue_handler_preserves_checked_calls": ({
        "main.py": (
            "from logging.handlers import QueueHandler as Handler\ndef take(n: int) -> None:\n    print(n)\n"
            "def run() -> None:\n    constructor = Handler\n    print(constructor.__name__)\n"
            "    take('wrong')\nrun()\n"
        ),
    }, "main.py:7:10: Imre: expected int, got str"),
    "unused_chdir_preserves_checked_calls": ({
        "main.py": "from os import chdir\ndef path(n: int) -> int:\n    return n\npath('wrong')\n",
    }, "expected int, got str"),
    "posix_chdir_checks_path": ({
        "main.py": "from posix import chdir as cd\ndef path(n: int) -> int:\n    return n\ncd(path=path('wrong'))\n",
    }, "main.py:4:14: Imre: expected int, got str"),
    "captured_chdir_keeps_callback_checks": ({
        "main.py": (
            "from os import chdir\ndef path(n: int) -> int:\n    return n\n"
            "move = chdir\nmove('.')\npath('wrong')\n"
        ),
    }, "main.py:6:6: Imre: expected int, got str"),
    "captured_chdir_checks_nested_missing_argument": ({
        "main.py": (
            "from os import chdir\ndef path(n: int) -> str:\n    return '.'\n"
            "move = chdir\nmove(path())\n"
        ),
    }, "missing-argument"),
    "captured_chdir_checks_user_keyword": ({
        "main.py": (
            "from os import chdir\ndef path(n: int = 0) -> int:\n    return n\n"
            "move = chdir\nmove('.')\npath(typo=1)\n"
        ),
    }, "main.py:6:6: Imre: unexpected keyword argument \"typo\""),
    "captured_chdir_preserves_callable_parameter": ({
        "main.py": (
            "from os import chdir\nfrom typing import Callable\n"
            "def invoke(cb: Callable[[int], int]) -> int:\n"
            "    move = chdir\n    move('.')\n    return cb('wrong')\n"
            "def identity(n: int) -> int:\n    return n\nprint(invoke(identity))\n"
        ),
    }, "main.py:6:15: Imre: expected int, got str"),
    "chdir_keeps_subsequent_checks": ({
        "main.py": "import os\ndef path(n: int) -> int:\n    return n\nos.chdir('.')\npath('wrong')\n",
    }, "expected int, got str"),
    "struct_clearcache_preserves_typed_call": ({
        "scores.py": "def take(value: int) -> int: return value\n",
        "main.py": (
            "from struct import _clearcache as clear\nfrom scores import take\n"
            "def unused() -> int: return take('x')\nclear()\n"
        ),
    }, "expected int, got str"),
    "unready_partial_function": ({
        "main.py": "import pkg.parent\n",
        "pkg/__init__.py": "",
        "pkg/parent.py": "def ready() -> int:\n    return 1\nfrom . import child\ndef later() -> int:\n    return 42\n",
        "pkg/child.py": "from .parent import later\nprint(later())\n",
    }, "has no static binding \"later\""),
    "unready_partial_attribute": ({
        "main.py": "import pkg.parent\n", "pkg/__init__.py": "",
        "pkg/parent.py": "from . import child\ndef later(n: int) -> int:\n    return n + 1\n",
        "pkg/child.py": "from . import parent\nprint(parent.later(41))\n",
    }, 'may use "later" before the definition at '),
    "partial_child_custom_getattr": ({
        "main.py": "import pkg.http\n",
        "pkg/__init__.py": "def __getattr__(name: str) -> str:\n    print(name)\n    return \"custom\"\n",
        "pkg/http.py": "import pkg.child as child\n",
        "pkg/child.py": "from . import http as partial\nprint(\"child finished\")\n",
    }, "cannot resolve \"pkg.http\" without calling the package's __getattr__"),
    "package_hook_can_hide_child": ({
        **PLUGIN_FILES,
        "main.py": "from plugins import ext\n",
    }, "cannot resolve \"plugins.ext\" without calling the package's __getattr__"),
    "from_import_checks_module_path": ({
        "plugin.py": (
            "version = 3\n"
            "def __getattr__(name: str) -> int:\n"
            "    print('missing', name)\n"
            "    return 0\n"
        ),
        "main.py": "from plugin import version\nprint(version)\n",
    }, "from-import checks \"plugin\" for __path__, which may call the module's __getattr__"),
    "builtin_attribute_hides_child": ({
        "pkg/__init__.py": "",
        "pkg/__repr__.py": "print('loaded formatter')\n",
        "main.py": "from pkg import __repr__\n",
    }, '"__repr__" is a builtin module attribute of "pkg"'),
    "unpublished_class_in_same_fromlist": ({
        "main.py": "import pkg\n",
        "pkg/__init__.py": "from .api import Item as Published, child\n",
        "pkg/api/__init__.py": "from .origin import Item\n",
        "pkg/api/origin.py": "class Item:\n    pass\n",
        "pkg/api/child.py": "from pkg import Published\n",
    }, 'cyclic import through "pkg"'),
    "decorated_partial_function": ({
        "main.py": "import pkg.parent\n",
        "pkg/__init__.py": "",
        "pkg/parent.py": "from functools import cache\n@cache\ndef earlier() -> int:\n    return 42\nfrom . import child\n",
        "pkg/child.py": "from .parent import earlier\nprint(earlier())\n",
    }, "cyclic import through \"pkg.parent\""),
    "partial_source_value": ({
        "main.py": "import pkg.parent\n",
        "pkg/__init__.py": "",
        "pkg/parent.py": "answer = 42\nfrom . import child\n",
        "pkg/child.py": "from .parent import answer\nprint(answer)\n",
    }, "cyclic import through \"pkg.parent\""),
    "private_textwrap_module": ({"main.py": "import __imre_textwrap_wrapper__\n"}, "private textwrap implementation"),
    "private_textwrap_helper": ({"main.py": "from textwrap import _chunk_text\n"}, "unsupported sealed standard-library export textwrap._chunk_text"),
    "unsupported_stdlib": ({"main.py": "import turtle\n"}, 'unsupported standard-library import "turtle"'),
    "html_unescape": ({"main.py": "from html import unescape\n"}, 'unsupported standard-library import "html.unescape"'),
    "html_qualified_unescape": (
        {"main.py": "import html as h\nh.unescape('&amp;')\n"},
        "unsupported module member `html.unescape`",
    ),
    "html_unescape_value": (
        {"main.py": "import html as h\nunescape = h.unescape\n"},
        "unsupported module member `html.unescape`",
    ),
    "html_parser": ({"main.py": "import html.parser\n"}, 'unsupported standard-library import "html.parser"'),
    "missing": ({"main.py": "import missing_dependency\n"}, "cannot resolve first-party"),
    "dynamic": ({"main.py": '__import__("helper")\n', "helper.py": HELPER}, "__import__ has no fixed native implementation"),
    "unused_import_builtin_keeps_checked_import": ({
        "main.py": '__import__("helper")\nif False:\n    unused = __import__\n',
        "helper.py": HELPER,
    }, "__import__ has no fixed native implementation"),
    "nested": ({"main.py": "def f() -> None:\n    import math\nf()\n"}, "unsupported"),
    "conditional_missing_export": ({
        "main.py": "from helper import chosen\n",
        "helper.py": "if False:\n    def chosen():\n        return 1\n",
    }, "no static binding"),
    "conditional_uninitialized_export": ({
        "main.py": "from helper import selected\n",
        "helper.py": "if True:\n    selected: int\nelse:\n    selected = 1\n",
    }, 'no static binding "selected"'),
    "inspect_descriptor_doc_preserves_typed_call": ({
        "main.py": (
            "from inspect import getdoc, ismemberdescriptor\n"
            "def typed(n: int) -> int: return n\n"
            "getdoc(int)\n"
            "ismemberdescriptor(int)\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "float_fromhex_preserves_uncalled_argument_check": ({
        "main.py": (
            "def typed(n: int) -> int: return n\n"
            "def helper() -> float: return float.fromhex('0x1p0')\n"
            "def unused() -> int: return typed('wrong')\n"
        ),
    }, "main.py:3:35: Imre: expected int, got str"),
    "namedtuple_descriptor_preserves_typed_call": ({
        "main.py": (
            "from collections import namedtuple\n"
            "Point = namedtuple('Point', 'x y')\n"
            "field = Point.x\n"
            "def typed(n: int) -> int: return n + 1\n"
            "typed('wrong')\n"
        ),
    }, "invalid-argument-type"),
    "namedtuple_descriptor_shadowed_by_parameter": ({
        "main.py": (
            "from collections import namedtuple\n"
            "Point = namedtuple('Point', 'x y')\n"
            "def read(Point: int) -> int: return Point.x\n"
            "print(read(5))\n"
        ),
    }, "rebinding a builtin, definition, or imported module"),
    "namedtuple_descriptor_shadowed_by_comprehension_target": ({
        "main.py": (
            "from collections import namedtuple\n"
            "Point = namedtuple('Point', 'x')\n"
            "print([1 for _ in [0] if Point.x for Point in [3]])\n"
        ),
    }, "comprehension local may be uninitialized on this path"),
    "namedtuple_module_shadowed_by_parameter": ({
        "points.py": "from collections import namedtuple\nPoint = namedtuple('Point', 'x y')\n",
        "main.py": (
            "import points\n"
            "def read(points: int) -> int: return points.Point.x\n"
            "print(read(5))\n"
        ),
    }, "field access requires a fixed class instance"),
    "unused_bad_type": ({"main.py": IMPORT, "helper.py": HELPER + 'def unused() -> int:\n    return "wrong"\n'}, "helper.py"),
    "unused_traceback_import": ({
        "main.py": "import helper\n",
        "helper.py": "import traceback as tb\ndef bad() -> int:\n    return 'wrong'\n",
    }, "expected int, got str"),
    "unused_traceback_formatter": ({
        "main.py": "from helper import bad\nprint(bad())\n",
        "helper.py": "from traceback import format_exc\ndef bad() -> int:\n    return 'wrong'\n",
    }, "expected int, got str"),
    "traceback_print_list_preserves_typed_call": ({
        "main.py": (
            "from traceback import print_list\n"
            "def typed(n: int) -> int: return n\n"
            "print_list([])\n"
            "typed('wrong')\n"
        ),
    }, "main.py:4:7: Imre: expected int, got str"),
    "live_traceback_and_invalid_return": ({
        "main.py": "from helper import bad, render\nprint(render())\nprint(bad())\n",
        "helper.py": "import traceback as tb\ndef render():\n    return tb.format_exc()\ndef bad() -> int:\n    return 'wrong'\n",
    }, "invalid-explicit-return"),
    "unused_lzma_exports_preserve_typed_call": ({
        "main.py": (
            "from lzma import decompress, LZMAError, FORMAT_AUTO, FORMAT_XZ, FORMAT_ALONE\n"
            "def typed(n: int) -> int: return n\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "lzma_decompress_preserves_typed_call": ({
        "main.py": (
            "from lzma import decompress\n"
            "def typed(n: int) -> int: return n\n"
            "decompress(b']\\x00\\x00\\x80\\x00\\xff\\xff\\xff\\xff\\xff\\xff\\xff\\xff\\x00\\x83\\xff\\xfb\\xff\\xff\\xc0\\x00\\x00\\x00')\n"
            "typed('wrong')\n"
        ),
    }, "expected int, got str"),
    "unused_unsupported": ({"main.py": IMPORT, "helper.py": HELPER + 'def unused() -> int:\n    return eval("1")\n'}, "helper.py:4:12: Imre: builtins.eval cannot execute Python source at runtime"),
    "inactive_guard": ({"main.py": IMPORT, "helper.py": HELPER + 'if __name__ == "__main__":\n    eval("1")\n'}, "helper.py:4:5: Imre: builtins.eval cannot execute Python source at runtime"),
    "wrong_imported_argument": ({"main.py": 'from helper import f\nprint(f("wrong"))\n', "helper.py": HELPER}, "int"),
    "cycle": ({"main.py": "import first\n", "first.py": "import second\n", "second.py": "import first\n"}, "cyclic import"),
    "relative_beyond_root": ({"main.py": "from .helper import f\n", "helper.py": HELPER}, "relative import"),
    "local_module_shadow": ({"main.py": "import helper\ndef g() -> None:\n    helper = 1\n", "helper.py": HELPER}, "rebinding"),
    "module_rebinding": ({"main.py": "from helper import f\ndef f(value: int) -> int:\n    return value\n", "helper.py": HELPER}, "cannot be rebound"),
    "child_reexport_keeps_call_diagnostic": ({
        "pkg/__init__.py": "from .label import label\n",
        "pkg/label.py": "label = 'version'\n",
        "scores.py": "def take(x: int) -> int: return x\ndef unused() -> int: return take('x')\n",
        "main.py": "from pkg import label\nimport scores\nfrom importlib import import_module\nprint(import_module(label))\n",
    }, "expected int, got str"),
    "cached_target_early_alias": ({
        "main.py": "import pkg.parent\n", "pkg/__init__.py": "", "pkg/child.py": HELPER,
        "pkg/parent.py": "from . import child\nvalue = late(1)\nfrom .child import f as late\n",
    }, 'may use "late" before the import on line 3 runs'),
    "default_factory_before_import": (
        build_before_import(""),
        'may use "Artifact" before the import on line 11 runs',
    ),
    "field_conversion_before_import": (
        build_before_import("{'id': 1}"),
        'may use "Artifact" before the import on line 11 runs',
    ),
    "copy_before_asdict_import": ({
        "main.py": (
            "from dataclasses import dataclass\n"
            "from typing import Self\n"
            "@dataclass(frozen=True)\n"
            "class Options:\n"
            "    jobs: int = 1\n"
            "    def copy(self, **changes) -> Self:\n"
            "        return type(self)(**{**asdict(self), **changes})\n"
            "class Defaults: jobs = Options().copy(jobs=2).jobs\n"
            "from dataclasses import asdict\n"
            "print(Defaults.jobs)\n"
        ),
    }, 'may use "asdict" before the import on line 9 runs'),
    "cached_target_early_alias_through_function": ({
        "main.py": "import pkg.parent\n", "pkg/__init__.py": "", "pkg/child.py": HELPER,
        "pkg/parent.py": ("from . import child\ndef read() -> int:\n    return late(1)\n"
                          "value = read()\nfrom .child import f as late\n"),
    }, 'may use "late" before the import on line 5 runs'),
    "unpublished_child_attribute": ({
        "main.py": "import pkg.child\n", "pkg/__init__.py": "", "pkg/other.py": "",
        "pkg/child.py": "import pkg\n" + HELPER + "observed = pkg.child.f(1)\nfrom . import other\n",
    }, 'may use "pkg.child" before the module finishes importing'),
    "entry_reads_late_intrinsic": ({
        "main.py": (
            '__all__ = ("A",)\nimport sys\ndef read(): return math.pi\n'
            'class A:\n    value = read()\nimport math\nprint(A.value)\n'
        ),
    }, 'may use "math" before the import on line 6 runs'),
    "intrinsic_changes_between_calls": ({
        "main.py": "import scores\nprint(scores.First.value, scores.read())\n",
        "scores.py": (
            "def read(): return complex(1.8)\n"
            "class First:\n    value = read()\n"
            "from math import floor as complex\n"
        ),
    }, 'may use "complex" before the import on line 4 runs'),
    "class_initializer_calls_before_import": ({
        "main.py": "import scores\nprint(scores.First.value, scores.read())\n",
        "scores.py": SCORE_DEFAULT + "from math import floor\n",
    }, 'scores.py:5:1: Imre: this statement may use "floor" before the import on line 7 runs'),
    "module_loaded_before_alias": ({
        "main.py": "import backend\nimport config\nprint(config.Summary.label)\n",
        "backend.py": "def text(): return 'ready'\n",
        "config.py": (
            "def report(): return ops.text()\n"
            "class Summary: label = report()\n"
            "import backend as ops\n"
        ),
    }, 'may use "ops" before the import on line 3 runs'),
    "computed_entry_prefix": ({"main.py": "label = str(7)\nimport sys\n"}, "imports must precede"),
    "entry_import_overwrite": ({"main.py": "sys = 3\nimport sys\n"}, "cannot be rebound"),
    "late_future": ({"main.py": "name = 'hi'\nfrom __future__ import division\n"}, "beginning of the file"),
    "future_feature_value": ({"main.py": "from __future__ import division as feature\nprint(feature)\n"}, "feature object"),
    "rebound_format_template": ({
        "main.py": 'template = "{}"\nimport sys\ntemplate = "{0!r}"\nprint(template.format("x"))\n',
    }, "literal template"),
    "imports_after_execution": ({"main.py": "print(1)\nimport helper\n", "helper.py": HELPER}, "imports must precede"),
    "guard_reads_later_import": ({"main.py": "import helper\n", "helper.py": 'if __name__ == "helper":\n    raise ValueError(message)\nfrom child import message\n', "child.py": 'message = "late"\n'}, "imports must precede"),
    "module_computed_before_import": ({
        "main.py": "import helper\n", "helper.py": "labels = str(7)\nimport os\n",
    }, "imports must precede"),
    "module_rebound_before_import": ({
        "main.py": "import helper\n", "helper.py": "labels = [1]\nlabels = [2]\nimport os\n",
    }, "imports must precede"),
    "library_computed_before_import": ({"main.py": "import package\n", "package/__init__.py": "metadata = str(7)\nfrom .child import f\n", "package/child.py": HELPER}, "imports must precede"),
    "invalid_call_after_imported_initializer": ({
        "feature.py": "def require(enabled: bool):\n    if not enabled: raise RuntimeError('unavailable')\n",
        "main.py": "import feature\nfeature.require(True)\ndef typed(value: int) -> int: return value\ntyped('bad')\n",
    }, "expected int, got str"),
    "later_definition_keeps_external_signature": ({
        "main.py": ORDERED_DEFINITIONS,
        "helper.py": HELPER + "def dormant(value: complex) -> complex: return value + 1j\n",
    }, "unsupported exact type annotation"),
    "later_definition_keeps_scalar_argument": ({
        "main.py": ORDERED_DEFINITIONS + "scale('bad')\n",
        "helper.py": HELPER,
    }, "expected int, got str"),
    "missing_installed_root": ({
        "main.py": "from invoice_rates.lookup import rate\nprint(rate(7))\n",
    }, "--extension-path DIRECTORY"),
    "missing_namespace_child": ({"main.py": "import package.missing\n", "package/child.py": HELPER}, "cannot resolve first-party module"),
    "namespace_preserves_annotation": ({
        "main.py": "import helper\n",
        "space/child.py": "value = 3\n",
        "helper.py": "from space.child import value\ndef result() -> int:\n    return 'wrong'\nresult()\n",
    }, "expected int, got str"),
    "previously_bound_child": ({
        "main.py": "import package\n",
        "package/__init__.py": "from . import token\nfrom .token import token\n",
        "package/token.py": "token = 42\n",
    }, "cannot be rebound"),
    "child_overwrites_definition": ({"main.py": "import package.child\n", "package/__init__.py": "def child() -> int:\n    return 1\n", "package/child.py": HELPER}, "overwrite"),
    "entry_self_import": ({"main.py": "import main\n"}, "entry module"),
    "reserved_alias": ({"main.py": "from helper import f as int\n", "helper.py": HELPER}, "reserved"),
    "builtin_changes_between_calls": ({
        "helper.py": "def size(s: str) -> int: return len(s)\n",
        "main.py": (
            "from helper import size\n"
            "def read() -> int: return ord('B')\n"
            "print(read())\n"
            "ord = size\n"
            "print(read())\n"
        ),
    }, 'may read "ord" before its module assignment runs'),
    "late_class_alias_chain": ({
        "main.py": (
            "class Status:\n    label = 'ready'\n"
            "Message = Status\n"
            "def text(): return Reply.label\n"
            "def report(): print(text())\n"
            "report()\n"
            "Reply = Message\n"
        ),
    }, 'may read "Reply" before its module assignment runs'),
    "call_before_class_alias_assignment": ({
        "main.py": (
            "from dataclasses import dataclass\n"
            "@dataclass\n"
            "class Letter:\n"
            "    text: str\n"
            "def show(): print(ord('B'))\n"
            "show()\n"
            "ord = Letter\n"
            "show()\n"
        ),
    }, 'may read "ord" before its module assignment runs'),
    "early_package_override": ({
        "main.py": (
            "def report(): print(__package__)\n"
            "report()\n"
            "__package__ = 'worker'\n"
            "report()\n"
        ),
    }, 'may read "__package__" before its module assignment runs'),
    "relative_import_after_package_override": ({
        "main.py": "import jobs\nprint(jobs.LABEL)\n",
        "jobs/__init__.py": "__package__ = 'other'\nfrom .settings import LABEL\n",
        "jobs/settings.py": "LABEL = 'original'\n",
        "other/__init__.py": "",
        "other/settings.py": "LABEL = 'redirected'\n",
    }, "relative import may use a rebound __package__"),
    "clear_package_search_path": ({
        "jobs/__init__.py": "__path__: list[str] = []\n",
        "jobs/worker.py": "NAME = 'local'\n",
        "main.py": "import jobs.worker\nprint(jobs.worker.NAME)\n",
    }, "jobs/__init__.py:1:1: Imre: native modules cannot change __path__"),
    "closure_created_without_builtins": ({
        "main.py": (
            "def count():\n"
            "    def size(): return len('abc')\n"
            "    return size()\n"
            "__builtins__: dict[str, int] = {}\n"
            "try: print(count())\n"
            "except NameError: print('len is unavailable')\n"
        ),
    }, "main.py:4:1: Imre: native modules cannot change __builtins__"),
    "child_import_replaces_builtins": ({
        "jobs/__init__.py": "def count():\n    def size(): return len('abc')\n    return size()\n",
        "jobs/__builtins__.py": "def len(s: str): return 1\n",
        "main.py": "import jobs.__builtins__\nprint(jobs.count())\n",
    }, 'native modules cannot change __builtins__ by importing "jobs.__builtins__"'),
    "class_method_hides_builtin_type": ({
        "main.py": (
            "class C:\n"
            "    @staticmethod\n"
            "    def int(): return 2\n"
            "    origin = int.__module__\n"
            "print(C.origin)\n"
        ),
    }, "the class-local binding 'int' has no native value"),
    "staticmethod_reads_unfinished_class": ({
        "main.py": (
            "class Config:\n"
            "    timeout = 30\n"
            "    @staticmethod\n"
            "    def read(): return Config.timeout\n"
            "    default = read()\n"
            "print(Config.default)\n"
        ),
    }, 'may use "Config" before the definition on line 1 runs'),
    "normalized_reserved_alias": ({"main.py": "from helper import f as ℕone\n", "helper.py": HELPER}, "reserved"),
    "stdlib_shadow": ({"main.py": "import sys\n", "sys.py": HELPER}, "standard-library"),
    "operator_provider_shadow": ({
        "main.py": "import consumer\n",
        "consumer.py": "from _operator import _compare_digest\n",
        "_operator.py": HELPER,
    }, 'shadowing is unsupported: "_operator"'),
    "py_compile_shadow": ({"main.py": "import py_compile\n", "py_compile.py": HELPER}, "unsupported standard-library import \"py_compile\""),
    "fractions_shadow": ({
        "main.py": "import fractions\n", "fractions.py": HELPER,
    }, 'shadowing is unsupported: "fractions"'),
    "fractions_dependency_shadow": ({
        "main.py": "import fractions\n", "numbers.py": HELPER,
    }, 'shadowing is unsupported: "numbers"'),
    "ntpath_shadow": ({
        "main.py": "from helper import parts\nprint(parts())\n",
        "helper.py": "import ntpath\ndef parts(): return ntpath.splitdrive('C:/a')\n",
        "ntpath.py": HELPER,
    }, 'shadowing is unsupported: "ntpath"'),
    "token_shadow": ({"main.py": "import token\n", "token.py": HELPER}, "unsupported standard-library import \"token\""),
    "email_address_parser_unknown_name": ({
        "main.py": "from email._header_value_parser import missing_parser\n",
    }, "unsupported sealed standard-library export"),
    "opcode_shadow": ({"main.py": "import _opcode\n", "_opcode.py": HELPER}, "shadowing"),
    "inspect_shadow_invalid_return": ({
        "main.py": "from inspect import f\nprint(f(2))\n",
        "inspect.py": HELPER + "\ndef uncalled() -> int:\n    return 'wrong'\n",
    }, "expected int, got str"),
    "opcode_unknown_operation": ({"main.py": "from _opcode import not_an_opcode_operation\n"}, "not_an_opcode_operation"),
    "opcode_typed_argument": ({"main.py": "import _opcode as op\ndef text(x: str) -> None:\n    print(x)\ntext(op.ENABLE_SPECIALIZATION)\n"}, "expected str, got int"),
    "unstubbed_builtin_shadow": ({"main.py": "import _types\n", "_types.py": HELPER}, "standard-library"),
    "imported_surrogate": ({"main.py": IMPORT, "helper.py": '"\\ud800"\n' + HELPER}, "surrogate"),
}

ACCEPTED = {
    "parameter_module_shadow": {
        "main.py": """import helper

def read(helper: int) -> int:
    helper += 2
    return helper

class Worker:
    def __init__(self, helper: int) -> None:
        self.value = helper

    def f(self, value: int) -> int:
        return value + self.value

def invoke(helper: Worker) -> int:
    return helper.f(20)

print(helper.f(20), read(5), invoke(Worker(3)), helper.f(20))
""",
        "helper.py": HELPER,
    },
    "static_module_directories": {
        "main.py": """import catalog
import reports
names = dir(catalog)
print(names)
names.append("extra")
print(dir(catalog), "extra" in dir(catalog))
print([k for k in dir(reports) if k[0] != "_"])
""",
        "catalog.py": """from typing import Final
Z: Final = 5
A: Final = 14
_hidden: Final = 99
labels: Final[dict[int, str]] = {}
for key, value in list(globals().items()):
    if type(value) is int:
        labels[value] = key
""",
        "reports.py": """from __future__ import annotations
from typing import Final as Constant
status: Constant = 7
def run() -> int:
    return status
""",
    },
    "directory_from_import": {
        "main.py": "from data.publish import exported\nprint(exported)\n",
        "data/__init__.py": "",
        "data/flags.py": "ON = 1\nOFF = 0\n_hidden = 2\n",
        "data/publish.py": """from . import flags as _flags
exported = [key for key in dir(_flags) if key[0] != "_"] + ["more"]
del _flags
""",
    },
    "local_function_shadow": {
        "main.py": "from helper import f\ndef g() -> None:\n    f = 1\n    print(f)\n\ng()\nprint(f(4))\n",
        "helper.py": HELPER,
    },
    "generic_data_argument": {
        "main.py": (
            "from api import Marker\n"
            "from entries import Entry\n"
            "\n"
            "\n"
            "class Tagged(Marker[Entry]):\n"
            "    pass\n"
            "\n"
            "\n"
            "class Empty(Marker[None]):\n"
            "    pass\n"
            "\n"
            "\n"
            "print(Tagged().code(), Empty().code(), Entry(7).value)\n"
        ),
        "api.py": (
            "from typing import Generic, TypeVar\n"
            "\n"
            "\n"
            "T = TypeVar(\"T\")\n"
            "\n"
            "\n"
            "class Marker(Generic[T]):\n"
            "    def code(self) -> int:\n"
            "        return 40\n"
        ),
        "entries.py": (
            "from dataclasses import dataclass\n"
            "\n"
            "\n"
            "@dataclass\n"
            "class Entry:\n"
            "    value: int\n"
        ),
    },
    "published_exception_in_handler": {
        "main.py": (
            "from parcel.faults import Missing\n"
            "from parcel.loader import load\n"
            "\n"
            "print(load(False))\n"
            "try:\n"
            "    print(load(True))\n"
            "except Missing as error:\n"
            "    print(str(error), str(error.__cause__))\n"
        ),
        "parcel/__init__.py": "",
        "parcel/faults.py": (
            "print(\"loading exceptions\")\n"
            "\n"
            "\n"
            "class Missing(ValueError):\n"
            "    pass\n"
        ),
        "parcel/loader.py": (
            "def load(fail: bool) -> int:\n"
            "    try:\n"
            "        if fail:\n"
            "            raise OSError(\"cause\")\n"
            "    except OSError as exc:\n"
            "        from .faults import Missing as Problem\n"
            "        raise Problem(\"missing\") from exc\n"
            "    return 19\n"
        ),
    },
    "transitive_tuple_extensions": {
        "main.py": "import library\nprint(library.B, library.C, library.repeated)\n",
        "library.py": (
            "from collections import defaultdict\n"
            "A = ('a',)\nB = ('b',) + A\nC = B + ('c',)\nrepeated = B + B\n"
            "D = defaultdict(bool, {'key': True})\n"
        ),
    },
    "conditional": {"main.py": "if False:\n    import math\nprint('done')\n"},
    "parameter_function_shadow": {
        "main.py": "from helper import f\ndef g(f: int) -> int:\n    return f\nprint(g(7))\n",
        "helper.py": HELPER,
    },
    "class_initializer_calls_after_import": {
        "main.py": "import scores\nprint(scores.First.value, scores.read())\n",
        "scores.py": "from math import floor\n" + SCORE_DEFAULT,
    },
    "explicit_field_skips_factory_and_conversion": build_before_import("artifacts.Artifact({'id': 3})"),
    "published_child_before_reexport": {
        "pkg/__init__.py": "from . import bridge\nfrom . import feature\n",
        "pkg/bridge.py": "import pkg.feature\nlabel = pkg.feature.__name__\n",
        "pkg/feature.py": "",
        "main.py": "import pkg\nprint(pkg.bridge.label)\n",
    },
    "explicit_child_with_package_hook": {**PLUGIN_FILES, "main.py": "import plugins.ext\n"},
    "explicit_child_overrides_builtin_attribute": {
        "pkg/__init__.py": "",
        "pkg/__subclasshook__.py": "protocol = 'Reader'\n",
        "main.py": (
            "import pkg.__subclasshook__\n"
            "from pkg import __subclasshook__ as child\n"
            "print(pkg.__subclasshook__.protocol, child.__name__)\n"
        ),
    },
    "class_method_hides_import": {
        "helper.py": "def ord(s: str) -> int: return len(s.encode())\n",
        "main.py": (
            "from helper import ord\n"
            "class Width:\n"
            "    @staticmethod\n"
            "    def ord(s: str) -> int: return len(s)\n"
            "    chars = ord(s='é')\n"
            "print(Width.chars, ord('é'))\n"
        ),
    },
    "override_module_metadata": {
        "jobs/defaults.py": "DESCRIPTION = 'Runtime settings'\n",
        "jobs/__init__.py": (
            '"""Job defaults."""\n'
            "from .defaults import DESCRIPTION\n"
            "print(__package__, __doc__)\n"
            "def describe(): print(__package__, __doc__)\n"
            "__package__ = 'runner.jobs'\n"
            "__doc__ = DESCRIPTION\n"
        ),
        "main.py": (
            "import jobs\n"
            "def main():\n    jobs.describe()\n    print(__package__)\n"
            "__package__ = 'runner'\n"
            "main()\n"
        ),
    },
    "imported_encoding": {"main.py": IMPORT, "helper.py": "# coding: latin1\n" + HELPER},
    "unreached_initializer_local": {
        "main.py": "import child\nprint('after child')\n",
        "child.py": (
            "for item in range(0):\n    pass\n"
            "print('started')\nraise SystemExit(0)\nprint(item)\n"
        ),
    },
    "bisect_native_integer_tuples": {
        "main.py": (FIXTURES.parent / "bisect_int_tuple.py").read_text(),
    },
    "definition_after_execution": {"main.py": ORDERED_DEFINITIONS, "helper.py": HELPER},
    "class_after_execution": {
        "main.py": (
            "value = 1\nprint(value)\n"
            "class Box:\n    field = value\n"
            "value = 2\nprint(Box.field, value)\n"
        ),
    },
    "imported_tabs": {"main.py": IMPORT, "helper.py": "def f(value: int) -> int:\n\treturn value\n"},
    "inspect_shadow": {
        "main.py": "from inspect import f\nprint(f(2))\n",
        "inspect.py": HELPER,
    },
    "locale_typed_char_max": {"main.py": LOCALE_CHAR_MAX.format(argument="1")},
    "imported_leading_method_mixin": {
        "helper.py": (
            "OFFSET = 7\n"
            "class Methods:\n"
            "    def extra(self) -> int: return OFFSET\n"
        ),
        "main.py": (
            "from helper import Methods\n"
            "class Storage:\n"
            "    def __init__(self, n: int): self.number = n\n"
            "    def value(self) -> int: return self.number\n"
            "class Child(Methods, Storage):\n"
            "    def total(self) -> int: return super().extra() + super().value()\n"
            "item = Child(5)\n"
            "print(item.total())\n"
            "print(isinstance(item, Methods))\n"
            "print(isinstance(item, Storage))\n"
        ),
    },
    "imported_method_mixin": {
        "helper.py": (
            "OFFSET = 7\n"
            "class Methods(object):\n"
            "    def common(self) -> int: return 99\n"
            "    def extra(self) -> int: return OFFSET\n"
        ),
        "main.py": (
            "from helper import Methods\n"
            "OFFSET = 200\n"
            "class Storage:\n"
            "    def __init__(self, value: int): self.value = value\n"
            "    def common(self) -> int: return self.value\n"
            "class Child(Storage, Methods): pass\n"
            "class Override(Child):\n"
            "    def extra(self) -> int: return 12\n"
            "def via(m: Methods) -> int: return m.common() + m.extra()\n"
            "print(via(Child(4)))\n"
            "print(via(Override(4)))\n"
            "print(issubclass(Override, Methods))\n"
        ),
    },
    "entry_module_attribute_guard": {
        "feature.py": "import sys\navailable = 'deny' not in sys.argv\nprint('feature loaded')\n",
        "main.py": (
            "import feature\nif not feature.available:\n    raise ValueError('guard fired')\n"
            "def value() -> int:\n    print('initializer')\n    return 17\n"
            "after = value()\ndef read() -> int:\n    return after\nprint(read())\n"
        ),
    },
    "initializing_child_after_reexport": {
        "banner/__init__.py": "from .version import version\n",
        "banner/version.py": "version = 1\n",
        "pkg/__init__.py": "",
        "pkg/middle/__init__.py": "import pkg.middle.leaf as first\nanswer = first.value\n",
        "pkg/middle/leaf.py": "value = 37\n",
        "main.py": "import banner\nimport pkg.middle\nprint(pkg.middle.answer)\n",
    },
    "reexported_child_module": {
        "pkg/__init__.py": "from .middle import middle\n",
        "pkg/middle/__init__.py": "from .. import alternate as middle\n",
        "pkg/middle/last.py": "answer = 41\n",
        "pkg/alternate/__init__.py": "from . import last\n",
        "pkg/alternate/last.py": "answer = 73\n",
        "main.py": "import pkg.middle.last as alias\nfrom pkg.middle.last import answer\nprint(alias.answer)\nprint(answer)\n",
    },
    "unused_glob_module": {
        "main.py": "import glob\ndef weight(n: int) -> int: return n * 3 + 2\nprint(weight(13))\n",
    },
    "struct_clearcache_evaluates_rejected_arguments": {
        "main.py": (
            "from struct import _clearcache\n"
            "def touch(n: int) -> int:\n    print(n)\n    return n\n"
            "try:\n    _clearcache(touch(1), key=touch(2))\n"
            "except TypeError as exc:\n    print(str(exc))\n"
        ),
    },
    "struct_clearcache_with_typed_call": {
        "scores.py": "def take(value: int) -> int: return value + 1\n",
        "main.py": (
            "import struct\nfrom struct import _clearcache as clear\nfrom scores import take\n"
            "assert struct._clearcache() is None and clear() is None\nprint(take(6))\n"
        ),
    },
    "namespace_package": {
        "main.py": "import package.child\nfrom package.nested import sibling\nprint(package.child.f())\nprint(sibling.read())\n",
        "package/child.py": "def f() -> int:\n    return 41\n",
        "package/nested/sibling.py": "from ..child import f\ndef read() -> int:\n    return f() + 1\n",
    },
    "project_typing_module": {
        "main.py": "import typing\nprint(typing.value())\n",
        "typing.py": "def value() -> int:\n    return 1\n",
    },
    "ready_function_in_cycle": {
        "main.py": "from pkg.parent import observed\nprint(observed)\n",
        "pkg/__init__.py": "",
        "pkg/parent.py": "def increment(n: int) -> int:\n    return n + 1\nfrom . import child\nobserved = child.result\n",
        "pkg/child.py": "from .parent import increment\nresult = increment(41)\n",
    },
    "published_function_in_cycle": {
        "main.py": "from pkg import use\nprint(use(15))\n",
        "pkg/__init__.py": "from .origin import deliver as selected\nfrom .child import use\n",
        "pkg/child.py": "from . import selected as held\ndef use(n: int) -> int: return held(n)\n",
        "pkg/origin.py": "def deliver(n: int) -> int: return n + 2\n",
    },
    "published_class_in_cycle": {
        "main.py": "import pkg\n",
        "pkg/__init__.py": "from .api import Item as Published\nfrom .api import Item as Published, child\n",
        "pkg/api/__init__.py": "from .origin import Item\n",
        "pkg/api/origin.py": "class Item:\n    def read(self) -> int:\n        return 7\n",
        "pkg/api/child.py": "from pkg import Published\nfrom .origin import Item\nprint(Published is Item, Published().read())\n",
    },
    "argument_shadows_package_child": {
        "pkg/mode.py": "class Mode:\n    def __init__(self, level: int) -> None: self.level = level\n",
        "pkg/lines.py": "def count() -> int: return 11\n",
        "pkg/__init__.py": (
            "from collections.abc import Collection\nfrom .mode import Mode\nfrom .lines import count\n"
            "def read(*, mode: Mode, lines: Collection[int] = ()) -> int:\n"
            "    return mode.level + len(lines)\n"
            "def total() -> int: return lines.count()\n"
        ),
        "main.py": (
            "import pkg\nprint(pkg.read(mode=pkg.Mode(7)))\n"
            "print(pkg.read(mode=pkg.Mode(3), lines=(2, 4)))\nprint(pkg.total())\n"
        ),
    },
    "child_export_shadows_module": {
        "package/__init__.py": "from .token import number as token\n",
        "package/token.py": "number = 42\n",
        "main.py": (
            "import package\nfrom package import token\nimport package.token as alias\n"
            "from package.token import number as direct\n"
            "print(package.token)\nprint(token)\nprint(alias)\nprint(direct)\n"
        ),
    },
    "partial_child_shared_storage": {
        "main.py": "import pkg.parent\n",
        "pkg/__init__.py": "",
        "pkg/parent.py": "shared = [1]\nfrom . import child\nprint(shared[-1])\n",
        "pkg/child.py": "from . import parent as first\nfrom . import parent as second\nprint(first is second)\nfirst.shared.append(42)\nprint(second.shared[-1])\n",
    },
    "cast_mutable": {"main.py": 'from typing import cast as view\ndef fresh() -> list[int]:\n    print("create")\n    return [1]\nvalues = view("list[int]", fresh())\nview("list[int]", values).append(7)\nprint(values[1])\n'},
    "type_aliases": {
        "types_used.py": (
            "from typing import NewType, TYPE_CHECKING\n"
            "if TYPE_CHECKING:\n    import pathlib as p\n    from typing import Literal\n"
            '    Mode = Literal["read", "write"]\n'
            'Name = NewType("Name", str)\nPair = tuple[Name, int]\n'
            'def named(value: Name) -> Pair:\n    return value, 7\n'
            'def mode(value: "Mode") -> str:\n    return value\n'
            'def leaf(value: "p.Path") -> str:\n    return value.name\n'
        ),
        "main.py": (
            "from pathlib import Path\nfrom types_used import Name, named, mode, leaf\n"
            'data = named(Name("alias"))\nprint(data[0])\nprint(data[1])\nprint(mode("read"))\nprint(leaf(Path("one/two")))\n'
        ),
    },
    "inferred_signature": {"main.py": IMPORT, "helper.py": "def f(value):\n    return value\n"},
    "library_effect": {"main.py": IMPORT, "helper.py": "print(7)\n" + HELPER},
    "library_state": {"main.py": "from helper import f, values\nprint(f(values[0]))\n", "helper.py": "values = [1]\n" + HELPER},
    "package_effect": {"main.py": "import package\n", "package/__init__.py": "print(1)\n"},
    "module_expression_before_import": {
        "main.py": "from provider import seen\nprint(seen)\n",
        "state.py": "values: list[int] = []\n",
        "provider.py": "from state import values\nvalues.append(7)\nfrom observer import seen\n",
        "observer.py": "from state import values\nseen = values[0]\n",
    },
    "active_library_else": {"main.py": IMPORT, "helper.py": HELPER + 'if __name__ == "__main__":\n    print(1)\nelse:\n    print(2)\n'},
    "module_literal_before_import": {
        "main.py": ('from parentlib import labels\nfrom visitorlib import shared\n'
                    'print(labels is shared)\nprint(labels[-1])\n'),
        "parentlib.py": ('labels = ["one", "two", "three", "four"]\n'
                         'def expose() -> list[str]:\n    return labels\nimport visitorlib\n'),
        "visitorlib.py": ('from parentlib import expose\nshared = expose()\n'
                          'shared.append("visited")\n'),
    },
    "literal_entry_prefix": {
        "main.py": (
            '"""A command-line tool."""\n'
            'from __future__ import absolute_import, division, print_function, with_statement, unicode_literals\n'
            '__all__ = ("main",)\nfrom helper import f\n'
            'template = "{}: {}"\nimport math\n'
            'def main():\n'
            '    rows = []\n'
            '    for key in ["a", "b"]:\n'
            '        rows.append([key, __all__[0]])\n'
            '    print(rows)\n'
            '    print(template.format(f(2), math.sqrt(9.0)))\n'
            'main()\n'
        ),
        "helper.py": 'print("initialized")\n' + HELPER,
    },
    "ordered_library_effects": {
        "main.py": "from pkg.parent import value\nprint(value)\n", "pkg/__init__.py": "",
        "pkg/parent.py": 'print("parent prefix")\nfrom . import child\nprint("parent suffix")\nvalue = child.value\n',
        "pkg/child.py": 'print("child init")\nvalue = 42\n',
    },
    "delayed_cached_alias": {
        "main.py": "from pkg.parent import read\nprint(read())\n", "pkg/__init__.py": "",
        "pkg/child.py": 'print("child once")\n' + HELPER,
        "pkg/parent.py": ('from . import child\ndef read() -> int:\n    return late(41)\n'
                          'print("before alias")\nfrom .child import f as late\n'),
    },
    "guard_before_import": {
        "main.py": "import pkg.guard\n",
        "pkg/__init__.py": "",
        "pkg/guard.py": 'if __name__ != "pkg.guard":\n    raise ValueError("wrong module")\nfrom . import child\n',
        "pkg/child.py": 'print("child initialized")\n',
    },
}

def run(command: list[str], cwd: Path, *, timeout: int = 60) -> subprocess.CompletedProcess[str]:
    return subprocess.run(command, cwd=cwd, text=True, capture_output=True, timeout=timeout,
                          env={**os.environ, "ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1"})


def write_files(root: Path, files: dict[str, str]) -> None:
    for name, source in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source)


def require_success(result: subprocess.CompletedProcess[str]) -> None:
    assert result.returncode == 0, (result.args, result.stdout, result.stderr)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--lto-linker", type=Path)
    parser.add_argument("--target")
    parser.add_argument("--opt-levels", type=int, nargs="+", default=[0, 3])
    parser.add_argument("--sanitize", action="store_true")
    args = parser.parse_args()
    build_flags = []
    if args.lto_linker is not None:
        build_flags += ["--lto-linker", str(args.lto_linker.absolute())]
    if args.target is not None:
        build_flags += ["--target", args.target]
    compiler, runtime = str(args.compiler.resolve()), str(args.runtime.resolve())
    checks = 0
    with tempfile.TemporaryDirectory(prefix="imre-imports-") as directory:
        temporary = Path(directory)
        root = temporary / "project"
        shutil.copytree(FIXTURES, root)
        for entry, module in [("entry.py", "entry"), ("package/program.py", "package.program"),
                              ("package/__main__.py", "package")]:
            baseline = run([args.python, "-E", "-m", module], root)
            require_success(baseline)
            require_success(run([compiler, "check", str(root / entry)], temporary))
            for level in args.opt_levels:
                executable = temporary / f"program-{module}-{level}"
                command = [compiler, "build", str(root / entry), "-o", str(executable), "--runtime", runtime,
                           "--opt-level", str(level), "--clang", args.clang]
                command += build_flags
                # Exercise explicit and inferred roots independently of the current directory.
                if level == args.opt_levels[-1]:
                    command += ["--module-root", str(root)]
                if args.sanitize:
                    command += ["--sanitize"]
                require_success(run(command, temporary))
                result = run([str(executable)], temporary)
                require_success(result)
                assert result.stdout == baseline.stdout, (entry, level, result.stdout, baseline.stdout)
                checks += 1

        build_timeout = 120 if args.lto_linker and not args.sanitize else 60
        for name, files in ACCEPTED.items():
            case = temporary / name
            write_files(case, files)
            baseline = run([args.python, "-E", "-m", "main"], case)
            require_success(baseline)
            for level in args.opt_levels:
                executable = temporary / f"accepted-{name}-{level}"
                command = [compiler, "build", str(case / "main.py"), "-o", str(executable),
                           "--runtime", runtime, "--clang", args.clang, "--opt-level", str(level),
                           *build_flags]
                if args.sanitize:
                    command.append("--sanitize")
                require_success(run(command, temporary, timeout=build_timeout))
                result = run([str(executable)], temporary)
                require_success(result)
                assert result.stdout == baseline.stdout, (name, level, result.stdout, baseline.stdout)
                if name == "entry_module_attribute_guard":
                    denied = run([str(executable), "deny"], temporary)
                    expected = run([args.python, "-E", "-m", "main", "deny"], case)
                    assert denied.returncode == expected.returncode == 1
                    assert denied.stdout == expected.stdout == "feature loaded\n"
                    assert denied.stderr.splitlines()[-1] == expected.stderr.splitlines()[-1]
                executable.unlink()
                checks += 1

        # A failing guard must run before the next import initializes its child.
        guarded = temporary / "wrong_name"
        write_files(guarded, {"main.py": "import helper\n", "child.py": 'print("child initialized")\n',
                              "helper.py": 'if "helper" == __name__:\n    raise ValueError("wrong module")\nimport child\n'})
        baseline = run([args.python, "-E", "-m", "main"], guarded)
        assert baseline.returncode and not baseline.stdout
        for level in args.opt_levels:
            executable = temporary / f"wrong-name-{level}"
            require_success(run([compiler, "build", str(guarded / "main.py"), "-o", str(executable),
                                 "--runtime", runtime, "--clang", args.clang, "--opt-level", str(level),
                                 *(["--sanitize"] if args.sanitize else []), *build_flags], temporary))
            result = run([str(executable)], temporary)
            assert result.returncode and result.stdout == baseline.stdout, result
            assert result.stderr.splitlines()[-1] == baseline.stderr.splitlines()[-1], result
            checks += 1

        chain = temporary / "deep_imports"
        files = {f"m{i}.py": f"import m{i + 1}\n" for i in range(97)}
        write_files(chain, {**files, "m97.py": "pass\n"})
        require_success(run([compiler, "check", str(chain / "m1.py")], temporary))
        result = run([compiler, "check", str(chain / "m0.py")], temporary)
        assert result.returncode == 1 and "import nesting exceeds 96" in result.stderr, result
        checks += 2

        if sys.platform in ("linux", "darwin"):
            constants = ["SO_ERROR"]
            if sys.platform == "linux":
                constants.extend(["SOCK_NONBLOCK", "SOCK_CLOEXEC", "TCP_QUICKACK"])
            for module in ("socket", "_socket"):
                case = temporary / f"{module}_constants_keep_typed_calls"
                write_files(case, {"main.py": (
                    f"from {module} import {', '.join(constants)}\n"
                    "def typed(n: int) -> int: return n\n"
                    f"def mask() -> int: return {' | '.join(constants)}\n"
                    "def dormant() -> int:\n"
                    "    return typed('wrong')\n"
                    "print(mask())\n"
                )})
                result = run([compiler, "check", str(case / "main.py")], temporary)
                assert result.returncode == 1 and "main.py:5:" in result.stderr, result
                assert "expected int, got str" in result.stderr or "invalid-argument-type" in result.stderr, result
                checks += 1

        for name, (files, expected) in REJECTED.items():
            case = temporary / name
            write_files(case, files)
            result = run([compiler, "check", str(case / "main.py")], temporary)
            if name == "generator_local_keeps_typed_call" and "error[invalid-argument-type]" in result.stderr:
                # The declaration checker can diagnose the same operand before lowering.
                assert "main.py:3:7" in result.stderr, result.stderr
                expected = 'Expected `int`, found `Literal["wrong"]`'
            assert result.returncode == 1 and expected in result.stderr, (name, result.stdout, result.stderr)
            checks += 1
            if name.startswith("pkgutil_get_data_"):
                executable = temporary / f"rejected-{name}"
                result = run([compiler, "build", str(case / "main.py"), "-o", str(executable)], temporary)
                assert result.returncode == 1 and expected in result.stderr and not executable.exists(), (name, result)
                checks += 1

        collision = temporary / "collisions"
        write_files(collision, {"main.py": IMPORT, "helper.py": HELPER})
        dependency = collision / "helper.py"
        for alias in [dependency, collision / "symlink.py", collision / "hardlink.py"]:
            if alias.name == "symlink.py":
                alias.symlink_to(dependency)
            elif alias.name == "hardlink.py":
                os.link(dependency, alias)
            for output_flag in ["-o", "--emit-llvm"]:
                command = [compiler, "build", str(collision / "main.py"), "--runtime", runtime,
                           "-o", str(temporary / "collision-program"), output_flag, str(alias), "--clang", args.clang]
                command += build_flags
                result = run(command, temporary)
                assert result.returncode == 1 and "distinct paths" in result.stderr, result.stderr
                assert dependency.read_text() == HELPER
                checks += 1

        alias_case = temporary / "module_alias"
        write_files(alias_case, {"main.py": "import helper\nimport alias\n",
                                "helper.py": HELPER + "def label() -> str:\n    return __name__\n"})
        (alias_case / "alias.py").symlink_to(alias_case / "helper.py")
        result = run([compiler, "check", str(alias_case / "main.py")], temporary)
        assert result.returncode == 1 and "multiple module identities" in result.stderr, result.stderr
        checks += 1

        # A single internal symlink keeps its logical import name in both ty and codegen.
        (alias_case / "main.py").write_text("import alias\nprint(alias.label())\nprint(alias.f(4))\n")
        baseline = run([args.python, "-E", "-m", "main"], alias_case)
        require_success(baseline)
        for level in args.opt_levels:
            executable = temporary / f"symlink-program-{level}"
            command = [compiler, "build", str(alias_case / "main.py"), "-o", str(executable),
                       "--runtime", runtime, "--opt-level", str(level), "--clang", args.clang]
            command += build_flags
            if args.sanitize:
                command += ["--sanitize"]
            require_success(run(command, temporary))
            result = run([str(executable)], temporary)
            require_success(result)
            assert result.stdout == baseline.stdout, (result.stdout, baseline.stdout)
            checks += 1

        escape = temporary / "escape"
        write_files(escape, {"main.py": "import helper\n"})
        (escape / "helper.py").symlink_to(dependency)
        result = run([compiler, "check", str(escape / "main.py")], temporary)
        assert result.returncode == 1 and "outside" in result.stderr, result.stderr
        checks += 1
    print(f"{checks} import checks passed")


if __name__ == "__main__":
    main()
