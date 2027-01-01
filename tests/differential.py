"""Compare CPython with optimized Imre and, at O0, a plain native build."""

import argparse
import os
from pathlib import Path
import random
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parent

# The owning suites also exercise these fixtures. Reuse the boundary cases
# here to compare the specialized loops and layouts with ordinary lowering.
SPECIALIZATIONS = (
    "paths/fnmatch_py314.py",
    "callables/prefix_wrapper.py",
    "classes/scoped_receiver.py",
    "classes/receiver_override.py",
    "unions/delete_text.py",
    "unions/known_value.py",
    "classes/bound_factory.py",
    "classes/private_inherited.py",
    "text/regex_mixed_groups.py",
    "text/end_anchored_regex.py",
    "text/terminal_lookahead.py",
    "classes/attribute_reads.py",
    "classes/typed_attributes.py",
    "callables/boolean_cache.py",
    "containers/nullable_keys.py",
    "iterator_pipelines/sequence_defaults.py",
    "iterator_pipelines/sequence_snapshot.py",
    "unions/eager_types.py",
    "unions/record_list.py",
    "paths/split_protocol.py",
    "exceptions/pickle_categories.py",
    "exceptions/function_argument.py",
    "exceptions/constructor_argument.py",
    "iterator_pipelines/sequence_enumerate.py",
    "iterator_pipelines/sequence_producers.py",
    "iterator_pipelines/callback_producers.py",
    "iterator_pipelines/closure_producers.py",
    "callables/wrapper_metadata.py",
    "callables/wrapper_dictionary.py",
    "classes/generic_bounds.py",
    "classes/generic_methods.py",
    "unions/factory_choices.py",
    "callables/sequence_forward_alias.py",
    "callables/absent_callback.py",
    "callables/container_arguments.py",
    "callables/inherited_factory.py",
    "callables/pack_slices.py",
    "classes/sequence_alias.py",
    "classes/dispatch_exits.py",
    "classes/collection_protocols.py",
    "classes/iter_method.py",
    "classes/omitted.py",
    "classes/super_factory.py",
    "classes/super_property.py",
    "classes/shared_layout_super.py",
    "callables/covariant_factory.py",
    "callables/cast_alias.py",
    "callables/open_literal.py",
    "classes/sequence_override.py",
    "classes/sequence_repr.py",
    "unions/sequence_constructor.py",
    "unions/short_circuit_join.py",
    "unions/builtin_presence.py",
    "fstrings/fields.py",
    "iterator_pipelines/producer_cleanup.py",
    "callables/effect_guard.py",
    "callables/compare_tag.py",
    "classes/mapping_abc.py",
    "iterator_pipelines/forward_enumerate.py",
    "iterator_pipelines/sequence_spread.py",
    "iterator_pipelines/sequence_list.py",
    "iterator_pipelines/collection_defaults.py",
    "primitives/numeric_protocols.py",
    "primitives/int_bytes.py",
    "primitives/integer_modes.py",
    "primitives/predicate_result.py",
    "primitives/inline_xor.py",
    "primitives/word_proofs.py",
    "primitives/tuple_hash.py",
    "primitives/union_affix.py",
    "paths/isabs_source.py",
    "primitives/optional_loop_result.py",
    "primitives/masked_arithmetic.py",
    "primitives/low_bits.py",
    "primitives/factorial.py",
    "primitives/inferred_counts.py",
    "primitives/indexed_add.py",
    "primitives/private_fill.py",
    "primitives/range_dicts.py",
    "primitives/float_records.py",
    "primitives/stable_suffix.py",
    "primitives/enumerated_selection.py",
    "primitives/monotonic_time.py",
    "primitives/sys_presence.py",
    "primitives/union_truth.py",
    "primitives/union_slices.py",
    "primitives/typed_tuple_generator.py",
    "primitives/union_display.py",
    "primitives/boolean_bounds.py",
    "primitives/version_prefixes.py",
    "primitives/typed_prefix_collections.py",
    "floats/evaluation.py",
    "floats/truncate.py",
    "floats/private_complex.py",
    "floats/nonnegative_power.py",
    "floats/row_sweeps.py",
    "fstrings/alignment.py",
    "text/search_bounds.py",
    "primitives/dictionary_moves.py",
    "primitives/pair_sort.py",
    "primitives/field_views.py",
    "primitives/mapped_ints.py",
    "primitives/forwarded_inputs.py",
    "primitives/dense_histogram.py",
    "primitives/numeric_lists.py",
    "primitives/inferred_buckets.py",
    "primitives/invariant_prefix.py",
    "primitives/invariant_query.py",
    "primitives/guarded_counts.py",
    "primitives/invariant_record.py",
    "primitives/invariant_unpack.py",
    "primitives/borrowed_rows.py",
    "primitives/record_iteration.py",
    "primitives/module_defaults.py",
    "classes/typed_module_defaults.py",
    "classes/context_regions.py",
    "classes/context_suppress.py",
    "paths/metadata_source.py",
    "unions/sequence_elements.py",
    "unions/record_sequence_cast.py",
    "unions/applied_records.py",
    "iterator_pipelines/empty_iterable.py",
    "primitives/set_defaults.py",
    "primitives/sliced_moments.py",
    "primitives/guarded_float.py",
    "primitives/private_reduction.py",
    "primitives/checked_quotients.py",
    "primitives/private_scans.py",
    "primitives/indexed_walk.py",
    "primitives/indexed_owners.py",
    "primitives/call_fields.py",
    "primitives/borrow_children.py",
    "primitives/augmented_words.py",
    "primitives/index_offsets.py",
    "primitives/tagged_equality.py",
    "primitives/heap_moves.py",
    "primitives/fixed_list_calls.py",
    "primitives/nested_updates.py",
    "primitives/item_groups.py",
    "primitives/copies_and_draws.py",
    "primitives/repeated_queries.py",
    "primitives/string_dispatch.py",
    "primitives/counted_series.py",
    "primitives/list_copy.py",
    "primitives/captured_links.py",
    "primitives/loop_powers.py",
    "primitives/inferred_batches.py",
    "primitives/periodic_text.py",
    "primitives/stored_range_sum.py",
    "primitives/swap_items.py",
    "primitives/terminal_count.py",
    "expressions/slice_boundaries.py",
    "text/indexed_ordinals.py",
    "text/indexed_comparisons.py",
    "text/field_joins.py",
    "text/joined_rows.py",
    "unpacking/list_slices.py",
    "iterator_pipelines/mapped_fields.py",
    "iterator_pipelines/split_bytes.py",
    "iterator_pipelines/split_matches.py",
    "iterator_pipelines/ownership.py",
    "iterator_pipelines/resume_producers.py",
    "iterator_pipelines/saved_multiple_yields.py",
    "iterator_pipelines/file_yields.py",
    "containers/literal_integer_rows.py",
    "containers/list_parts.py",
    "containers/row_keys.py",
    "callables/projected_calls.py",
    "classes/earlier_links.py",
    "classes/node_visitor.py",
    "classes/manual_post_init.py",
    "containers/sorted_pair_list.py",
    "containers/filtered_rows.py",
    "containers/short_joins.py",
    "processes/explicit_capture.py",
    "containers/dictionaries.py",
    "containers/numbered_keys.py",
    "containers/guarded_lookups.py",
    "containers/packed_pair_table.py",
    "containers/index_proofs.py",
    "containers/numeric_buffers.py",
    "dataclasses/copy_readers.py",
)


def run(command: list[str], stdin: str = "", cwd: Path | None = None) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        command,
        cwd=cwd,
        input=stdin.encode(),
        capture_output=True,
        timeout=60,
        env={
            **os.environ,
            "ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1",
            "PYTHONINTMAXSTRDIGITS": "4300",
        },
    )


def mismatch(actual: bytes, expected: bytes) -> str:
    # The integer matrix alone prints thousands of lines.
    at = next(
        (i for i, (a, b) in enumerate(zip(actual, expected)) if a != b),
        min(len(actual), len(expected)),
    )
    context = slice(max(0, at - 24), at + 48)
    return f"stdout byte {at}, got {actual[context]!r}, expected {expected[context]!r}"


def integer_input() -> str:
    boundaries = [0, 1, -1, 2**62 - 1, 2**62, -(2**62), -(2**62) - 1, 2**63, -(2**63), 2**127, -(2**127)]
    pairs = [(a, b) for a in boundaries for b in boundaries if b != 0]
    generator = random.Random(20261017)
    for _ in range(150):
        a = generator.getrandbits(generator.choice([32, 62, 64, 128, 512]))
        b = generator.getrandbits(generator.choice([16, 62, 128])) or 1
        pairs.append((a * generator.choice([-1, 1]), b * generator.choice([-1, 1])))
    return "\n".join([str(len(pairs)), *(str(value) for pair in pairs for value in pair)]) + "\n"


REJECTED = {
    "computed_exception_class": """
from contextlib import suppress

def choose():
    print("called")
    return ValueError

with suppress(choose()):
    print("body")
""",
    "shadowed_exception_class": """
from contextlib import suppress

def check(ValueError: int) -> None:
    with suppress(ValueError):
        raise TypeError("not swallowed")

check(1)
""",
    "immutable_exception_classes": """
def change(*classes: type[BaseException]) -> None:
    classes.append(1)

change(KeyError)
""",
    "bound_method_through_factory_upcast": """
from typing import Callable


class Base:
    pass


class Derived(Base):
    pass


class Failure(Exception):
    def __init__(self, name: str, action: Callable[[], Base]) -> None:
        super().__init__(name, action)


class Owner:
    def make(self) -> Derived:
        return Derived()


def widen(action: Callable[[], Derived]) -> Callable[[], Base]:
    return action


def show(action: Callable[[], Base]) -> None:
    print(Failure("use", action).args)


show(Base)
show(widen(Owner().make))
""",
    "bound_callback_in_exception": """from typing import Callable


class InvalidOption(Exception):
    def __init__(self, name: str, callback: Callable[[int], int]) -> None:
        super().__init__(name, callback)


class Offset:
    def __init__(self, delta: int) -> None:
        self.delta = delta

    def shift(self, value: int) -> int:
        return self.delta + value


def make(delta: int) -> InvalidOption:
    source = Offset(delta)
    return InvalidOption("code", source.shift)


print(make(1).args)
""",
    "distinct_literal_alias": (
        "from typing import Literal, cast\n"
        "Open = Literal['a', 'b']\nClosed = Literal['a', 'b']\n"
        "def use(value: Closed) -> str:\n    return value\n"
        "print(cast(Open, 'c'), use('c'))\n"
    ),
    "bad_cast_storage": (
        "from typing import Literal, cast\nMode = Literal['a', 'b']\n"
        "def use(value: Mode) -> str:\n    return value\n"
        "print(use(cast(Mode, 1)))\n"
    ),
    "wrong_return": 'def f() -> int:\n    return "wrong"\nf()\n',
    "wrong_argument": 'def f(x: int) -> None:\n    pass\nf("wrong")\n',
    "wrong_list_write": 'def f(x: list[int]) -> None:\n    x[0] = "wrong"\nf([0])\n',
    "str_is_the_field": 'print("|".join(str(str) for str in [1, 2]))\n',
    "wrong_alias_write": 'def f(x: list[int]) -> None:\n    y = x\n    y.append("wrong")\nf([0])\n',
    "bool_is_not_exact_int": 'def f(x: list[int]) -> None:\n    x.append(True)\nf([0])\n',
    "ignored_error": 'def f() -> int:\n    return "wrong"  # type: ignore\nf()\n',
    "ty_ignored_error": 'def f() -> int:\n    return "wrong"  # ty: ignore[invalid-return-type]\nf()\n',
    "uninitialized": 'def f(flag: bool) -> int:\n    if flag:\n        x = 1\n    return x\nf(False)\n',
    "rebind_type": 'def f() -> None:\n    x: int = 1\n    x = "wrong"\nf()\n',
    "unbound_len": 'def f() -> int:\n    return len("abc")  # ty: ignore[unresolved-reference]\n    len = 1\nprint(f())\n',
    "unbound_capture": 'def outer():\n    def read(): return ord("B")\n    read()\n    ord = len\nouter()\n',
    "dead_dynamic_code": 'def f() -> None:\n    if False:\n        eval("1 + 2")\nf()\n',
    "unknown_module": 'import missing_imre_test_module\nprint(1)\n',
    "undefined_global": 'def f() -> int:\n    return x\nf()\n',
    "missing_return": 'def f(x: bool) -> int:\n    if x:\n        return 1\nf(False)\n',
    "inplace_list_repeat": 'def f() -> None:\n    x = [1]\n    x *= 2\nf()\n',
    "surrogate_literal": 'print("\\ud800")\n',
    "long_surrogate_literal": 'print("\\U0000dfff")\n',
    "surrogate_after_crlf": 'x = 1\r\nprint("\\ud800")\r\n',
    "source_null_literal": 'print("abc\0def")\n',
    "source_null_comment": 'print(1)  # \0\n',
    "ascii_cookie": '# coding: ascii\nprint("é")\n',
    "tab_indentation": 'if True:\n\tif True:\n   print(1)\n',
    "ambiguous_tab": 'if True:\n        print(1)\n\tprint(2)\n',
    "deep_join_indentation": 'if True:\n if True:\n  if True:\n\t\\\nprint(1)\n',
    "malformed_join_after_mixed_suite": 'if True:\n  \tif True:\n \t  print(1)\npass\nif True:\n    \\print(2)\n',
    "form_feed_indentation": 'if True:\n \f print(1)\n',
    "normalized_none_binding": 'ℕone = 1\nprint(ℕone)\n',
    "normalized_true_binding": '𝑇rue = 1\nprint(𝑇rue)\n',
    "normalized_false_binding": '𝑭alse = 1\nprint(𝑭alse)\n',
    "surrogate_docstring": '"\\ud800"\nprint(1)\n',
}

SOURCE_BOUNDARIES = {
    "latin1_cookie": '# coding: latin-1\nprint("é")\n',
    "second_line_cookie": '# comment\n# coding=latin-1\nprint("é")\n',
    "mixed_suite": 'if True:\n  \tif True:\n \t  print(1)\n  \tprint(2)\n',
    "joined_tab": 'if True:\n\t\\\n print(1)\n        print(2)\n',
    "crlf_literal": 'x = """a\r\nb"""\r\nprint(len(x))\r\nprint(x == "a\\nb")\r\n',
    "cr_literal": 'x = """a\rb"""\rprint(len(x))\rprint(x == "a\\nb")\r',
    "raw_crlf_literal": 'x = r"""a\r\nb"""\nprint(len(x))\nprint(x == "a\\nb")\n',
    "escaped_cr_literal": 'x = "a\\rb"\r\nprint(len(x))\r\nprint(x == "a\\nb")\r\n',
    "utf8_cookie_bom": '\ufeff# coding: UTF_8\n# coding: latin1\nprint("é")\n',
    "ignored_second_cookie": 'print("é")\n# coding: latin1\n',
    "ignored_third_cookie": '# comment\n\n# coding: latin1\nprint("é")\n',
    "literal_indentation_data": 'x = """a\n\tb\n\fc"""\nprint(x == "a\\n\\tb\\n\\fc")\n',
}

# Compare every frame when the compiled operation retains its source location.
TRACEBACK_ERRORS = {
    "short_window": ("row = [0, 1]\na, b = row[1:3]\n", "ValueError"),
    "absent_numeric_column": (
        "fields = '3|'.rstrip('|').split('|')\n"
        "print([int(x) for x in fields[1].rstrip(',').split(',')])\n",
        "IndexError",
    ),
    "invalid_numeric_column": (
        "fields = '|3|,4,'.lstrip('|').split('|')\n"
        "print([int(x) for x in fields[1].rstrip(',').split(',')])\n",
        "ValueError",
    ),
    "column_conversion": (
        "a, b = 'bad|1'.split('|')\na = int(a)\n",
        "ValueError",
    ),
    "mapped_extra_field": (
        "a, b = map(int, '1 2 bad 4'.split())\n",
        "ValueError",
    ),
    "joined_conversion": (
        "row = ['1', 'bad']\nprint(','.join(str(int(s)) for s in row))\n",
        "ValueError",
    ),
    "joined_unpack": (
        "rows = [['x', 'y'], ['z']]\nprint(','.join(a for a, b in rows))\n",
        "ValueError",
    ),
    "eager_join_digit_limit": (
        "print(','.join([f'{n}' for n in [10**4300]]))\n",
        "ValueError",
    ),
    "nested_join_digit_limit": (
        "def write(values: list[int]):\n"
        "    print('\\t'.join(['chr1', ','.join(str(n) for n in values) + ',']))\n"
        "write([0, 10**4300])\n",
        "ValueError",
    ),
    "recursive": ('def f(x: int) -> int:\n    return f(x)\nf(1)\n', "RecursionError"),
    "bounds": ("x = [1]\nprint(x[1])\n", "IndexError"),
    "copy_bounds": (
        "def copy(a: list[int], i: int):\n"
        "    while 0 <= i and i < 5:\n"
        "        a[2] = a[i]\n"
        "        i -= 1\n"
        "copy([1], 1)\n",
        "IndexError",
    ),
    "negative_bounds": ("x = [1]\nprint(x[-2])\n", "IndexError"),
    "empty_negative_bounds": ("x: list[int] = []\nprint(x[-1])\n", "IndexError"),
    "minimum_machine_index": ("x = [1]\nprint(x[-9223372036854775808])\n", "IndexError"),
    "negative_big_bounds": ("x = [1]\nprint(x[-1000000000000000000000000])\n", "IndexError"),
    "big_bounds": ("x = [1]\nprint(x[1000000000000000000000000])\n", "IndexError"),
    "bad_integer": ('print(int("12__3"))\n', "ValueError"),
    "empty_integer": ('print(int(""))\n', "ValueError"),
    "sign_only_integer": ('print(int("+"))\n', "ValueError"),
    "double_sign_integer": ('print(int("-+1"))\n', "ValueError"),
    "leading_separator_integer": ('print(int("+_1"))\n', "ValueError"),
    "trailing_separator_integer": ('print(int("1_"))\n', "ValueError"),
    "embedded_space_integer": ('print(int("1 2"))\n', "ValueError"),
    "control_separator_integer": ('print(int("\\x1c1"))\n', "ValueError"),
    "invalid_after_large_integer": (
        'print(int("999999999999999999999999999999999999999999999__1"))\n',
        "ValueError",
    ),
}

# Adding three bases crosses the decimal digit limit. Only the generator
# should report a str(x) frame in addition to the enclosing join.
for layout, fields in (("list", "coords"), ("display", '["chr1", coords[0], coords[1], "."]')):
    for form, items in (("gen", f"str(x) for x in {fields}"), ("map", f"map(str, {fields})")):
        source = (
            "def row(coords: list[int]):\n"
            f"    return '\\t'.join({items})\n"
            "start = int('9' * 4300)\n"
            "print(row([1, start]))\n"
            "print(row([start, start + 3]))\n"
        )
        TRACEBACK_ERRORS[f"{layout}_{form}_digit_limit"] = source, "ValueError"

ERRORS = {
    **TRACEBACK_ERRORS,
    "empty_loop": ('def f() -> int:\n    for x in range(0):\n        pass\n    return x\nf()\n', "UnboundLocalError"),
    "division_zero": ("print(1 // 0)\n", "ZeroDivisionError"),
    "modulo_zero": ("print(-1 % 0)\n", "ZeroDivisionError"),
    "dynamic_division_zero": ('zero = int("0")\nprint(1 // zero)\n', "ZeroDivisionError"),
    "dynamic_modulo_zero": ('zero = int("0")\nprint(-1 % zero)\n', "ZeroDivisionError"),
    "modulo_zero_big": ("print(1000000000000000000000000 % 0)\n", "ZeroDivisionError"),
    "empty_pop": ("x: list[int] = []\nprint(x.pop())\n", "IndexError"),
    "zero_step": ("for x in range(0, 1, 0):\n    print(x)\n", "ValueError"),
    "assertion": ("assert False\n", "AssertionError"),
    "repeat_overflow": ("x = [1] * -100000000000000000000000\n", "OverflowError"),
    "eof": ("print(input())\n", "EOFError"),
}


def wrapped_reference(source):
    """Explicit signed residue after each operation, independent of native lowering."""
    import ast
    import io

    def signed(value):
        bits = (value % (1 << 64)).to_bytes(8, "big")
        return int.from_bytes(bits, "big", signed=True)

    # Share only the input literals with the compiled program.
    values = next(
        ast.literal_eval(node.value) for node in ast.walk(ast.parse(source))
        if isinstance(node, ast.Assign) and isinstance(node.value, ast.List)
        and isinstance(node.targets[0], ast.Name) and node.targets[0].id == "values"
    )
    result = io.StringIO()
    values = list(map(signed, values))
    for x in values:
        print([x], file=result)
        print([signed(x + 1)], file=result)
        print(signed(x + 1), file=result)
        print(False, file=result)
        print(x, x == 0, False, 0, file=result)
        print(signed(x + 1), file=result)
        print("absent", file=result)
        print(0, True, file=result)
        print("unset", file=result)
        try:
            print([12, 37, -5][x] ^ -5, file=result)
        except IndexError as err:
            print(str(err), file=result)
        print(signed(-x), x, ~x, signed(abs(x)), signed(x**5), signed(pow(x, 4)), file=result)
        for shift in (0, 1, 42, 62, 63, 64, 65, 127):
            shifted = signed(x << shift)
            print(shifted, x >> shift, shifted, file=result)
        for y in values:
            total, delta, product = map(signed, (x + y, x - y, x * y))
            print(total, delta, product, signed(product + y) // 3, file=result)
            print(x, y, x < y, total < 0, x >> 2, file=result)
            mixed = signed(total * delta) ^ (~x & y)
            print(mixed, x | y, x ^ y, x == y, x >= y, hash(y), file=result)
            word = x
            for _ in range(3):
                word = signed((word + y) * (word - y)) ^ (~word & y)
            print(min(word, ~word), file=result)
            if y:
                q, r = divmod(x, y)
                print(signed(q), r, (signed(q), r), file=result)
                print(signed(q), file=result)
            print(product, delta, total, file=result)
            print(total, hash(total), x, file=result)
            if y:
                field = signed(x // y)
                print(field, file=result)
            else:
                field = x
                print("unchanged", field, file=result)
            print(field ^ y, file=result)
            print(signed(~y + field), file=result)
            results = []
            for offset in (-4, 3):
                buf = [x, y, ~x, signed(-y)]
                for step in range(7):
                    at = (step + offset) % 4
                    buf[at] = signed(buf[at] + buf[(at + 1) % 4]) ^ y
                    buf[step % 2] = signed(buf[at] * x)
                results.append(signed(4 + buf[offset]))
            print(*results, file=result)
    for index in (-2**63, -3, -2, -1, 1, 2, 2**63 - 1):
        for d in (0, 2):
            for augment in (False, True):
                buf = [4, 5]
                try:
                    if augment:
                        buf[index] += 8 // d
                    else:
                        buf[index] = 8 // d
                    print(buf[-1], file=result)
                except (IndexError, ZeroDivisionError) as error:
                    print(str(error), file=result)
    top = (1 << 63) - 1
    xs = [top, top, 2]
    xsum = sum(xs)
    total = signed(xsum)
    print(total, total == 0, total == 0, 0 != total, hash(total), file=result)
    print(signed(xsum + top), total, signed(sum(xs[:2], 2)), signed(total - 1), file=result)
    print(signed(sum(n * n for n in xs)), signed(top + 1), file=result)
    print("Inputs are not the same length", file=result)
    print(signed(top + 1), signed(top + 1 + top), file=result)
    print(signed(top + 1), file=result)
    # A copied slice sees neither append. A live list sees both.
    print(signed(xsum + 1), signed(xsum + 3), file=result)
    for start, stop, step in [
        (2**63 - 5, 2**63 - 1, 3),
        (-2**63 + 4, -2**63, -3),
        (0, -2**63, -2**63),
        (4, 1, 2),
    ]:
        seq = range(start, stop, step)
        for i in seq:
            print(i, file=result)
        print("end", len(seq), file=result)
    print(0, -(2**63), signed((-3)**41), 0.25, file=result)
    print(-1, -1, file=result)
    print(-(2**63), 1234, 1, file=result)
    for value in [0.0, -1.5, 9223372036854775808.0, -18446744073709555712.0, 1.0e100]:
        print(signed(int(value)), file=result)
    for n in (-1, 0):
        for op in (lambda k: 3 << k, lambda k: 7 >> k, lambda k: -7 // k, lambda k: 3 % k):
            try:
                print(op(n), file=result)
            except (ValueError, ZeroDivisionError) as error:
                print(str(error), file=result)
    return result.getvalue().encode()


def general_cases(modes, levels):
    cases = [
        (path.stem, path.read_text(), integer_input() if path.stem == "integer_matrix" else "", None, modes)
        for path in sorted((ROOT / "programs").glob("*.py"))
    ]
    cases.append(("pruned_dynamic_code", REJECTED["dead_dynamic_code"], "", None, modes))
    # A literal wider than the stack formatter can handle.
    fields = repr(["chr1", *range(64)])
    source = (
        f"print('|'.join(str(x) for x in {fields}))\n"
        f"print('|'.join(map(str, {fields})))\n"
    )
    cases.append(("wide_row", source, "", None, modes))
    # A private stdin line may borrow the incremental decoder's buffer.
    # Split a UTF-8 character at the chunk boundary and omit the last LF.
    cases.append((
        "trimmed_stdin",
        "import sys\nfor line in sys.stdin:\n    print(line.strip())\n",
        "a\n\n \n" + "z" * 8186 + "é\n\u2003second\t\r\nlast",
        None,
        modes,
    ))
    # Mixed consumers share the decoded tail and any split UTF-8 prefix.
    cases.append((
        "remaining_stdin",
        "import sys\n"
        "from sys import stdin as stream\n"
        "print(repr(stream.readlines(1)))\n"
        "print(repr(sys.__stdin__.readline()))\n"
        "print(repr(input()))\n"
        "print(repr(sys.stdin.read()), end='!*')\n"
        "print(repr(stream.read()), repr(sys.stdin.readlines()))\n",
        "a\n\nb\n" + "z" * 8186 + "é\r\nlast\r",
        None,
        modes,
    ))
    cases.extend((name, source, "", None, levels) for name, source in SOURCE_BOUNDARIES.items())
    cases.extend((name, source, "", error, modes) for name, (source, error) in ERRORS.items())
    return cases


def check_frontend(compiler, path, reject):
    # Match the scope chosen by the native build. Rejected cast targets
    # lose their literal-domain proof only in reachable builds.
    scope = ["--reachable-only"] if not reject or path.stem == "bad_cast_storage" else []
    checked = run([compiler, "check", str(path), *scope])
    if reject:
        assert checked.returncode == 1 and checked.stderr and not checked.stdout, (path.stem, checked)
    else:
        assert checked.returncode == 0, (path.stem, checked.stderr)
    return checked


def check_programs(compiler, temporary, rejected, cases):
    from concurrent.futures import ThreadPoolExecutor

    def check(item):
        name, source, reject = item
        # Imports, repeated --fixture arguments and duplicate stems must
        # not see one another's temporary files.
        with tempfile.TemporaryDirectory(dir=temporary) as directory:
            path = Path(directory) / f"{name}.py"
            path.write_text(source)
            check_frontend(compiler, path, reject)

    jobs = [(name, source, True) for name, source in rejected.items()]
    jobs.extend((name, source, False) for name, source, *_ in cases)
    cores = len(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else os.cpu_count()
    with ThreadPoolExecutor(max_workers=min(4, cores or 1)) as pool:
        list(pool.map(check, jobs))
    print(f"Passed {len(jobs)} frontend checks ({len(rejected)} rejected programs, no execution)")


def main() -> None:
    if not __debug__:
        raise SystemExit("validation requires Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--runtime", type=Path)
    parser.add_argument(
        "--check-only", action="store_true",
        help="check acceptance and rejection with the frontend, skipping native builds and execution",
    )
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--lto-linker", type=Path)
    parser.add_argument("--target")
    parser.add_argument("--opt-levels", nargs="+", default=["0", "3"], choices=["0", "1", "2", "3"])
    parser.add_argument("--sanitize", action="store_true")
    parser.add_argument(
        "--fixture", action="append", choices=SPECIALIZATIONS,
        help="Only compare this specialization fixture against CPython (repeatable)",
    )
    args = parser.parse_args()
    compiler = str(args.compiler.resolve())
    python = os.path.abspath(args.python) if os.path.dirname(args.python) else args.python
    if not args.check_only and not args.runtime:
        parser.error("--runtime is required for native comparisons")
    if args.check_only and (args.sanitize or args.target or args.lto_linker):
        parser.error("--check-only cannot verify sanitizer, cross-target or link behavior")
    build_flags = []
    if args.runtime:
        build_flags = ["--runtime", str(args.runtime.resolve()), "--clang", args.clang, "--quiet"]
    if args.sanitize:
        build_flags.append("--sanitize")
    if args.lto_linker is not None:
        build_flags += ["--lto-linker", str(args.lto_linker.absolute())]
    if args.target is not None:
        build_flags += ["--target", args.target]
    levels = {f"O{level}": ["--opt-level", level] for level in args.opt_levels}
    modes = levels.copy()
    comparisons = {}
    if "O0" in levels:
        modes["plain-O0"] = ["--plain-native", "--opt-level", "0"]
        comparisons = {name: modes[name] for name in ("plain-O0", max(levels))}

    def build(path, binary, flags):
        return run([compiler, "build", str(path), "-o", str(binary), *build_flags, *flags])

    passed = 0
    with tempfile.TemporaryDirectory(prefix="imre-differential-") as directory:
        temporary = Path(directory)
        # File-lifetime fixtures must not see output from another engine.
        for mode in ("cpython", *modes):
            (temporary / mode).mkdir()
        rejected = {} if args.fixture else REJECTED
        cases = [] if args.fixture else general_cases(modes, levels)
        # Also compare the optimized fixtures in a single-level sanitizer run.
        for fixture in args.fixture or SPECIALIZATIONS:
            path = ROOT / "fixtures" / fixture
            cases.append((f"{path.parent.name}_{path.stem}", path.read_text(), "", None, comparisons or modes))
        if args.check_only:
            check_programs(compiler, temporary, rejected, cases)
            return
        for name, source in rejected.items():
            path = temporary / f"{name}.py"
            path.write_text(source)
            checked = check_frontend(compiler, path, True)
            passed += 1
            for mode, flags in comparisons.items():
                binary = temporary / f"{name}-{mode}"
                if name == "dead_dynamic_code":
                    flags = [*flags, "--all-definitions"]
                refused = build(path, binary, flags)
                assert refused.returncode == 1 and not binary.exists(), (name, mode, refused)
                assert refused.stderr == checked.stderr and not refused.stdout, (name, mode, refused, checked)
                passed += 1
        for name, source, stdin, expected_error, builds in cases:
            path = temporary / f"{name}.py"
            path.write_text(source)
            reference = run([python, str(path)], stdin, temporary / "cpython")
            allowed_stderr = [reference.stderr]
            if expected_error:
                assert reference.returncode == 1 and expected_error.encode() in reference.stderr, (name, reference)
                if name not in TRACEBACK_ERRORS:
                    allowed_stderr.append(reference.stderr.splitlines(keepends=True)[-1])
            else:
                assert reference.returncode == 0 and not reference.stderr, (name, reference)
            for mode, flags in builds.items():
                binary = temporary / f"{name}-{mode}"
                built = build(path, binary, flags)
                assert built.returncode == 0, (name, mode, built.stderr)
                actual = run([str(binary)], stdin, temporary / mode)
                assert actual.returncode == reference.returncode, (name, mode, actual, reference)
                assert actual.stdout == reference.stdout, (name, mode, mismatch(actual.stdout, reference.stdout))
                assert actual.stderr in allowed_stderr, (name, mode, actual.stderr, allowed_stderr)
                # All native modes must produce the same frames, even when
                # the first is allowed to omit CPython's traceback.
                allowed_stderr = [actual.stderr]
                binary.unlink()
                passed += 1
                if name == "primitives_integer_modes":
                    built = build(path, binary, [*flags, "-Cint-overflow=wrap64"])
                    assert built.returncode == 0, (name, mode, built.stderr)
                    actual = run([str(binary)], stdin, temporary / mode)
                    expected = wrapped_reference(source)
                    assert actual.returncode == 0 and not actual.stderr, (name, mode, actual)
                    assert actual.stdout == expected, (name, mode, mismatch(actual.stdout, expected))
                    binary.unlink()
                    passed += 1
    if args.fixture:
        compared = ", ".join(comparisons or modes)
        checks = "check" if passed == 1 else "checks"
        fixtures = "fixture" if len(args.fixture) == 1 else "fixtures"
        print(f"Passed {passed} focused {checks} ({len(args.fixture)} {fixtures}, {compared}, ASan={args.sanitize})")
    else:
        print(f"Passed {passed} checks ({len(REJECTED)} rejected programs, 260 integer pairs, {', '.join(modes)}, ASan={args.sanitize})")


if __name__ == "__main__":
    main()
