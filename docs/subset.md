# Supported Python

Imre compiles a closed graph of Python source files. The compiler must choose
a native layout for each value and a supported implementation for each
operation. Use `imre check main.py` to check your program and its imports.
A standard library module name below refers to selected native operations.
See the [native-only policy](native-only.md) for unsupported features and
migration guidance.

## Accepted source

At the start of a module Imre accepts the mandatory `__future__` features
`absolute_import`, `division`, `generator_stop`, `generators`, `nested_scopes`,
`print_function`, `unicode_literals` and `with_statement`. Reading a feature
object is unsupported.

Before an ordinary import, a module can bind names to scalar literals,
lists or tuples of literals, and aliases of earlier scalar constants.
Calls and computed initializers must follow the imports.

Module functions with annotated results can use `functools.cache` or
`functools.lru_cache` with a literal capacity. The native cache accepts fixed
positional arguments followed by keyword-only arguments in declaration order.
Keys must be immutable. An exact Boolean parameter uses a Boolean tuple field
even when it is the only key. Bounded caches evict the least
recently used key; zero disables storage, and `None` keeps all results.
`cache_clear()` resets entries and counters. `cache_info()` returns a fresh
immutable `CacheInfo` tuple with named fields `hits`, `misses`, `maxsize`,
and `currsize`. An earlier snapshot keeps its values after another lookup or
clear. `cache_parameters()` returns a fresh
dictionary containing `maxsize` and `typed`. Applying a second cache to a
cached callable copies its public parameters; the outer wrapper still uses
its own capacity for eviction and for `cache_info()`.

`functools.partial` retains positional arguments for a synchronous callable with
a fixed signature. Calls fill positional `functools.Placeholder` slots first.
The partial can be returned, called repeatedly, or passed as a callback. Bound
methods retain their receiver; captured mutable arguments keep their identity.
Passing a placeholder last or as a keyword raises `TypeError`. A partial with a
known original target retains its `func` and positional `args`; nested partials
fill earlier placeholders in the public tuple. Public tuples containing callbacks
and binding keyword defaults remain unsupported.

A module may store a partial with a known target. In `partial(pow, base)`,
both the base and the exponent must be integers. A negative exponent gives a
float, and a nonnegative exponent gives an arbitrary-precision integer.
Use `isinstance(result, int)` to narrow the result before arithmetic.
This callback has two parameters and does not accept a modulus.

| Area | Supported behavior |
| --- | --- |
| Modules | Closed UTF-8 source graph; imports can follow literal exports in imported modules; entry definitions precede executable statements; imported initializers run once in dependency/source order; optional docstrings |
| Imports | Absolute, `from`, and package-relative imports; aliases and package re-exports; fixed module, definition, and exported value bindings; shared mutable values; no import cycles |
| Copying | Shallow copies of mutable containers share their children. Plain fixed class instances copy their stored fields without rerunning the initializer; a class may override this through an inherited or explicit `__copy__(self)` method. Deep copy preserves aliases in closed builtin container graphs with immutable keys, using the implicit memo or literal `None`. |
| Functions | Exact signatures declared or inferred from concrete calls, scalar defaults, and checked bodies; direct positional and keyword calls; positional-only, keyword-only, and read-only variadic positional parameters including typed tuple slices; exact callable values, bound methods, and noncapturing lambdas; direct and mutual recursion with resolved signatures |
| Types | `int`, `float`, `bool`, `str`, `bytes`, `None`, sealed `pathlib.Path` and `subprocess.CompletedProcess[str]`, `typing.TextIO` and `typing.BinaryIO`, the sealed builtin `Exception` family, fixed nominal classes, string-valued `enum.StrEnum` and `typing.Literal`, concrete `list[T]`, `dict[K, V]`, and `set[T]`, fixed tuples such as `tuple[str, int]`, exact `typing.Callable[[T1, T2], R]` signatures, `str \| bytes`, and `T \| None`. Each native local has one storage type. |
| Classes | Fixed fields, explicit or dataclass-generated initialization, typed instance/class/static methods, properties with optional setters, method-local `typing.Self`, alias-visible mutation, and frozen dataclasses |
| Statements | Single-target and chained assignment; nested and starred unpacking of fixed tuples, lists, strings, and bytes, annotated assignment, numeric augmented assignment, local string/bytes `+=` and bytes `*=`, dictionary entry deletion, `if`/`elif`/`else`, structural `match`/`case`, `while`, `for` over ranges, strings, bytes, concrete containers, or supported iterator pipelines, loop `else`, `break`, `continue`, `return`, `pass`, `assert condition[, string_message]`, `raise`, `try`/`except`/`else`/`finally`, and builtin file/workspace `with` |
| Conditions | Truth tests for every supported concrete type; operand-returning `and`/`or`, boolean `not`, and short-circuit evaluation; conditional expressions `yes if condition else no`; assignment expressions `(name := value)`; local optional narrowing |
| Integers | Arbitrary precision; `+`, `-`, `*`, `//`, `%`, `&`, `\|`, `^`, `<<`, `>>`, and `divmod`; `/` returns a correctly rounded float; unary `+`/`-`/`~` and `abs`; all six value comparisons, including chains |
| Floats | Binary64 literals and exact storage; `+`, `-`, `*`, `/`, `//`, `%`; integer powers and checked powers of nonnegative floats, unary signs, `abs` and `round(x)`; all six comparisons; mixed integer arithmetic and exact mixed comparisons; explicit numeric/string conversions |
| Lists | One exact element type, including nested containers and classes; literals and starred displays, `list()` and `list(iterable)`, stable `sorted` and `list.sort` with scalar, record or fixed-tuple keys, shallow concatenation, repetition, and slicing, checked negative indexing, indexed assignment, iteration, `append(value)`, `extend(source)`, `pop()`, `len(...)`; alias-visible mutation |
| Dictionaries | Exact `int`, `str`, string enum, `bytes`, `Path`, or immutable fixed-tuple keys and one concrete value type; literals and `**` displays, contextual `dict()`, lookup/write/delete, numeric augmented writes, `in`/`not in`, `get`, `setdefault(key[, value])`, `len`, and insertion-ordered key/items iteration |
| Sets | Exact `int`, `str`, string enum, `bytes`, `Path`, or immutable fixed-tuple elements; literals and `*` displays, contextual `set()`, `add`, `discard`, `in`/`not in`, `len`, and iteration with unspecified order |
| Comprehensions | Eager list, dictionary, and set comprehensions; immediately consumed generator expressions; nested `for` clauses and truth-tested filters; isolated target bindings |
| Tuples | Fixed tuples have one type per position; starred displays in function bodies can produce runtime-sized tuples. Literals, checked indexing, nested/starred unpacking into names, fields, and subscripts, and `len(...)`; immutable slots; value equality for immutable field shapes and lexicographic ordering for ordered scalar shapes |
| Strings | Immutable UTF-8 text, literals, scalar, record, and list f-strings and `!r`, named and literal positional `str.format` fields, signed decimal integer and bounded fixed/percent formats, `textwrap.dedent`, concatenation, equality/inequality, Unicode scalar length, indexing, slicing and iteration, bounded `split`/`rsplit`, `splitlines()`, stripping, prefix/suffix checks, `find`, `partition`, `isspace`, `join(iterable)`, `replace(old, new)`, input and output |
| Regular expressions | Fixed text and bytes patterns, matching and captures, text iteration and substitution, restricted `findall` and `split`, escaping, and cache purging |
| Bytes | Immutable bytes; literals, construction from an integer count or `list[int]`, concatenation/repetition, all value comparisons, indexing/slicing/iteration, `len`, Python byte repr, strict UTF-8 encode/decode |
| Paths | Native POSIX `pathlib.Path`; lexical joining and components, equality and ordering, text I/O, filesystem predicates, directory creation/removal, unlink/replace, directory iterators and recursive globbing |
| Workspaces | Stored or direct `TemporaryDirectory` and `nullcontext` scopes with typed enter values and recursive cleanup |
| Files and arguments | Explicit UTF-8 text and binary file modes, buffered line iteration, binary `read(n)`, read-only `gzip.open`, shared cursors, `with` cleanup, and one shared mutable `sys.argv` list |
| Processes | Synchronous `subprocess.run` with string arguments, captured UTF-8 text, working directories, replacement environments, checked status, and `os.environ.copy()` snapshots |
| Builtins | `print` for scalar arguments, a path, an exception, a set, or a record; `repr(value)` for supported data values; `input()` without a prompt; `bool()` or `bool(value)`; `int(int_or_float_or_bool_or_string)`; `float()` or `float(int_or_float_or_bool_or_string_or_bytes)`; `str()` or `str(int_or_float_or_bool_or_string_or_bytes_or_None_or_path_or_exception_or_record)`; `abs(int_or_float_or_bool)`; `len(string_or_bytes_or_container)`; `list([iterable])`; `sorted(iterable, key=callback_or_None, reverse=bool)`; integer `sum(iterable[, start])` and numeric list `sum(values)`; `min(integer_generator)` and `max(integer_generator)`; `any(iterable)` and `all(iterable)`; immediate `map(callback, iterable)`, `filter(predicate_or_None, iterable)`, `zip(iterable, ..., strict=condition)`, `reversed(sequence)`, and `enumerate(iterable[, start])`; contextual empty `dict()` and `set()`; `range` with one to three integer arguments at an iteration boundary |

Use `int(flag)` to store a boolean in an integer list.

For `rows = []`, a later `rows.append(value)` or `rows.extend(values)`
can supply the element type, even inside a loop or conditional. If
`fields(line)` returns `list[str]`, appending its result makes
`rows` a `list[list[str]]`. Extending with the same result makes it
a `list[str]`. Resetting `rows` to `[]` keeps that type. All writes
must fit it, including writes through an alias.

The same rules apply to each list in `names, sizes = [], []`. A call
like `show([])` can use the element type inferred from a later
`show(["one"])`. Without evidence from a write, annotation, call or
return, an empty list still defaults to `list[int]`. Several assignments
may reach the same write. When a local already has a fixed native layout,
that layout can determine the element type across branches, loop back
edges and exception handlers. This does not prove the local is bound.
Every read still needs definite assignment and each write must type-check.

The [ty reaching-definitions review](https://github.com/astral-sh/ruff/pull/29685#discussion_r4463081956)
discusses how synthetic loop headers affect the search for a single
definition. Imre keeps that requirement for forwarding an expression.
A layout hint uses the checked slot and leaves the control flow intact.

No annotation permits `Any`, an unrestricted union, an untyped object, or a foreign container to enter native storage. ty checks ordinary Python typing first; Imre additionally enforces exact types, definite assignment, fixed bindings, and every container write. Suppression comments cannot waive Imre's contract.

If the last statement of a function is a `for` loop over a list or `zip` without `else`, a scalar loop item can reuse an unannotated local name of a different type. This requires a simple name or flat tuple of names, an iterable expression that does not use the old binding, and no local functions or named generators. The new binding takes effect only on a successful iteration.

For a fresh comprehension such as `rows = [[] for _ in parts]`, an indexed
append such as `rows[part].append(line)` can supply the inner element type.
The checker can learn that type from a loop over a local list or unpacked
`zip` of lists. Later writes must fit the inferred layout.

In annotations, `typing.List`, `typing.Dict`, `typing.Set` and `typing.Tuple`
accept the same type arguments as their built-in counterparts.

A fresh local initialized with `{}` or `dict()` can take its concrete key and value types from the first indexed assignment later in the same suite. This works when the checker knows both scalar types. For an assignment of `set()`, a subsequent `d[key].add(item)` can supply the element type. All stores, including through aliases and across branches, must agree with the inferred layout.

Block indentation compares tab stops of eight columns with the alternate one-column indentation. Tabs in continuation lines and formatted-string expressions are whitespace. Source files restrict form feeds in block indentation and formatted-string expression indentation. For explicitly joined indentation, the pinned parser requires at least one physical prefix long enough to encode the active suite depth when its token stream needs correction. Blank lines, comment-only lines, ordinary continuation lines and string data can contain tabs and form feeds. Physical CRLF and CR newlines are normalized to LF before parsing, including inside string literals, as in Python. An optional encoding declaration must spell `utf-8`, `utf_8`, or `utf8` (case insensitive). Other declared encodings and literal NUL bytes in source are rejected; escaped NUL characters in strings are supported.

The compiler bounds syntax complexity before parsing each module. Deeply nested blocks, delimiters, or long chains of operators can exceed the limit. Splitting a long expression into intermediate assignments reduces its depth.

Fixed layouts exclude arbitrary decorators, reflection, dynamic attributes, general generator functions, escaping iterator values, slice assignment and deletion, open-ended argument expansion, untyped variadic parameters and arbitrary object identity comparisons. Function defaults support scalar literals and certain module lists. By default the compiler checks every function and branch. A closed entry profile can select particular branches of reachable functions. Recursive calls with resolved signatures count active Python frames against the current recursion limit. The compiler grows the native stack at entries on checked call cycles.

## Inferred function signatures and iterable consumers

Parameter and return annotations are optional when the closed source graph supplies enough concrete evidence. A missing parameter type can come from a scalar literal default, a captured module list or a known direct call. Once all parameters are concrete, the checker infers the return type from the body, including supported nullable returns and implicit `None` on a falling-through path. Known types propagate through imported functions, direct methods, constructors and comprehension bodies.

```python
def checksum(text):
    digits = list(map(int, text))
    return sum(digits) % 10

print(checksum("12345"))
```

For this call, Imre infers `checksum(str) -> int`. A function with a native signature needs a concrete type for each parameter and its result. If `imre check` cannot infer the signature of an unused function, annotate it or use `imre check --reachable-only` to check what the default build needs.

An unannotated function needs one compatible signature across its calls.
Calling `def show(x): return x` with both an integer and a string does not
give Imre a single parameter type. Split the function or use the same type
at each call. An annotation constrains callers. For example, a function with
`value: int | None = None` accepts an integer or `None`, and passing a
string is a build error. Mutable aliases must agree on element storage.

`list()` creates an empty list with the contextual element type, defaulting to `list[int]`. `list(source)` makes a shallow copy of a concrete list, string, bytes, dictionary keys/items, set, range, enumeration, or fixed tuple. All copied elements must fit one supported destination type; an existing source container retains its own layout and alias behavior.

`items.copy()` takes no arguments. Like `items[:]`, it creates a new outer list and shares the elements with the original. Replacing an entry affects only that list. Mutating a shared element is visible through both lists.

`left + right` evaluates both lists before copying their elements into a fresh list. Both inputs have the same element type. If an element is a nested list or a record, the result shares that object with the input lists.

`in` and `not in` support integer and string lists. An integer needle may be optional: a subprocess return code of `None` is absent from `[0, 1]`. Integer membership uses value equality, including for integers too large to fit in a machine word.

`items.index(value)` returns the first matching position or raises `ValueError`.
It accepts one argument on lists of ordered scalars or fixed tuples of ordered scalars.
A local function annotated with `-> tuple` must return one inferred fixed tuple layout.

`sorted(source, key=callback, reverse=condition)` returns a fresh list. Both keywords are optional. `key=None` compares the elements themselves, and `reverse` defaults to false and requires an exact `bool`. Keys may be exact integers, booleans, strings, string enums, bytes, POSIX paths, or fixed tuples recursively containing those scalar types. A `list[int]` may also serve as a key. These lists compare lexicographically by their contents after all key calls, with a shorter common prefix first. A sealed record with a native `__lt__` returning `bool` may serve as a key. Tuples may also contain immutable ordered records and fields whose exact type is `None`. A flat tuple of ordered scalars may include float fields. NaN in any such field raises `ValueError` before reordering. Bare float keys, nested float tuples, nullable fields and mutable containers are unsupported. Every key has the same concrete shape, and tuples compare lexicographically. Input and keyword expressions evaluate in source order, then the source is fully materialized before any key callback runs. Each key is evaluated once in input order. Sorting is stable in both directions, so equal keys retain their input order even with `reverse=True`. A callback may mutate the original source or its elements and may raise. The copy already contains all input elements when the first callback runs.

`values.sort(key=callback, reverse=condition)` accepts the same keys and updates the list in place. It returns `None`. Aliases observe the new order. During key evaluation the list appears empty until a callback adds elements. If a key raises, the list regains its original membership and order and the exception propagates. If keys succeed after a callback appends to the list, the sorted original elements are restored and the sort raises `ValueError`.

`functools.reduce(function, iterable[, initial])` folds a native iterable from left to right. The optional seed can also be passed as `initial=`. Without it, the first item becomes the accumulator and an empty input raises `TypeError`. The binary callback can be an exact function, bound method, or noncapturing lambda. Its return value must fit the accumulator's layout on every step. Passing `operator.add` directly folds with native addition under the same constraint.

`sum(source[, start])`, including `start=`, consumes exact integers and defaults to zero. Its source can be any supported concrete iterable whose yielded values are integers, including fixed tuples such as `divmod(...)`. A fixed tuple or immediate generator may also contain only booleans. Mixing integers and booleans in a fixed tuple requires explicit conversion. For example, `sum(file.passes for file in files)` counts the true values. The generator acquires its outer iterator before `start` runs, then evaluates each projection once. The start and the result are exact, arbitrary-precision integers, including for an empty generator.

Without an explicit start, `sum` also accepts a materialized `list[float]`
or a `list[object]` of native integers, booleans and floats. Integer totals
remain exact until the first float. The float path follows Python 3.14
compensated addition, including its rules for overflowing integer prefixes.
An empty list returns the integer `0`. A nonempty float literal has a
statically known float result. For a list whose length can be zero, keep the
result as an object or narrow it before using a float-only operation.

Scalar `math` calls accept concrete numbers. Use `int` or `bool` for integer-only operands.
`gcd` and `lcm` take any number of positional operands. `isqrt`, integer
rounding and integer logarithms handle arbitrary-precision inputs. `log`
accepts a positional base. `frexp` and `modf` return native tuples.
`isclose` accepts named tolerances and `nextafter` accepts `steps=`.
Transcendental results depend on the platform math library and may differ
from CPython in the last bits. These operations require a statically resolved
function. Unpacking arguments and user-defined numeric conversions are outside
this subset.

`math.fsum` reduces a native numeric iterable incrementally and retains rounding
residuals. Intermediate overflow and conflicting infinities raise Python
exceptions. `math.dist` accepts two numeric lists or tuples and checks their
dimensions before converting their coordinates. `math.hypot` accepts positional
numbers or a single unpacked numeric list or tuple.

`math.prod(source, *, start=1)` multiplies integers and floats in order and
preserves the start's type on empty input. An integer product stays exact until
the first floating-point factor. For a variable-length float iterable, use
`start=1.0` when the result must always be a float. A zero factor still
consumes later items and propagates their exceptions.

Direct `statistics` calls accept a homogeneous integer or float list, or
a homogeneous tuple literal. This includes `mean`, `fmean`, `geometric_mean`,
`harmonic_mean`, `median`, `median_low`, `median_high`, `median_grouped`,
`variance`, `pvariance`, `stdev`, `pstdev`, `mode` and `multimode`.
Modes also accept string elements. `covariance` and linear `correlation`
require matching input types. `median_grouped` accepts a float interval.
`quantiles` accepts an integer `n` and a literal `"exclusive"` or
`"inclusive"` method. Use float data or an integer literal sequence
with at least two elements, because a singleton retains its element type.

Integer `mean`, `median`, `variance` and `pvariance`, as well as
`harmonic_mean`, can return either an integer or a float. The native
`object` representation preserves the actual scalar for printing and
equality tests. Use `fmean` when subsequent arithmetic needs a float.
Medians, quantiles and modes raise `StatisticsError` if the data include
a NaN, whose ordering and identity are ambiguous. Weights,
precomputed centers, generators and mixed numeric lists are unsupported.

`heapq` supports all five in-place operations (`heapify`, `heappush`,
`heappop`, `heapreplace`, `heappushpop`) and their Python 3.14 `_max`
counterparts on exact lists. Elements may be integers, booleans, strings,
bytes, floats, or flat tuples of ordered scalar fields. For tuple priorities,
`heapify` checks the whole input for NaN. Incremental operations check the
incoming priority and root and detect unordered comparisons along the sift
path. A NaN found during a sift raises `ValueError` and can leave the heap
modified. Bare float heaps retain Python's strict less-than behavior for NaN. For a fresh local
`queue = []`, a direct `heappush` can establish the element type.

`nsmallest` and `nlargest` use a stable heap of up to `n` candidates.
`merge` lazily consumes matching lists in order and accepts a boolean
`reverse`. These operations require a total order, so float elements, tuples with float fields
and custom key functions are unsupported.

`map(str, source)` supports scalar values, paths, and records with a checked string conversion. Conversion happens as each item is pulled.

An immediate `map(int, source)` converts each item using the ordinary checked `int` conversion. Inputs may yield exact integers, floats, booleans, or strings. Conversion proceeds lazily as the enclosing consumer iterates; input expressions, iterator creation, the optional sum start, and conversion failures retain Python evaluation order. Mutable sources remain live and keep the existing dictionary/set mutation checks. User callbacks follow the exact callable contract below. A map cannot escape into storage, and user-defined iteration protocols remain unsupported.

`itertools.repeat(object[, times])` retains the original object. Aliases, `iter(it)`,
`next(it[, default])`, and ordinary loop and list consumers share its position.
Omitting `times` repeats forever; a nonpositive integer exhausts immediately.
`operator.length_hint(it[, default])` returns the remaining finite count or the
default for an unbounded repeat. A finite repeat's repr shows the current count.

`itertools.islice(source, stop)` and `islice(source, start, stop[, step])`
consume only the underlying items needed to reach each result. Exhausting a
finite slice advances a sufficiently long source to `max(start, stop)`. The
cursor releases its source on exhaustion or a pull error. `cycle(source)`
retains each item from its first pass and then replays those same objects.
Sources include supported cursors, ranges, lists, strings, bytes, dictionary
keys, sets and homogeneous fixed tuples. A list stays live during iteration.
`count(start=0, step=1)` supports integers of any size and floating-point starts
with integer or floating-point steps. A floating-point step with an integer
start requires a mixed numeric element type and is currently unsupported.

`tee(source[, n])` forks one source cursor. Each fork reads each buffered
item at its own pace. Forking an existing fork copies its current position and
shares the buffer. Deleting a bound cursor local drops that reference. The
current fixed-tuple return layout requires a literal fork count from 0 to 256.

`itertools.chain` accepts a fixed number of positional iterables with one exact
element type. A loop, comprehension, or immediate consumer can use the chain.
It evaluates source expressions left to right, then acquires each iterator on
reaching its source. A second `Path.glob` sees directory changes made while
consuming the first glob.

`list(difflib.ndiff(before, after))` compares two string lists, including supported
read-only `Sequence[str]` parameters. Line alignment, intraline Unicode hints,
and popular-line handling follow CPython 3.12 with its default junk filters.
The compiler can also pass the result to a parameter consumed immediately by `list`.
The list snapshots both inputs. Changing an input or a shallow copy afterward
preserves ordinary list semantics. A program that selects added or removed rows
and sorts by the text after the two-character tag can skip intraline comparisons.
Reading the raw rows yields the original ordering and `? ` guides.

`unidiff.PatchSet(text)` reads unified text patches, including Git file metadata.
Iterating a patch set yields files; iterating a file yields hunks. The supported
projections are `patch_set.modified_files` (a fresh list), `file.path`,
`hunk.source_start`, and `str(hunk)`. The hunk string includes its canonical
header and preserves the line endings and no-newline markers in the patch.
Invalid hunk boundaries raise `unidiff.UnidiffParseError`. These patch objects
are read-only; mutation, per-line objects, byte inputs, and metadata-only parsing
are outside this surface.

`itertools.batched(iterable, n, *, strict=False)` creates a native cursor
over a concrete iterable. A short final tuple is yielded unless strict
mode raises `ValueError`. `itertools.zip_longest` supports immediate
consumers and an optional `fillvalue`. Each result column must have a
native type that represents both its items and the fill value. A source
that runs out is never advanced again.

`itertools.pairwise`, `compress`, `filterfalse`, `takewhile`, `dropwhile` and
`starmap` compose directly with loops, comprehensions and reductions. They
take positional arguments and pull on demand. `starmap` needs fixed tuple
items and a callback matching the fields. The predicate adapters accept
`bool` or a typed callback, and `filterfalse` can also take `None`.
For example, `sum(b - a for a, b in pairwise(samples))` retains the
previous item without copying the input.

`itertools.groupby(source, key=...)` groups consecutive items with equal keys. In a
`for key, group` loop, the first statement can iterate over the group with
`for member in group`, assign `list(group)` to a separate local,
or use it in a positional argument, as in `print(key, len(list(group)))`.
Earlier arguments are evaluated before the group is drained. The inner
loop pulls members on demand. The materialized list can be stored or mutated.
The grouper name must be fresh and can only be used by that first statement.

```python
from itertools import groupby

for title, group in groupby(["alpha", "apple", "beta", "again"], key=lambda word: word[0]):
    words = list(group)
    print(f"{title} {len(words)}")  # a 2, then b 1, then a 1
```

Omitting the key or passing `None` groups by the items themselves. A typed key
function runs once for each item pulled. Filling one group reads the first item of
the following group and keeps its key for the next iteration. Key equality supports
integers, booleans, strings and string enums, bytes, paths, `None`, and fixed tuples
of supported immutable fields.
The compiler rejects source iterators that could keep an open file or a dynamically
bound callback alive through the grouper. A bound key function can own a file
itself and retains it for the lifetime of the last bound group.

## Callable values and callbacks

A conditional expression can choose between class constructors with a
unique most-specific common base and a compatible initializer. Imre checks
both classes against the base's calling convention, including keyword
names and defaults, as for an explicit `type[Base]` annotation. The selected
class keeps its identity. Calling it constructs the actual subclass.

When a function passes an argument straight through to an unannotated
callback, Imre can infer the callback parameter from a concrete sibling
argument. This includes a one-clause list comprehension that passes an
element, a range index or a tuple of such values. The callback body and
all callers still have to agree on a single signature.

`typing.Callable[[int, str], bool]` and `collections.abc.Callable[[int, str], bool]` describe the same exact parameter sequence and return type. Module functions, bound/unbound instance methods, class methods, and static methods can be assigned to local variables, passed as arguments, and returned. A bound method owns its receiver, so rebinding the original variable does not invalidate the method, while mutations of that same receiver remain visible. `Callable[[], R]` supports zero arguments. Optional callable locals and parameters require a successful `None` check before invocation.

```python
from typing import Callable


def apply(operation: Callable[[int], int], value: int) -> int:
    return operation(value)


print(apply(lambda value: value * value, 12))
print(sum(map(lambda value: value + 1, filter(None, [0, 2, 3]))))
```

Indirect calls evaluate and retain the callable before evaluating arguments from left to right. A call through a fixed-layout callable takes all its arguments positionally. An annotation such as `Callable[[int, str], bool]` records their types and order. Parameter and result types must match exactly; callable variance and implicit numeric conversions are not supported. Functions with keyword-only parameters cannot become callable values.

A lambda supplied directly as the `key` of `sorted` or `list.sort` can
read enclosing locals. Each invocation reads their current values after
the input is collected, without creating an escaping closure.

Noncapturing lambdas obtain parameter types from an expected callable annotation, parameter, or return type, or from the input elements of `map`, `filter`, `sorted`, or `list.sort`. Their bodies are checked against that signature. The fixed callable layout excludes captured locals, `nonlocal`, lambda defaults, variadic parameters, and keyword-only lambda parameters. `Callable[..., R]` is also rejected. The fixed-layout type system rejects `Callable` storage in imported module globals, class fields, containers, and tuples, including optional or nested storage. For example, `def use(values: dict[str, Callable[[int], int]]) -> None` still receives a build diagnostic.

An annotated `def` directly inside another function can read enclosing typed
locals. Each direct call reads their current bindings after evaluating its
explicit arguments. Mutable captured objects retain their identity. A local
helper with positional parameters and no captures can also be a callback,
including in `sorted(map(fingerprint, rows))`.

`map(callback, source)` accepts one iterable and a one-argument exact callable, in addition to the existing `map(int, source)` conversion. `filter(predicate, source)` truth-tests each callback result and yields the original element; the predicate need not return `bool`. `filter(None, source)` truth-tests the elements themselves and preserves the source element type, including optional types. Both capture their callback and source at construction but invoke callbacks only when pulled. Short-circuit consumers skip later callbacks and failures. Source mutation remains visible under the ordinary list, dictionary, and set iteration rules. Callback errors use the existing exception and cleanup machinery.

## Lazy iteration pipelines

For examples that read UTF-8 files one line at a time, see the
[diagnostics](../benchmarks/applications/diagnostics.py) and
[FASTQ](../benchmarks/applications/fastq.py) programs. A private
`json.loads` result used only to compare one literal field with a literal
string can avoid building a document. When the line itself is also private,
Imre can check the field in the file's decoded buffer. It still validates the whole input
and raises lookup errors when the field is read. A sum of character
membership tests against an ASCII literal can count matching bytes directly,
even if the input contains non-ASCII characters.

Generator expressions, `zip`, `reversed`, `enumerate`, `map`, and `filter` compose directly in `for` loops, comprehensions, `list`, `sorted`, string `join`, integer `sum`, `any`, and `all`. The compiler fixes each yielded type and lowers the pipeline into native control flow. Returning a pipeline or passing it to an ordinary function remains unsupported.

`next(source[, default])` can consume an inline generator, `map` or `filter`.
It acquires the outer iterator, evaluates the default if present, then
stops at the first yielded item. Exhaustion without a default raises
`StopIteration`. An inline filter predicate can read surrounding locals.
Without a default, direct map/filter chains propagate a callback's
`StopIteration` unchanged. Imre rejects intervening adapters such as
`enumerate` when it cannot preserve that exception.

In a function, consecutive generator expressions can each have a fresh local name. Each name must appear exactly once as the next generator's leftmost iterable, the source of the next `for` loop, or the input of `sum`, `any`, or `all` in the next statement. This works in the function body and inside `with` and `try` bodies. If the compiler cannot prove the name private, use an inline expression. Assignment acquires the iterator immediately. A short circuit leaves the named generator suspended until the function exits.

```python
def squared_error(expected: list[int], actual: list[int]) -> int:
    return sum((left - right) * (left - right)
               for left, right in zip(expected, actual, strict=True))


def has_positive(values: list[int]) -> bool:
    return any(value > 0 for value in reversed(values))


def total(path: str) -> int:
    with open(path, encoding="utf-8") as stream:
        numbers = (int(line) for line in stream)
        positive = (n for n in numbers if n > 0)
        return sum(positive)
```

A generator expression evaluates its leftmost iterable and acquires that iterator immediately. Its remaining iterables, filters, and element expression run only as the consumer requests values. Enclosing local bindings remain live between requests; generator targets have private scope. Assignment expressions write to the enclosing scope, but a delayed write does not prove the target initialized after a possibly empty or short-circuited consumer.

A fixed constructor can consume a generator expression or `difflib.ndiff`
with a first assignment such as `self.rows = list(chunks)`. This requires
one use of the original input, the builtin `list`, fixed arguments and only
inert literals after the iterator argument. After `chunks = list(chunks)`
the new list is reusable. Retaining or inspecting that
iterator or consuming it again requires a live cursor. These constructor
calls can still fail to compile.

A synchronous top-level generator function can feed a loop, comprehension, or immediate consumer such as `sum`. A standalone `yield value` can appear at multiple points, including branches and nested loops. Use `Iterator[T]` to declare the item type. Without an annotation, the checker needs one concrete type from a yield it can reach before checking a recursive consumer. Every yield must conform to that layout. Arguments are evaluated at creation. Execution starts on the first pull. Each pull resumes immediately after the previous yield.

A saved generator call creates a lazy cursor. Aliases share its position. A short-circuiting consumer can leave the cursor suspended, and a later consumer resumes it. The producer releases its private state on exhaustion or final release. An error leaves the cursor exhausted. When an assignment has a single consumer, the compiler can keep the producer private across intervening numeric initializations.

A guarded header may delegate to a fresh checked producer with a terminal `yield from`. Imre also recognizes the checked tokenizer row loop with an exception handler. Other suspensions in `try` or `with` suites are unsupported. A bare return ends the sequence. Items cannot own finalizable resources. General delegation, `send`, `throw` and asynchronous generators remain unsupported.

For simple filters and projections over a text stream or `enumerate(stream)`, Imre can run the producer directly in the consumer's loop. More complex supported producers use a suspended native frame. Both paths wait until the first pull to acquire the file iterator and share its position with other readers.

`zip` evaluates its arguments in source order and pulls inputs from left to right for each fixed tuple. It stops at the shortest input by default. Its optional `strict` keyword is truth-tested at construction; a true value raises `ValueError` when exhaustion reveals unequal lengths. Later inputs are probed only when required to detect a mismatch. A consumer that stops early can therefore finish before a mismatch becomes observable. Zero inputs produce an empty iteration.

`reversed` accepts concrete lists, Unicode strings, bytes, ranges, and homogeneous fixed tuples. A reversed list captures its starting index at construction, then reads live elements at descending indexes. Appended tail elements are not visited; an index outside the current list bounds exhausts the iterator when the next item is requested. String traversal yields Unicode scalar strings, and reversed ranges preserve arbitrary-precision bounds. Dictionaries, sets, generator expressions, and other iterator pipelines cannot be passed to `reversed`.

`min` and `max` accept two or more positional values of the same numeric type
or one iterable of exact integers or floats. Each item is visited once.
The first minimum or maximum wins, including ties between signed zeros.
An initial NaN remains the winner and a later NaN cannot replace it.
Lists of integers, floats, or strings also support a matching `default`.
The default expression runs even when the list has items.
With no default, an empty iterable raises `ValueError`.
Mixed integer and float inputs and the `key` argument are unsupported.

`any` and `all` truth-test yielded values and return a boolean. `any` stops at the first true value and returns false for an empty input; `all` stops at the first false value and returns true for an empty input. Skipped elements, conversions, filters, and strict-zip probes do not execute. All source expressions still must type-check.

## Passing numeric data to C

Use `array` from the standard library to allocate aligned, writable storage.
For example, this gives eight doubles a two-row shape without moving them.

```python
from array import array

values = array("d", [float(i) for i in range(8)])
matrix = memoryview(values).cast("B").cast("d", shape=[2, 4])
assert len(matrix) == 2
assert matrix.tobytes() == values.tobytes()
```

- Construct an array from a literal typecode (`"f"` or `"d"`) and a
  `list[float]`. Read its elements with integer indices. Arrays and views
  support `len` and `tobytes()`.
- A view covers the whole array. Casting through `"B"` lets you supply
  a shape without copying the data. Imre checks the shape against the byte
  length at runtime. For a numeric cast, the compiler must be able to prove
  that the format matches the original allocation.
- Use `array[float]` and `memoryview[float]` in function and extension signatures.
  These annotations accept either backing precision, so reshape data before
  passing it through an annotated parameter.

The compiler rejects resizing, slicing, read-only sources and storing
arrays or views in other containers. To pass a matrix like this to C and
read back scores, [run the Biopython example](extensions.md#try-biopythons-motif-scorer).

## Typed JSON boundaries

`json.loads(text)` and `json.load(stream)` accept JSON arrays, objects, and
scalars. `json.loads` accepts strings and bytes; `json.load` reads a text or
binary stream from its current position. Binary input detects UTF-8, UTF-16,
and UTF-32 with or without a byte order mark. A document supports string keys,
integer indices, length, truth tests and iteration. A key or index may
come from another parsed value, as in `rules[result["ruleIndex"]]`.
A string membership test checks object keys, array elements or substrings.
`str(value)`, `print(value)` and default f-string fields such as `f"{value}"`
display the decoded value. For a plain or decoded string, `int(value, 16)`
and `int(value, base=16)` parse hexadecimal text. A non-string JSON value
raises `TypeError` and invalid digits raise `ValueError`.
Array iteration yields values and object iteration
yields keys in insertion order. Two parsed values support `==` and `!=`:
list order matters, dictionary key order does not, and numbers compare by value.
Select a value into a concrete scalar or
`dict[str, Any]` at a checked boundary. The latter is a read-only JSON view,
with `.get()` on string keys, scalar or empty-list defaults, and nested iteration.
Original array roots keep their mutable list identity. Malformed JSON raises
`json.JSONDecodeError`, with the original decoded `doc`, short `msg`, character
offset `pos`, and one-based `lineno` and `colno`. The standard decoder uses a heap stack for
deep input and raises `RecursionError` above 50,000 open containers. CPython's accelerator
and pure decoder reach different limits depending on the platform and recursion context.
The explicit typed schema decoder and the encoder retain their 128-container limit. Strings use
Unicode scalar values. Integers retain their exact precision. The standard
reader also recognizes `NaN`, `Infinity`, and `-Infinity`.

`json.JSONDecoder()` and `json.decoder.JSONDecoder()` create a reusable decoder.
Its `decode(s)` method accepts Unicode text; `memo` returns the same dictionary
on each read from that instance. Keys repeated within one document share the
same string object. Separate decodes have independent key namespaces. Like
CPython's default decoder, scanning does not consult or clear entries that a
caller inserts into the public `memo` dictionary. A saved `json.loads` function or bound
`decoder.decode` method can be passed as a callable. Iterating a decoded value
checked as `dict[str, Any]` yields its actual string keys in insertion order;
sorting those keys preserves their owners.

Parsed strings and arrays support slicing. Parsed strings also support
`partition`, `split`, `rsplit`, `strip`, `lstrip`, `rstrip`, `startswith`,
`endswith`, and `find`. Using one of these methods on another JSON kind
raises `AttributeError` before the arguments are evaluated.

A parsed JSON value can serve as a sort key, as in
`sorted(document["rows"], key=lambda row: row["name"])`. If comparisons
are needed, the keys must be all strings or all numbers. Numeric comparison
includes booleans and retains integer precision when comparing with floats.
NaN, containers, null, and mixed strings and numbers raise `TypeError`.
Equal keys keep their original order, including in reverse sorts.

`json.dumps(value)` returns a string and `json.dump(value, stream)` writes to
a text stream. Both accept scalar values, typed lists, tuples, dictionaries
with string or integer keys, and parsed documents. Fresh nested list and dict
displays can mix JSON types. A local dictionary used only for serialization
can also mix fields such as a list of paths, a count and a status string.
Give each field a distinct string literal key. Both functions accept `indent` (integer, string,
or `None`), `ensure_ascii`, `allow_nan`, `sort_keys`, and `separators`.
Separators are unpacked as the item separator and key separator; sorting
compares dictionary keys before converting them to JSON strings.
Defaults match Python's separators, escaping and nonfinite number spellings.
Dynamic hooks, arbitrary mapping keys, and general `Any` remain outside this
boundary.

To edit a nested object, keep the parse and the edit in the same scope.
In this example, updating `artifact` changes the `manifest` that
`json.dumps` writes.

```python
import json


def record_checksum(text: str, name: str, digest: str) -> str:
    manifest = json.loads(text)
    artifact = manifest["artifacts"][name]
    artifact.setdefault("checksums", {})["sha256"] = digest
    return json.dumps(manifest, indent=2)
```

Imre can trace a nested write through subscripts, single-assignment
locals, `.get()` and values from a `for key, value in table.items()`
loop back to a fresh `json.load` or `json.loads`. These references
share a native dictionary. As in Python, `setdefault` evaluates its
default on every call and inserts it only when the key is absent.

Writable documents support up to 128 nested containers and must stay
acyclic. If Imre can't trace the write, compilation fails. Passing a
read-only table to a helper and mutating it there is unsupported.

For a local that only receives top-level field assignments and then
goes directly to `json.dump` or `json.dumps`, Imre can leave the
nested values in read-only storage.

```python
import json


def merge(base: str, patch: str, key: str) -> str:
    result = json.loads(base)
    change = json.loads(patch).get(key)
    if change is not None:
        result[key] = change
    return json.dumps(result)
```

Here a missing key or a null patch value leaves the destination unchanged.
Replacing a key keeps its position. A new key goes last. The destination
must be an object when an update executes.

`dataclasses.asdict(instance)` can snapshot an exact dataclass with string,
integer, boolean, float or nullable scalar fields. Nested mutable fields and
custom factories are unsupported. A string-keyed JSON object can mix this
snapshot with scalar fields, including `StrEnum` members. The display must
go directly to the encoder or into a local dictionary used only to collect
and encode those rows. A Python reader could observe the enum's identity,
so an alias or another use of the dictionary prevents this conversion.

An array selected into `list[dict[str, Any]]` exposes read-only row views that
can outlive the file. The list supports indexing, iteration, concatenation,
and slicing. Item assignment and mutating list methods are rejected, including
through aliases and function parameters. Lookup checks the row's actual JSON
kind when it is used. Typed scalar or list fields check the selected field's
kind at assignment. Immutable JSON can participate in dataclass equality and
representation. Adding JSON values follows Python's numeric and sequence rules,
and `isinstance(result, int)` can guard the result before storing it as an integer.

`from imre.json import decode, encode` exposes explicit Imre APIs. `decode(text, Schema)` takes a string and a statically resolved record class, `list[T]`, or `dict[str, T]`, returning that exact type. Scalar and optional roots are not accepted by the decoder. Import aliases and first-party re-exports preserve the intrinsic identity. The native decoder constructs existing typed records, lists, and dictionaries directly, without exposing unknown values or `Any`.

```python
from dataclasses import dataclass, field
from imre.json import decode, encode

@dataclass(slots=True)
class Item:
    name: str
    amount: int = 0

@dataclass(slots=True, kw_only=True)
class Report:
    items: list[Item] = field(default_factory=list)

report = decode('{"items": [{"name": "query"}]}', Report)
print(report.items[0].amount)
items = decode('[{"name": "query", "amount": 3}]', list[Item])
print(encode(items, indent=2, ensure_ascii=False))
```

Field annotations define the JSON schema. Supported values are `int`, `float`, `bool`, `str`, `None`, nullable forms, exact lists, string-keyed dictionaries, and nested records with acyclic field types. Dataclass-generated constructors satisfy the structural initialization requirement, including keyword-only and frozen records. An explicit constructor must match every field by name and assign `self.field = field`; it may also replace a defaulted optional list parameter with `[] if field is None else field`. Computed or side-effecting initializers are rejected for decoded classes. Classes used only by `encode` retain their ordinary constructor rules: encoding reads their declared fields without running initialization code. The decoder applies the proved writes directly rather than running arbitrary initialization code. Inside a class method, `decode(text, cls)` uses that method's statically bound class.

A field without a parameter default is required. Scalar parameter defaults apply only to missing keys. Dataclass `field(default_factory=list)` and the explicit fresh-list idiom create separate empty lists for missing fields; explicit JSON `null` still fails a nonnullable list annotation. An optional list with a factory receives `[]` when missing and `None` for explicit `null`. Explicit initializer defaults remain authoritative even when the dataclass field separately declares a default or factory. Missing optional fields are not automatically optional: they need a default to permit absence. Unknown fields are syntax-checked and ignored. Repeated known fields are rejected, including escaped spellings of the same key; repeated unknown fields and duplicates inside ignored objects are ignored.

Decoded dictionaries require exact string keys and reject duplicate keys, including escaped spellings that decode to the same string. Their insertion order follows the input. Non-string dictionary schemas, tuples, sets, bytes, and resource handles are outside the JSON boundary.

Integer fields accept integer tokens of arbitrary precision, excluding booleans, decimal points, and exponents. Float fields accept integer or fractional/exponent tokens, converting to finite binary64; overflow is an error. Integer `-0` converts to positive floating zero, while `-0.0` retains its sign. JSON constants `NaN` and `Infinity`, trailing data, malformed input, schema mismatches, and more than 128 nested object/array levels raise `ValueError`. The nesting limit includes ignored data. Stored strings and decoded record keys must contain Unicode scalar values; ignored values are not materialized. Error wording is not a CPython `json.JSONDecodeError` compatibility promise.

`encode(value, /, *, indent=None, ensure_ascii=True)` returns a string from the same supported value shapes, including scalar and optional roots. It preserves record declaration order and dictionary insertion order. `indent` accepts `None` or an exact integer; zero and negative values insert newlines without indentation. `ensure_ascii` requires an exact boolean. Default compact output uses Python's `", "` and `": "` separators; indented output omits spaces after commas. Integers retain arbitrary precision, finite floats use Python-compatible decimal spelling, and nonfinite floats raise `ValueError`. Encoding enforces the same 128-container nesting limit. It walks concrete storage directly, invokes no user hooks, and does not build an intermediate dynamic JSON tree. The value and keyword expressions evaluate once in source order before encoding starts.

The checked CPython implementation lives in `stdlib/imre/json.py`. Add `stdlib` to Python's import path when running the same source, for example `PYTHONPATH=stdlib python3 program.py` from this repository. The native compiler recognizes the sealed import without executing that module. It rejects a first-party file that shadows the intrinsic namespace.

## Reading TOML

`tomllib.loads(text)` and `tomllib.load(stream)` use CPython 3.14's TOML
1.0 grammar. `load` reads a binary file or `io.BytesIO` from its current
position to EOF. You can read a lockfile without declaring every field in it.

```python
import tomllib


def locked_windows_version(path: str) -> str | None:
    with open(path, "rb") as f:
        lock = tomllib.load(f)
    for package in lock.get("package", []):
        if package.get("name") == "windows":
            return package.get("version")
    return None
```

When the table layout is unknown at compile time, `lock` is a native
read-only view. You can index it, use `.get()`, and iterate over tables and
arrays after the file closes. Unrelated fields can have different types.
Storing a view in a mutable document is rejected if the assignment
would lose Python’s sharing of nested containers.

In this example, a missing version returns `None`. An integer version raises
`TypeError` because Imre checks the annotated return type. Date and time
values keep their type. You can call `str()` on a parsed date or time.
Passing one directly to `json.dumps` raises `TypeError`. You can compare two
parsed values for equality. To compare a parsed value with a string
variable, first read the field into a variable annotated as `str`. String
literals such as `"windows"` need no annotation.

To obtain mutable containers, annotate the receiving variable or return
type. Imre can also infer concrete types from literals.

```python
import tomllib


def dependencies(text: str) -> list[str]:
    return tomllib.loads(text)["project"]["dependencies"]


with open("counts.toml", "rb") as source:
    counts: dict[str, int] = tomllib.load(source)
```

Supported concrete results are `int`, `float`, `bool`, `str`, homogeneous lists and
`dict[str, T]`, nested as needed. The document root is always a dictionary.
Literal key lookups directly after the call can select a field from a mixed
table. Imre validates the whole document and converts only the selected value
to native storage. A missing key raises `KeyError`. Runtime values that
disagree with the declared type raise `TypeError`. Concrete schemas cannot declare date or time
fields. Custom `parse_float` callbacks are unsupported.

An immediate `.keys()` on either call needs no type annotation. It supports
string membership, length, truth testing and iteration in insertion order
after the stream is closed. Its type is compatible with `collections.abc.Set[str]`.
Invalid UTF-8 raises `UnicodeDecodeError`. Syntax errors raise
`tomllib.TOMLDecodeError`, a `ValueError` subclass. The native reader limits
nesting to 64 containers.

`from imre.toml import decode` provides `decode(text, Schema)` for complete TOML 1.1 documents. The schema is a statically resolved record class or `dict[str, T]`; TOML's document root is always a table. Import aliases, module imports, and first-party re-exports work as they do for typed JSON. The result uses ordinary concrete records and containers, with no exposed dynamic TOML value type.

```python
from dataclasses import dataclass
from imre.toml import decode

@dataclass(slots=True)
class Group:
    name: str
    href: str

groups = decode('[concepts]\nname = "Concepts"\nhref = "/concepts"',
                dict[str, Group])
print(groups["concepts"].name)
```

Nested schemas support exact `int`, `float`, `bool`, and `str` values, lists, string-keyed dictionaries, fixed records, and their supported optional forms. Records share typed JSON's structural-constructor checks, dataclass support, and native field layouts. Arrays of tables decode as lists of records or dictionaries. Dictionaries retain source insertion order. Bytes, tuples, sets, arbitrary unions, resource handles, and datetime annotations are unsupported.

TOML scalar categories remain distinct: booleans cannot satisfy integer fields, and integer tokens cannot satisfy float fields. Decimal, hexadecimal, octal, and binary integers retain arbitrary precision through Imre's canonical integer representation. Floating-point tokens produce binary64 values, including signed zero, `inf`, and `nan`; overflow follows CPython's conversion to infinity. CPython's maintained parser retains its configured decimal integer conversion limit (4300 digits by default); native decoding has no corresponding digit limit. Applications that need larger decimal inputs under CPython can configure its standard integer conversion guard before decoding.

A missing field requires a constructor default, even when its annotation is optional. Scalar defaults and fresh list defaults follow the typed JSON rules. An optional list with a list factory receives a fresh `[]` when absent; an optional field defaulting to `None` receives `None`. TOML has no null token. Present values must match the optional payload's exact type. Decoding applies the compiler-proved field writes without executing arbitrary constructor code.

The complete document is parsed before schema conversion. Unknown record fields are ignored after validation, and duplicate keys or tables are rejected even in ignored data. Valid date, local time, local datetime, and offset datetime values can appear in ignored fields; they cannot be exposed as strings, records, or dictionaries through a schema. Calendar validation follows CPython's representable range, excluding year zero and leap-second values. Invalid syntax, schema mismatches, missing required fields, and more than 64 nested table/array containers raise `ValueError`; the depth count includes the document table and ignored data. Error wording is not a parser-library compatibility promise.

The CPython module is `stdlib/imre/toml.py`. Add `stdlib` to the import path as for typed JSON. Python 3.15+ uses its TOML 1.1 `tomllib`; earlier versions require `tomli>=2.4`, for example `python -m pip install 'tomli>=2.4'`. Native compilation uses the pinned Rust TOML parser and links no Python interpreter or compatibility module. This boundary currently provides decoding only.

## Native text operations

`html.escape(s, quote=True)` escapes `&`, `<`, `>`, `"` and `'` in a native
string. Pass `quote=False` to leave both kinds of quotes unchanged. The
`quote` argument must be a boolean. Only `escape` is supported in `html`.

`ord(value)` returns the Unicode code point of one native string character or the unsigned value of a one-byte `bytes` object. Invalid lengths count Unicode scalars for strings and bytes for `bytes`. Direct consumers can also iterate `map(ord, source)`: input evaluation happens at iterator creation and the conversion runs on each pull. A source `StrEnum` contributes its Unicode value. Mutable `bytearray`, native strings containing lone surrogate code points, and storing the builtin as a first-class callback are outside this subset.

`str.lower()` uses Unicode 16 full lowercase mappings, including expanding characters and contextual Greek final sigma. `str.capitalize()` titlecases the first code point and lowercases the remainder in the original string context.

`str.expandtabs(tabsize=8)` counts Unicode code points, resets the column on CR or LF, and removes tabs for zero or negative widths. Converting the width happens before inspecting the text. Integers, booleans, and fixed classes with an integer-returning `__index__` are supported; values outside the platform C `int` range raise `OverflowError`. A string with no tabs retains its identity. A user `__index__` returning a boolean is rejected because Python's configurable deprecation warning is not supported.

`str.translate(table)` looks up each Unicode ordinal in an exact plain dictionary. A missing ordinal keeps the character; `None` deletes it; an integer selects a code point, and a string can replace the character with any number of characters. An invalid value raises only when its key is hit. Tables use supported homogeneous or optional value layouts, and integer keys or provably distinct string, bytes or tuple keys. An inline ordinal table may mix strings, integers and `None`; the same value layout handles a closed string-or-integer result (such as `logging.getLevelName(name)`). User lookup callbacks, sequence tables, `str.maketrans`, and surrogate output are outside this subset.

The bundled `string` module exports its nine ASCII character sets in CPython order (`ascii_letters`, `ascii_lowercase`, `ascii_uppercase`, `digits`, `hexdigits`, `octdigits`, `punctuation`, `printable`, `whitespace`). `string.capwords(s, sep=None)` accepts native strings, collapses Python whitespace by default, and preserves empty fields with an explicit separator.

`string.Template` supports its default ASCII dollar grammar, a writable string `template`, `substitute`, `safe_substitute`, `is_valid`, `get_identifiers`, and its shared compiled `pattern`. Substitution accepts positional native string-key dictionaries and typed keyword values: None, bool, int, str, bytes, and fixed tuples of these types. Only referenced values are rendered; keywords override mapping entries. Passing `None` as the mapping is distinct from omitting it. Custom mapping callbacks, arbitrary placeholder objects, customized subclass patterns, `Formatter`, `string.templatelib`, and arbitrary module reflection are outside this subset. `Pattern.finditer(text)` streams native `Match` objects for fixed patterns proved to consume input; zero-width patterns are rejected.

The `object` annotation is shared by concrete scalar/tuple values, structured exception fields, and dynamic native module attributes. Metadata and mutable dictionary aliases retain their existing owners.

Native `Mapping[str, object]` is a read-only view of supported concrete dictionaries. It provides string-key lookup, membership, length and truth tests. Typed `**name: T` parameters on a direct source call receive an insertion-ordered dictionary; values are evaluated left to right, and positional-only names can occur as keys. Such functions are not first-class callables in this subset.

A fixed-layout class can inherit from `collections.abc.Mapping[K, V]` or `typing.Mapping[K, V]`. The class supplies `__getitem__`, `__len__` and `__iter__`; a missing primitive makes the class abstract. Membership and `get` use the subclass's lookup, including an override or a raised exception. Both exports accept dictionary instances in class checks. The `typing` alias itself is not a class when passed as the first argument to `issubclass` with the ABC as the second argument.

`str.split(sep=None, maxsplit=-1)` and `str.rsplit(sep=None, maxsplit=-1)` accept both positional and named arguments. With no separator, they group Python whitespace and omit empty fields; an explicit string separator preserves empty fields and must be nonempty. The split limit follows Python's left or right scanning rules. `str.strip([chars])`, `str.lstrip([chars])`, and `str.rstrip([chars])` accept an optional positional string or `None`: omitted/`None` removes Python whitespace, while a string names a set of Unicode scalar values to remove.

`str.find`, `rfind`, `index`, `rindex` and `count` accept a positional substring and optional positional `start` and `end` bounds. Both bounds accept integers or `None`. Searches return Unicode scalar positions in the original string. A missing substring gives `-1` for `find` and `rfind` and raises `ValueError` for `index` and `rindex`. Counts use non-overlapping matches. A start past the end of the string excludes even an empty match.

`str.startswith` and `str.endswith` accept one string and the same optional bounds. With no bounds they also accept a fixed tuple of strings. `str.partition(sep)` requires a nonempty positional string and returns a fixed `(before, separator, after)` tuple. A missing separator returns `(original, "", "")`. `str.isspace()` is false for an empty string and otherwise checks every character against Python's whitespace definition. These operations use native UTF-8 storage.

`urllib.parse.quote`, `quote_plus`, and `unquote` accept strings or bytes and the native text codecs. `urlencode` accepts concrete dictionaries and sequences of key/value tuples in insertion order. It supports `doseq`, `safe`, `encoding`, `errors`, and the built-in `quote` or `quote_plus` callback. `urlunsplit` reconstructs a URL from a `SplitResult` or a fixed tuple of five strings or five byte strings.

`urllib.parse.parse_qsl` returns ordered name/value pairs from text or byte queries, including repeated names. It accepts blank-value and strict-parsing flags, native codec names and error policies, a field limit, and a string or bytes separator. `parse_qs` takes the same options and groups values under their decoded names in a dictionary of lists. Both the keys and each list retain input order. `urljoin` resolves relative text and byte references and preserves an explicitly empty query or fragment.

## Datetime and fixed UTC offsets

`time.perf_counter()` and `time.monotonic()` use the same monotonic clock,
including time spent asleep. Their `_ns` variants return integer nanoseconds
from that clock. Use differences between readings for elapsed time.

`datetime.datetime`, `timedelta`, `timezone` and the `UTC` singleton have native immutable
values. A datetime can be naive or use a fixed offset. `datetime.now(tz)` reads the system
clock and requires a native `timezone`; there is no local or DST lookup. Civil construction,
field reads, default ISO formatting, datetime comparisons, shifting a datetime by a
timedelta, and fixed-zone names and offsets are supported. Timedelta construction accepts
int, bool, and float units, normalizes negative durations, and checks overflow.

## SQLite

`sqlite3.connect(database)` opens an in-memory or on-disk database using
bundled SQLite. Database names are literal paths, including names that
start with `file:`. Pass a string path or `":memory:"`. A connection can cross a
function boundary as `sqlite3.Connection`. Use `commit()`, `rollback()` and
`close()` explicitly. As with Python's default transaction control, the first
INSERT, UPDATE, DELETE or REPLACE opens a transaction if none is active.

Use `db.execute(sql)` or `db.execute(sql, params)` with literal SQL and a
fixed tuple of positional parameters. Each parameter must have a concrete
type of `int`, `float`, `bool`, `str`, `bytes` or `None`. To repeat a statement,
pass a list of such tuples to `db.executemany(sql, rows)`. A SQL literal may
contain a single trailing semicolon. Bind variable values and text containing
semicolons through `?` placeholders. Use ASCII whitespace around SQL.
For `RETURNING`, use `execute`. The compiler conservatively rejects that
word anywhere in an `executemany` statement, including quoted text.

Discard the cursor or immediately call `.fetchone()` or `.fetchall()` on
`execute`. Rows are variable-length tuples. Each field retains its SQLite
storage class as `int`, `float`, `str`, `bytes` or `None`.
`fetchone()` returns `None` for an empty result. Test the row for
`None` before indexing and use `isinstance` on a local field before arithmetic.
`fetchall()` returns a list. Errors can be caught with `sqlite3.Error`,
`DatabaseError`, `DataError`, `IntegrityError`, `OperationalError` or
`ProgrammingError`.

Saved cursors, extra connection options, context managers, named parameter
mappings and Python adapters are outside this subset. SQLite versions and
build options may differ from those in a local CPython installation.

## CSV

`csv.reader(lines)` returns a lazy iterator over lists of strings.
`csv.DictReader(lines)` takes the first row as the header and skips empty
data rows. Its rows support `row[key]`, `row.get(key)`, `len(row)` and
display. A string key returns `str | None`. Check a cell for `None` before
converting it to an integer. A string method on a missing cell raises
`AttributeError`. If a name appears
twice, the last column wins, including when that column is missing.
On long rows, `row[None]` returns the extra cells as a mutable `list[str]`.
For absent keys, subscripting raises `KeyError` and `get` returns `None`.
The compiler rejects changes to the
mapping, explicit field names, custom `restkey` or `restval`, and access
to the reader's mutable header.

Both readers take a text stream, a live `list[str]`, or a string (one
character per input element). `for`, `list`, `iter(reader)` and
`next(reader)` share the same cursor. `reader.line_num` counts physical
lines, including those in multiline fields. Errors use `csv.Error` and the
field limit is 131,072 characters. The named dialects are `excel`,
`excel-tab` and `unix`. Literal `delimiter`, `quotechar`, `escapechar`,
`doublequote`, `skipinitialspace` and `strict` keywords customize the
dialect. Either reader recognizes CR and LF independently of the
`lineterminator` option. An explicit terminator is checked against the
dialect characters and must be a string.

Use `open(path, encoding="utf-8", newline="")` or `Path.open(..., newline="")`
to preserve original line endings inside quoted fields. The default text reader
recognizes the same physical lines and translates their endings to `\n`.

`csv.writer` accepts a native text file or `io.StringIO`. It uses minimal
quoting and doubles embedded quotes. `delimiter` and `quotechar` must be
literal characters. `lineterminator` can be any compatible string.
`writerow` takes a `list[str]` and returns the character count.
`writerows` takes a `list[list[str]]` and returns `None`. The compiler
rejects other writer options, row types, and custom sinks.

## Fixed regular expressions

Word escapes (`\w`, `\W`) use Python's Unicode alphanumeric characters plus underscore, including inside character classes.

`re.compile` accepts a literal text or bytes pattern with fixed flags. For text,
Unicode matching is the default. Supported flags include `re.VERBOSE`, `re.ASCII`,
`re.MULTILINE`, and, for text, `re.UNICODE` and `re.IGNORECASE` (`re.I`).
The compiler rejects unsupported patterns and incompatible flag combinations.

`re.search`, `re.match`, and `re.fullmatch` accept a literal or a compiled pattern
and a subject. A compiled pattern also has the corresponding methods. `match`
starts at offset zero and `fullmatch` requires the match to consume the whole
subject. `re.finditer` and `Pattern.finditer` yield matches for a fixed text
pattern with a safe iteration rule (below). `re.escape` quotes special characters in
text or bytes.

The executable shares checked patterns across calls using the Rust `regex` and
`regex-automata` crates. `re.purge()` clears cached patterns without invalidating
existing references, matches, or iterators. `re.findall` and `re.split` require
fixed patterns with a supported result shape. Dynamically generated patterns and
backreferences remain unsupported for these operations.

`re.sub(pattern, replacement, text)` and `re.subn(pattern, replacement, text)`
accept the same fixed text patterns as `finditer` and a literal text
replacement. Compiled patterns also have `sub` and `subn` methods. Both replace
every nonoverlapping match and support numbered and named capture references,
unmatched groups, and replacement escapes. `subn` returns a pair containing the new text and the replacement count.
The module functions accept the same fixed flags as `re.compile` by keyword,
for example `re.sub("^old", "new", text, flags=re.MULTILINE)`. Callable
replacements and substitution limits are unsupported. Iteration and substitution support
patterns that always consume text and those whose only empty matches occur at
the end, including just before the final newline for `$`. For example,
`re.findall(r"(.*?(?:\r\n|\n|\r|$))", "a\nb")` returns `["a\n", "b", ""]`.
A consuming match may follow an empty one at the same offset. Patterns
that could match empty at arbitrary positions, such as `a?|b` or multiline
`$`, remain unsupported for these operations.

For text substitutions without flags, a fixed literal or a single
`re.escape(text)` can be surrounded by word-character assertions.
The left edge permits one positive or negative lookbehind and the right
edge permits one positive or negative lookahead. Each tests `\w` or
`\W`. For example,
`re.sub(r"(?<!\w)end(?!\w)", "!", line)` leaves `send` unchanged.
These literal substitutions can match an empty needle once at each
eligible character boundary. Other dynamic expressions, captures inside
the assertions and arbitrary lookbehind remain unsupported.

Fixed text patterns with a consuming prefix can end in one bounded,
capture-free positive lookahead. The assertion may include alternatives and
`\Z`, as in `r"\r(?=\n?\Z)"`. The match excludes the asserted text, and
`fullmatch` requires the prefix itself to reach the region end. For example, `re.sub(r"([A-Z])(?=[A-Z][a-z])", r"\1_", "HTTPRequest")`
returns `"HTTP_Request"`. The two characters tested by the lookahead remain
available for the next match.

```python
import re

MARKER = re.compile(r"\# \s* E (?: \[ (?P<tag>[^\]]+) \] )?", re.VERBOSE)

def marker(line: str) -> str | None:
    if match := MARKER.search(line):
        return match.group("tag")
    return None
```

A text search returns the leftmost match as `re.Match[str] | None`. Every match is
truthy, including an empty match. `group()`, `start()` and `end()` inspect
the whole match and also accept a literal group number or name. `group(0)`
returns a string. A fixed pattern’s required captures return `str`, and its
optional captures return `str | None`. An empty capture returns `""`.
`groups()` returns the capture tuple in declaration order. `groupdict()` returns
a fresh mutable dictionary of named captures. Reading a required literal key
from a local dictionary whose uses preserve its entries also yields `str`.
Offsets count Unicode code points. An unmatched group's offsets are `-1`,
and an unknown group raises `IndexError`. Bytes patterns return bytes captures
and byte offsets. Each match retains its original subject.

For a bare `re.Match` that can carry either kind of subject, `groupdict()`
uses a fresh `dict[str, str | bytes | None]`. Keys are always text.
Unmatched groups produce `None`, distinct from a present empty string or
empty bytes. A mutation of the returned dictionary leaves the match and
later calls unchanged. Concrete text-only and bytes-only matches use their
respective capture types.

A local bound to a single text literal can supply the pattern for
`re.compile` with fixed flags, or a fixed pattern for a match, search or
iteration. A direct loop over `finditer` preserves the pattern's
capture types when the body leaves its loop target unchanged. After checking
that a match is present, a literal subscript such as `match[1]` or
`match["key"]` behaves like `group()` with the same argument.

For an iterable text pattern with no optional captures,
`re.findall` and `Pattern.findall` can collect results from native
iteration. They return whole matches with no captures, strings for one
capture, and tuples for multiple captures. Patterns with optional captures
still require a specialized collector.

Within a block, a local bound to a fixed pattern or match keeps its capture
types until reassignment. A fresh list can infer its element type from
`rows.append(match.groups())` in a loop. Calling a string or bytes method
on a missing capture raises `AttributeError` before evaluating the arguments.

The supported dialect includes literals, dot, simple character classes and
ranges, alternation, named and numbered captures, noncapturing groups, and
greedy or lazy repetition. `\s` and `\S` use Python's Unicode whitespace.
`\d` and `\D` match decimal digits and their complement.
Verbose patterns ignore ASCII layout and comments outside character classes.
Use `\A` or `^` for the start and `\Z` or `\z` for the strict end of the
string. A terminal `$` also matches just before a final newline. Closing
parentheses may follow it, and enclosing groups exclude the inspected newline.
In multiline mode, `^` and `$` also match at line boundaries. Unsupported forms
include backreferences, general lookaround, interior `$` without multiline mode, and
repetitions whose capture or empty-match behavior falls outside this dialect.

`re.search` and `re.match` also accept a runtime text pattern. They translate it
on each call and raise `NotImplementedError` if it falls outside the native
dialect. Prefer literals in loops. `fullmatch` can build a second matcher when
a shorter first match leaves another branch to try. If this matcher exceeds
the native engine’s size limit, the call raises `NotImplementedError`.

## Bounded unions and codec primitives

A default f-string field or `str()` conversion can display finite scalar
choices including a native path or `None`. This preserves the spelling
of paths, raw text, and the quoted display of bytes. An example is
`f"{error.filename}"` inside an `OSError` handler.

An alias such as `TextPath = typing.Union[Path, str]` can name a supported
union of concrete builtins, `pathlib.Path` and `None` in annotations.
Reassigning a text-or-path parameter with `folder = Path(folder)` narrows
it to a path for subsequent operations.

For a local with a finite union type, a truth test can remove arms whose
truth value is known to be the opposite. After `if not value: return`,
a `str | Literal[False] | None` argument must be a string. The false branch
can still contain an empty string. A general `bool` arm remains possible on
both exits. This also applies to `bool(value)` when `bool` is the builtin.

`str | bytes` and `typing.Union[str, bytes]` denote the same sealed two-member type; either can additionally include `None`. Function, return, local, field, tuple, and container storage enforce those exact members. Concrete strings and bytes promote into union storage without copying or allocating a wrapper. This does not allow arbitrary unions or heterogeneous untyped containers.

`bool | int` stores either boolean singleton or an arbitrary-precision integer, optionally alongside `None`. A mutable field can switch between `False` and `0` without losing the distinction. Both compare equal numerically, but only the boolean is identical to `False`. Tests against `int` accept either member, as in Python.

`isinstance(value, type)` accepts supported concrete type categories and the sealed builtin exception hierarchy. Tests against `str` or `bytes` narrow a local union in the matching branch and exclude that member in the other branch. Reassignments invalidate those facts; mutable field or container reads do not become stable local facts. Custom metaclass tests and runtime type objects remain unsupported.

Integer bit operations preserve Python's arbitrary-precision signed semantics. Negative shifts raise `ValueError`; large right shifts saturate to zero or minus one. A nonzero left shift too large to represent raises `OverflowError`, while zero shifted by an arbitrarily large nonnegative count stays zero. Resource exhaustion may still terminate the process. `divmod(a, b)` evaluates each integer argument once and returns the fixed tuple `(a // b, a % b)`, including Python's signed quotient/remainder rules and zero-division category. Runtime diagnostic wording can differ across CPython releases.

`list.extend(source)` accepts the concrete iteration sources supported by list-display expansion, preserving shallow references and element-type checks. Extending a list from itself captures its original elements rather than iterating newly appended values.

## Truthiness and boolean values

Conditions, comprehension filters, match guards, assertions, `not`, and `bool(value)` use Python's truth rules for the supported exact types. `None`, `False`, numeric zero, and empty strings, bytes, lists, dictionaries, sets, and tuples are false. NaN is true; both floating-point signed zeros are false. Native paths, fixed class instances, exceptions, and file handles are true, including closed files. `bool()` returns `False`. User-defined `__bool__` and `__len__` methods remain outside the subset.

`and` and `or` evaluate operands from left to right and return the selected operand without copying it. Skipped operands do not execute, but still must type-check. A fixed-layout result must fit one supported storage type, including the bounded string/bytes union or a nullable form. An inferred result can also use Python object storage. A truth context can consume differently typed operands directly, as in `if items and len(items):`. Context supplies the element type for empty container operands such as `names: list[str] = [] or ["name"]`.

```python
def display_name(name: str | None) -> str:
    return name or "anonymous"


def first_or_zero(values: list[int] | None) -> int:
    if values:
        return values[0]
    return 0
```

A true optional local is narrowed to its payload. A false optional number or container may still be present, so falsity does not prove `None`; use an explicit None check when that distinction matters. Truth testing never changes storage requirements: assigning an integer or container to a `bool` annotation still fails.

A module can declare an immutable tuple class with `collections.namedtuple("Name", fields)`. Supply a literal field-name string, list, or tuple. Constructors accept positional and named fields and starred fixed tuples; field reads, indexing, unpacking, `_fields`, `__match_args__`, tuple equality for compatible immutable layouts, and named `repr` preserve tuple behavior. An annotated parameter or return must infer the corresponding class and a single concrete field layout. Typed lowering accepts this declaration without factory options. When it needs a concrete layout, it must diagnose an unresolved field list such as `Row = namedtuple("Row", sys.argv[1:])` at build time.

A class deriving directly from `typing.NamedTuple` uses its field annotations
to fix the tuple layout. It can have trailing scalar defaults, instance methods,
an instance `__str__`, and class methods that construct values with `cls(...)`
and return `Self`. Recursive layouts and subclasses are unsupported.
Non-generic module declarations such as `type Label = tuple[str, int]` can be
used in annotations. Reading the alias object at runtime is unsupported.

Strict comparisons between instances of the same sealed dataclass may call
`__lt__` or `__gt__` returning `bool`. In a fixed tuple of immutable keys,
ordering stops at the first unequal field.

Ordered fixed tuples can have different lengths when the field types match
throughout their common prefix. Both tuples are evaluated before comparison.
If the shared fields compare equal, the shorter tuple sorts first.

`frozenset` accepts native iterables with a known string or integer element
type, including text, bytes and dictionary keys. It snapshots the elements
of its argument. Text yields individual Unicode characters and bytes yield
integers from 0 through 255.

## Assignment and container expansion

You can name a variable or typed callback `len`. A local assignment to
`len` hides the builtin throughout that function, even before the assignment.
Some names, including `int` and `map`, are reserved at module scope.

A top-level call to `ord("A")` returns `65` before `ord = len`. A function
that calls `ord("A")` after that assignment gets `1`, even if you defined
it earlier. If Imre can't tell whether a call refers to the builtin or the
module variable, it reports a compile-time error. For example, Imre can
reject a loop that calls and reassigns `ord`, even if a `break` prevents
a second iteration.

An entry script can initialize a global with one assignment in each arm
of an `if`/`else`. Both values must fit one native type. To update a
module-level counter inside a function, declare it `global` before
using `+=`.

A function local may have the same name as a module variable. Imre
can still reject that local if another function uses `global` to write
to the module variable.

An `enumerate` index initialized to `None` stays `None` on empty input.
A helper that always exits via `sys.exit` can terminate an exception
handler. After the handler, the successful path's assignments are visible.

After unpacking a row of strings, a sequence of plain assignments can convert a fresh field with `field = int(field)`. A function can also convert an unannotated string parameter this way in its outermost body. Imre stores the result in a new integer slot and preserves aliases to the original string. If the function also assigns `None` to the name, the integer slot is optional.

In the outermost function body, `del name` can release a bound local string, bytes value or list. Aliases keep their references. A subsequent read requires a new assignment.

At the outermost level of a function, an unannotated local holding a
`pathlib.Path`, bytes, list or set can take another of these types.
This excludes captured locals and conditional assignments. Other names
bound to the old object keep it. An unannotated string loop variable can
also be reassigned a list of strings, as in `line = line.split()`.

Typed lists support `insert(index, value)` with the same element type as
`append`. Negative indices count from the end. Indices are clipped to
the list bounds and must fit the signed native index type. On a
`list[str]`, `remove(value)` removes the first match or raises `ValueError`.

Chained assignment evaluates its RHS once and assigns the same value to targets from left to right. Each target keeps its exact storage type; a declared target can supply context for an empty literal. Shared mutable values retain their aliases:

```python
left: list[int] = []
left = right = [1]
right.append(2)  # left also contains 1 and 2
```

Unpacking accepts fixed tuples, concrete lists, strings, and bytes. Targets may be nested tuple/list patterns containing names, declared fields, or list/dictionary subscripts. One starred target per level collects a fresh shallow list. String elements are Unicode scalar strings; byte elements are integers. The same patterns work in container loop and comprehension targets; range targets still require a name.

```python
sku, quantity = ["widget", "12"]
first, *middle, last = [1, 2, 3, 4]
```

Each level captures all of its values before assigning that level's targets, so a target's mutation cannot change values already extracted. Nested levels are unpacked when their target is reached. A later failure preserves earlier successful stores. A list, string, or bytes length mismatch raises `ValueError`; fixed-tuple arity mismatches remain compile-time errors. A starred tuple remainder must fit one concrete element type, including `T | None`; an empty remainder uses the destination's list annotation when available and otherwise defaults to `list[int]`. Constructors can use chained or nested/starred field assignments while still initializing each declared field exactly once and never reading or exposing an incomplete `self`.

List and set displays accept `*source`, including repeated expansions mixed with ordinary elements. Sources are concrete lists, dictionary keys, sets, strings, bytes, compatible fixed tuples, and the existing `range`, `enumerate`, and dictionary `items()` iteration forms. Dictionary displays accept `**source` from concrete dictionaries. Each expansion completes before the following entry evaluates. Duplicate dictionary keys replace values without changing the key's original insertion position.

```python
values = [0, *[1, 2], 3]
keys = {*{"one": 1, "two": 2}}
merged = {**{"one": 1}, "one": 2, "three": 3}
```

Destination annotations can type empty source literals and promote copied values into optional storage. Existing source containers keep their own exact layout and aliases. A direct call to a source function, ordinary method, classmethod, or staticmethod can expand an exact fixed tuple at any positional argument. Receivers, each starred tuple (including an empty tuple), and keywords evaluate once in Python order. Dynamic iterables and keyword mapping expansion in calls, variadic parameters, and arbitrary user-defined iteration protocols remain outside this subset.

In module and function bodies, a tuple display consumes each `*source` completely before the next expression runs. A later mutation cannot change which elements an earlier spread captured, though mutable elements retain their identity. An iteration error stops the display before the following expression. A homogeneous result can be annotated `tuple[T, ...]` and accepts computed integer indexes. For mixed displays such as `(func, *args)`, a literal index is supported when every possible length gives that position the same type. Class fields and parameter defaults reject starred tuple displays.

In a `tuple[T, ...]` destination, a direct `tuple(expression for ...)`
checks each yielded value against `T`. This includes declared alternatives
such as `str | int` and an optional tuple return. The two branches of a
conditional can retain the common declared union when their original
types have no narrower shared layout. An unrelated generator gets no
such assumption. The [ordered tuple collector](https://github.com/astral-experiments/imre/pull/6863)
evaluates filters and values at the original iteration and releases
already collected elements if a later iteration raises.

Plain tuples support concatenation and repetition by integers or booleans in either order. The result shares references to the original elements. Constant repetitions of small fixed layouts preserve their individual field types. Other lengths use a variable layout, so indexed reads must agree for every possible length. Counts outside the signed index range raise `OverflowError` before the empty tuple shortcut. An empty concatenation operand or a single repetition preserves the other exact tuple. `is` can check a variable tuple against a fixed tuple, including the empty singleton. Comparing or taking the address of two potentially pooled fixed literals remains outside the subset.

## Assignment expressions

`(name := value)` evaluates its right-hand side once, stores it in a local, and
returns that same value. Assigning a concrete value to optional storage does not
make the expression result optional. An argument or container context can supply
the type of an empty literal. Targets must be local names and cannot replace a
fixed function, class, module binding, or builtin.

Assignments follow Python's evaluation order in operands, call arguments,
f-string fields, conditions, slices, and container displays. A skipped boolean
operand, conditional arm, comparison suffix, or assertion message does not
initialize its target. The checker tracks those paths and invalidates optional
facts when an expression may replace the observed value.

```python
def running_totals(values: list[int]) -> list[int]:
    total = 0
    result = [(total := total + value) for value in values]
    print(total)
    return result
```

Inside a comprehension or generator expression, `:=` binds in the enclosing
function or entry scope, including through nested comprehensions. Iteration targets stay private.
Writes already performed remain visible if a later iteration raises. A new
binding is not definitely initialized after a possibly empty comprehension;
initialize it beforehand if it is needed afterward. Assignment expressions are
forbidden in comprehension iterable expressions and cannot rebind any enclosing
comprehension's iteration target, following Python's syntax restrictions.

A named match subject, such as `match (record := parse())`, preserves the target's
declared optional shape and narrows it in matching cases. Rebinding that target
in a guard leaves later cases inspecting the original subject.

## Proven integer fields under default semantics

An isolated record may store an integer field as a raw signed word even
under Python arithmetic. Its initial values must be nonnegative and fit
in 63 bits. Every writer must preserve that interval. The current proof
covers bitwise `&=`, `|=` and `^=`, bounded replacements and restoration
of a snapshot from the same field with one definition. An operand may
come from a private list of bounded literals or `randrange(stop)` results
if the compiler sees every store and all reads use indexing. The check
leaves calls, exceptions and evaluation order intact. An unbounded value,
a mutable alias to the source list, an inherited layout or any unknown
writer keeps the general integer representation.

See the [Go profiles and paired trials](../benchmarks/codon_native/results/2027-01-01/integers/words/bounds/README.md)
for measurements with and without explicit wrapping.

## Optional wrapping arithmetic

The default is exact Python integer arithmetic. Supply
`-C int-overflow=wrap64` to `build` or `run` to opt into signed word
arithmetic. The last explicit choice wins. Use `-C int-overflow=python`
to restore the default. Native cache keys include the policy.

A word is the low 64 bits interpreted as a signed two's complement value.
Thus `(2**63 - 1) + 1` becomes `-9223372036854775808`. A wrapped
intermediate can change branches, keys, exceptions and the final answer.
Keep these measurements separate from Python-compatible scores.

| Operation on native integers | Behavior under `wrap64` |
| --- | --- |
| Literals and supported decimal text, decimal bytes and hexadecimal text conversions | Validate syntax and applicable digit limits, then take the signed residue. |
| `int(float)` | Truncate finite values toward zero, then take the residue. NaN raises `ValueError` and infinity raises `OverflowError`. |
| `+`, `-`, `*`, unary negation, `abs`, corresponding augmented assignments | Reduce each intermediate. Negating or taking the absolute value of the minimum word returns that word. |
| Bitwise operators and shifts | Shift counts below zero raise `ValueError`. Left shifts by 64 or more return zero. Right shifts sign-extend and saturate at a count of 63. |
| `//`, `%`, `divmod` | Use floor rounding and give a nonzero remainder the divisor's sign. Zero divisors raise `ZeroDivisionError`. The minimum word divided by −1 gives the minimum word and remainder zero. |
| Integer `**` and two-argument `pow` | For a nonnegative integer exponent, multiply modulo 2⁶⁴ by repeated squaring. Statically negative exponents use floating power. Modular `pow` applies its modulus to the mathematical power of the normalized operands. |
| Integer list and slice sums, integer dictionary value sums, `Counter.total()` and `math.sumprod` on two integer lists | Accumulate products and sums modulo 2⁶⁴, including a supplied integer start. The signed result can feed arithmetic directly. Unequal list lengths still raise `ValueError`. |
| Integer comparisons and hashing | Compare signed values. Integer hashes use the signed remainder modulo 2⁶¹ − 1 and map −1 to −2. |
| True division and mixed float operations | Promote normalized operands using the existing Python rules. Floating results remain floating point. |
| Direct `for` over `range` | Use signed bounds and stride. A step that would leave the signed interval exhausts the range. Reassigning the loop target does not change the cursor. |

Code generation guards invalid division and shift operands before emitting
the corresponding LLVM instructions. It never assumes that a wrapping
operation cannot overflow. Consecutive word operations can consume raw
`i64` values. The optimizer selects nonrecursive functions with integer
parameters, integer or Boolean results, supported operations and a closed
set of compatible callees. Direct calls
between them, local stores and loop targets stay untagged. The ordinary
entry converts at the boundary for callbacks. An unsupported callee
disqualifies callers transitively. The plain native path is independent.

In addition to integer and Boolean locals, these frames can hold private
integer lists as contiguous arrays of signed words. Each list needs a
single top-level literal initialization. Together they can use up to
128 elements per frame. Length, indexed reads, replacement and supported
augmented assignments operate directly on this storage. Negative indices
are normalized and bounds are checked before computing an address. A
failed read in an augmented assignment precedes evaluation of its right
operand. Aliasing, rebinding, resizing, passing a list to another function
or otherwise exposing its identity prevents this optimization.

The optimized LLVM backend also stores non-nullable integer slots of
eligible fixed-layout classes as raw signed words. A field read can feed
arithmetic directly. The record descriptor marks these bits as free of
references, including zero and the most negative integer. No field retain
or release is necessary. An augmented assignment snapshots the old value
before running the right operand. If that operand mutates the field or
raises, the normal Python evaluation order still applies.

This selection happens after specialization. Inherited layouts, records
exposed through opaque operations, generated equality and representation
methods, and classes with unrecognized writers keep the existing layout.
Explicit Python display methods use the same field access checks as
other compiled methods. Appending a record to a list of the same exact
class transfers an owner without inspecting its fields.
An exact integer first assigned by a method can use the same raw
payload. Its separate presence flag distinguishes a missing attribute
from all 2⁶⁴ possible values. An assignment publishes the value before
the flag, and deletion clears presence. The extra flag costs one slot
in this layout. The default mode keeps the compact tagged encoding.
A field that can also contain `None` remains distinct from both.

An integer field used as the index of a stable integer list can keep
its signed word through negative-index normalization and the bounds
check. Only the failing edge converts that raw index to a tagged integer
for error reporting. Proving that the read has no effects does not make
its raw bits a borrowed Python integer handle.

Other calls, fields and containers can still carry a
tagged integer owner, including a heap allocation for some negative words.
Specialized library routines and aggregate producers can still compute
exact integers internally. The mode is experimental. In particular, check
applications that rely on signs inferred for variable exponents or values
produced by library calls before using their results.

## Binary64 numbers

`float` is an exact storage type. It uses IEEE 754 binary64 in native arguments, returns, locals, fields, tuples, lists, and dictionary values. Write `value: float = float(1)` to store an integer as a float. Mixed arithmetic performs Python's integer-to-float conversion and may raise `OverflowError` for an integer too large to convert. Augmented assignment must leave the target's exact type unchanged, so an integer slot cannot use `/=`.

A direct call can pass an exact `int` to a `float` parameter when that parameter appears only in two-operand comparisons with the integer literal `0`. For example, a function that tests `delta == 0` and `delta > 0` accepts integer counts of any size. Imre evaluates the argument once and compares the integer exactly to obtain its sign. Float arguments retain their original binary64 values, including NaN and signed zero. The proof requires at least one comparison and excludes rebinding, captures, and uses of the value elsewhere. Other `float` parameters, calls through `Callable` values, and defaults require exact floats.

Native arithmetic uses no fast-math flags. Signed zeros, infinities, NaNs, and ordinary rounding remain observable. Float division by either signed zero raises `ZeroDivisionError`. Floor division and modulo follow Python's corrected remainder convention, including `1.0 // 0.1 == 9.0` and the divisor's sign on a zero remainder. Overflow in ordinary float arithmetic can produce infinity. Comparisons with NaN are false except `!=`; mixed integer/float comparisons compare exact values without rounding the integer to binary64.

Integer `/` computes the ratio directly and rounds once, including at the subnormal boundary. Neither operand needs to fit in a float: two equal 400-digit integers divide to `1.0`. A result too large for binary64 raises `OverflowError`; underflow preserves the result's zero sign. `int(float)` truncates toward zero, raises `ValueError` for NaN, and raises `OverflowError` for infinity.

`float(str)` accepts signed decimal notation, optional separators between digits, surrounding whitespace, and case-insensitive `inf`, `infinity`, and `nan`. Decimal parsing is correctly rounded; overflow and underflow produce infinity and signed zero. Unicode decimal digits use the pinned ICU character database, whose Unicode version can be newer than a particular CPython build. `float(bytes)` accepts the same decimal grammar restricted to ASCII bytes; non-ASCII bytes raise `ValueError` without Unicode decoding. Malformed input raises `ValueError`. `print`, `str`, and unformatted scalar f-strings use shortest round-trip decimal formatting with Python's decimal tie-breaking, exponent signs, and `.0` for integral values in fixed notation. F-strings also support the bounded fixed-point and percentage formats described below.

Integer addition accepts booleans on either side of `+`, including two booleans. Each contributes zero or one to the integer result. An integer counter can use `total += flag`, including when the counter is a field, list item, or dictionary value.

`abs` accepts exact integers, floats, and booleans. Integer results preserve arbitrary precision, including at the tagged-integer boundary; boolean results are integers. Float results clear the sign, including negative zero and negative infinity, without enabling fast-math behavior.

For a float `x` and an int `n`, `x ** n` and `pow(x, n)` return floats. The exponent can have either sign. Python converts it to binary64 before testing parity, which can change the sign of the result for very large odd exponents. A conversion too large for binary64 or a finite base whose power overflows raises `OverflowError`. Raising either signed zero to a negative power raises `ZeroDivisionError`. A modulus requires integer operands.

`round(x)` accepts a single positional float and returns the nearest arbitrary-precision integer, rounding ties to even. Infinity raises `OverflowError` and NaN raises `ValueError`. Calls with `ndigits` are rejected.

`float | None` preserves every binary64 bit pattern by boxing only present optional payloads. None remains the nullable zero word; narrowing loads the double while the box is rooted. This costs an allocation when promoting an ordinary float to optional storage, without reserving a NaN payload or conflating absence with `0.0` or `-0.0`. Float dictionary keys, set elements and float-specific methods remain outside the contract.

A finite float literal can be the exponent of a proven nonnegative float
base. This includes nonnegative literals, `abs(x)` on a float, a local
multiplied by itself and sums or products of those expressions. For
example, `(x*x + y*y) ** -1.5` has a real result or raises a checked
numeric exception. A potentially negative base with a fractional
exponent still falls outside the supported subset.

### Private complex values

A simple local assignment can bind an imaginary literal or a call to
`complex` with zero, one or two positional real numeric arguments.
Such locals support copying, unary signs, addition and subtraction
between complex values, squaring with a literal integer exponent of two,
`abs`, and reads of `.real` and `.imag`. The compiler checks definite
assignment and keeps both parts as binary64 values. A failed assignment
preserves both parts of the previous value. Passing complex values across
a function boundary, storing them in a container, formatting them, and
general complex arithmetic remain unsupported.

## Conditional expressions and sequence access

`range(...)[i]` and integer indexing of stored ranges compute a
single element without consuming an iterator. A negative index counts
from the end. Both range length and index can exceed the native word
size. An index outside the range raises `IndexError`. Range slicing
is unsupported.

`yes if condition else no` tests its condition once and then evaluates only the selected arm. Both arms are checked, including dead arms, and must have the same concrete type or fit one supported `T | None`. A typed assignment, argument, or return supplies context to both arms, including empty containers. Local optional narrowing applies separately inside each arm and does not leak past the expression. For example, `value if value is not None else 0` has type `int` when `value` is `int | None`.

String indexing uses an exact `int` and returns a one-code-point string. Negative indexes count from the end; out-of-range indexes raise `IndexError`. Strings remain valid UTF-8, so indexing, slicing and iteration operate on Unicode scalar values, including combining marks and supplementary characters, rather than bytes or grapheme clusters.

`sequence[start:stop:step]` accepts a concrete list, string, or bytes and returns that same type. Typed boundaries supply context through a slice to literal receivers, so `return [][:]` works in a function returning `list[str]`; an existing list cannot change its element type. For a `str | bytes` receiver, a slice preserves the active type. Bounds can be integers, booleans or `None`, including nullable integer and boolean locals. A boolean supplies zero or one. Omission is equivalent to `None`. Bounds and steps may have arbitrary precision, negative steps reverse traversal, bounds are clipped to the sequence, and a zero step raises `ValueError`. In particular, `values[::-1]` and `values[:-1:-1]` have different meanings. List slices create a separate list with shallow copies of the selected element references, preserving alias-visible mutations of contained objects.

The receiver evaluates first, followed by start, stop and step in source order. All remain owned until the read completes; mutations performed by a bound expression affect the slice's current contents and length. A failed evaluation prevents later expressions and the read itself. The fixed layout does not support slice assignment or deletion, slice objects as user values, or string item assignment.

String loops, comprehensions, and loop-head `enumerate` capture the original immutable string once and advance by code point in linear time. Replacing the source binding or field cannot invalidate the iterator or an earlier character. For long strings, `len`, indexing and slicing share a cached character count and UTF-8 position. A first length query or distant read can take linear time. Forward and reverse scans reuse nearby positions. Nonlocal reads can lazily build a table with one byte offset per 64 characters. Direct iteration needs no table.

Splitting one string into consecutive slices such as `text[i:i + 80]` for
`i` in `range(0, len(text), 80)` takes linear time. Comparing slices directly
can use the same boundaries without copying their contents. The amount of
text copied or compared still matters. For example, saving every suffix
`text[i:]` takes quadratic time and space.

Imre can keep `ord(text[i])` and comparisons with one-character literals
as code points. A forward loop starting at zero with a unit step can reuse
a UTF-8 cursor when the string and index remain stable. If the loop bound
could exceed the string length, the first out-of-range read still raises
`IndexError` where it occurs. A skipped read raises nothing.

When a private cursor restarts after a complete scan of the same string,
Imre may cache decoded characters for subsequent scans in that function.
These optional buffers share an 8 MiB process-wide limit. If storage is
unavailable, the cursor continues to read UTF-8. A loop that sums code
points or counts a character can process several characters between polls
for interrupts.

In an enumerated split loop, a guard such as `"TODO" in line` or
`line.find("TODO") >= 0` can skip materializing nonmatching fields.
An explicit search offset or a dynamic needle keeps the ordinary search.

`separator.join(source)` evaluates the separator once, then consumes its
single positional argument, a supported immediate iterable of exact strings.
With no items it returns `""`. With one item it returns the original string.

A list literal can mix strings and integers in
`"\t".join(str(x) for x in [chrom, start, end])` or
`"\t".join(map(str, [chrom, start, end]))`. All fields are evaluated
before the first conversion. Both forms also accept an existing `list[int]`.

`text.replace(old, new)` replaces all nonoverlapping occurrences using exact string arguments. An empty `old` inserts `new` at Unicode scalar boundaries, including both ends. The optional integer replacement count can be passed positionally or as `count=`. During explicit checking, a string literal’s `replace` method diagnoses a literal or container display with a fixed non-string class in either string argument. Executables raise a catchable `TypeError` when the call runs.

## First-party module graphs

For a package CLI, pass the path to its `__main__.py`. Put imports before
executable statements. Use `--extension-path DIRECTORY` to search an
additional directory for source modules or [native extensions](extensions.md).
Any imported Python must itself fit the native subset.

A two-arm module conditional can import either of two compatible classes
into the same new name. The guard runs once. Only the selected provider
and its dependencies run, in first-import order, including when the arms
import the same dependencies in different orders. Providers initialized
before the guard keep their existing values. The selected constructor
can be aliased and used by later functions.

A function outside the conditional providers can import a stable sibling
function with a relative import, including during the guard. If that sibling
is also a conditional dependency, the first executed import runs its
initializer and dependencies. A later successful import reuses the same
module state. Plain functions and native `cache` and `lru_cache` wrappers
with inert defaults qualify. Only modules on these shared paths need a
completion flag.

Both providers must have fixed class exports and compatible initializer
signatures. Their package, if any, must already be loading or initialized.
Nested conditional loads, new extension modules, dynamic attribute hooks
and later independent top-level imports of a conditional provider are unsupported.
A conditionally loaded child is unavailable as a fixed package attribute.

`imre check` and `imre build` resolve imports under one module root. By default this is the entry file's directory, or the parent of its outermost package when enclosing directories contain `__init__.py`. `--module-root DIRECTORY` selects the root explicitly. An entry inside a package follows `python -m package.program` semantics: enclosing package initializers are loaded and relative imports are valid. A package `__main__.py` can be the entry; `__init__.py` itself cannot.

For example, `import package.operations` binds `package`, `import package.operations as operations` binds the child module, and `from package.operations import solve as run` binds the same function under `run`. Module-qualified calls and imported calls resolve to their defining module's namespace. In an imported module, fixed exports initialized with scalar, list, or tuple literals may precede imports. The compiler initializes those values before the dependency runs. Imported-module definitions may follow value assignments; calls made during initialization must only reach definitions and globals already initialized at that point, including through methods, constructors, and comprehension helpers. Imported functions and module aliases cannot be reassigned.

Imported modules, including package `__init__.py` files, run their typed top-level code once before their importer continues. Dependencies initialize in import order, and each initializer follows source order. Direct unconditional `NAME = expression` and `NAME: T = expression` assignments create typed exported value bindings. Aliases and re-exports share the same storage, so mutations to an imported dictionary remain visible in the defining module. Chained, unpacked, or conditional initializer locals are not exported. A module can import postponed annotations and read its own module docstring through `__doc__`. Initialized global owners are released on normal and exceptional process exits.

You can define a function in an entry script before assigning a global it reads.

```python
def report():
    print(prefix)

prefix = "build"
report()
```

If you move `report()` above the assignment, compilation fails at the
call. This also applies when the call needs a later import or class alias.
Default arguments are evaluated earlier, when the `def` executes.

`__doc__` initially holds the module's docstring or `None`. You can
replace it with a plain assignment. Loop targets and `:=` in a
comprehension can't update a module's `__doc__`.

Before a top-level assignment to `__package__`, a direct read gets the
value supplied by the loader. Keep relative imports above assignments
to `__package__`. Changing a package's search path (`__path__`) or a
module's `__builtins__` is unsupported.

An imported source module can use its implicit `__spec__.parent` in a
top-level string initializer, including plain f-string interpolations and
list, tuple or set displays of those strings. These execute in source order.
A script entry has no imported parent. Rebinding `__spec__` or using a
computed format specifier does not have this guarantee.

To load a child module explicitly, use `import plugins.ext`. Imre
rejects `from plugins import ext` if resolving the import might call
`plugins.__getattr__`.

An optional `if __name__ == "__main__":` guard without an `else` is supported. `imre check` validates even unused functions and inactive guards in loaded modules by default. The fixed `__name__` string is `"__main__"` in the entry and the qualified module name in imported code.

Static imports search the module root and configured extension paths for `.py` files, regular packages with `__init__.py`, and namespace package directories. A regular package or module takes precedence over namespace portions. Wildcards, dynamic or function-local imports, import cycles, dependencies outside the module root and explicit extension paths, and general standard-library imports or shadowing are rejected. The compiler recognizes sealed bindings for `itertools.groupby`, `enum.StrEnum`, `enum.auto`, `typing.Literal`, `typing.assert_never`, `typing.TextIO`, `typing.BinaryIO`, `typing.Union`, `typing.Callable`, `typing.Self`, `collections.abc.Callable`, `dataclasses.dataclass`, `dataclasses.field`, `pathlib.Path`, `tempfile.TemporaryDirectory`, `subprocess.run`, `subprocess.CompletedProcess`, `subprocess.SubprocessError`, `subprocess.CalledProcessError`, `subprocess.TimeoutExpired`, `os.environ` for `copy()`, `sys.argv`, `io.UnsupportedOperation`, `urllib.parse.unquote`, `imre.json.decode`/`encode`, and `imre.toml.decode`; these do not execute standard-library Python code. Their import aliases and first-party re-exports preserve identity. A package can re-export definitions from its children. A child may import literal exports already initialized by its parent, but cannot read later exports or the unfinished parent's definitions. Symlinks cannot escape the module root or give one source file multiple module identities. The source-string library APIs accept sealed bindings but remain isolated from filesystem imports, which use the path-based APIs.

Closed built-in generic aliases such as `Pair = tuple[str, int]` can be shared between modules. `typing.NewType("Name", str)` can annotate values and its positional constructor returns the original value. Imports and type aliases under a sealed `if TYPE_CHECKING:` introduce annotation-only names.

The I/O surface is intentionally small. `input()` reads a UTF-8 line and removes its trailing LF. A preceding CR remains part of the value, matching CPython's piped input on both hosts. `int(str)` accepts signed decimal digits, optional underscores between digits, and surrounding Python numeric whitespace. Decimal classification is pinned to Unicode 16, matching CPython 3.14; mixed decimal digit families are accepted, while superscripts and other numeric lookalikes are rejected. Other bases remain unsupported. Surrogate escapes in non-raw string literals are rejected: Ruff's analysis AST substitutes replacement characters for them, which is unsuitable for executable semantics. Strings support `+` and local `+=`; `text.split()` groups Python whitespace and omits empty fields, returning `list[str]`. `text.splitlines()` recognizes LF, CR, CRLF, vertical tab, form feed, U+001C through U+001E, U+0085, U+2028, and U+2029. It returns no elements for empty input and no extra element for a final line break; U+001F remains ordinary text. Additional string operations and their accepted signatures are listed under [native text operations](#native-text-operations). `text.splitlines(keepends)` accepts a positional or keyword flag and truth-tests it before scanning, even for empty input. A true flag includes each original line ending (CRLF stays together); a final separator adds no trailing empty item. `text.isspace()` requires a nonempty string and checks Python’s Unicode whitespace characters, including U+001C through U+001F. General formatting protocols and arbitrary codecs remain unsupported. CPython's configurable integer conversion digit limit is not reproduced.

`typing.cast("T", value)` returns the original value; the quoted type adds no runtime check or conversion.

## Function arguments and defaults

A function parameter can shadow an imported source or intrinsic module. Reads and
attribute lookups inside the function use the parameter's type. For example,
with a parameter named `sys` of type `int`, `sys.argv` is a compile error.

An ordinary wrapper can forward `**options` once to a statically known function
that it calls by name. Supply all of that function's positional arguments;
its remaining keyword-only parameters must have immutable scalar defaults.
For example, `def report(value, **options): return format_row(value, **options)`
accepts the same optional named arguments as `format_row`. Caller expressions
still run in source order. Reading, changing, or returning the keyword
dictionary requires general variadic support and is rejected.

First-party functions, instance methods, and constructors accept positional and named arguments. Parameters before `/` are positional-only; parameters after a bare `*` are keyword-only. Other parameters accept either form. Imported aliases and re-exports retain the defining signature. Every call is bound during compilation, including checks for missing, duplicate, unexpected, or incorrectly typed arguments.

```python
def adjust(value: int, /, offset: int = 0, *, label: str = "stock") -> str:
    return f"{label}: {value + offset}"

print(adjust(8))
print(adjust(8, label="orders", offset=2))
```

Scalar defaults accept `int`, `float`, `bool`, `str`, `bytes` and
`None` literals. Numbers may have one unary sign. Each literal must
fit its parameter’s exact type. A Boolean default requires a Boolean
parameter. A `None` default requires `None` or an optional type.
Integer defaults include arbitrary-precision hexadecimal, octal and binary
literals. A default may name a scalar literal assigned once at module scope
earlier in the same file. For example, `ALPHABET = b"01"` may precede
`def encode(value, alphabet=ALPHABET): ...`.

An unannotated parameter of a plain module function can also refer to a
list created by an earlier assignment in that module. The name must
have one binding and cannot be rebound. The list may be the result of
an initializer call. Omitting the argument uses the same list on every
call, so changes to its contents remain visible. Supplying a different
list of the same type overrides the default for that call. List displays,
other mutable literals, tuples, arbitrary names, calls, arithmetic
expressions and f-strings in the default position remain unsupported.

The receiver of an instance call evaluates first. Supplied arguments then evaluate once in source order, independently of parameter order; a failure prevents later arguments and the callee from running. The compiler applies each parameter's exact type context to its argument, including empty containers and optional values, and retains evaluated values across later mutations and failures. Named arguments lower to ordinary positional native calls.

Imre checks scalar arguments in evaluation order. It can use a first-party
function body even if it has no annotations. If `boom()` always raises and
`take` expects two integers,
`take(boom(), True)` never reaches the boolean. In `take(True, boom())` the
first argument still violates its contract. A possible replacement of the
function or its code prevents this proof. The usual ty diagnostics still apply.

Calls can expand a fixed tuple literal or local with `*args`, and a dictionary with distinct literal string keys with `**options`. The compiler can keep the type of each literal-key entry when a local dictionary is assigned once and used only for expansion. Its values are evaluated when the dictionary is created. Rebinding the original variables does not change those values. When a packed value has type `T | None` and the parameter requires `T`, the call checks for `None` and raises `TypeError` before entering the callee. Ordinary nullable parameters still receive `None`.

A direct call to a compiled source function can use one trailing `**mapping` after positional and named arguments. A typed dictionary with string keys can fill positional-or-keyword and keyword-only parameters when its values fit their declared types. The call uses current entries and checks duplicate, unexpected and missing arguments before entering the function. A typed `**fields: T` parameter receives a fresh plain dictionary of remaining entries in insertion order. For `record(prefix="default", /, **fields)`, a mapping entry named `prefix` goes into `fields`.

In a function or method declared with `*parts: str`, `if parts` tests whether any
arguments were supplied, so even a single empty string makes it true. Integer
indexing follows tuple rules, including negative indices and `IndexError`.
The same applies to other concrete element types. You can also iterate over the
arguments, call `len(parts)`, or forward them to another variadic function.
An `Any` or `object` element annotation still excludes indexing. Slicing,
returning the whole pack, and observing its identity are unsupported.
Untyped `**kwargs` and variable-length positional spreading into a fixed
signature remain unsupported.

Builtins and methods accept specific keywords. `open` accepts `encoding="utf-8"`, `sum` accepts `start`, `zip` accepts `strict`, and both `sorted` and `list.sort` accept `key` and `reverse`.

## String percent formatting

String `%` formatting accepts an exact integer, a float, a string, or a fixed tuple of
positional operands. Tuple items may be `None`, `bool`, `int`, `float`, `str`,
or `bytes`. The entire tuple is evaluated before formatting begins. Width and
precision arguments (`*`) consume tuple items in order.

When the caller discards the result of `out.write("%s:%s" % (row[i], row[j]))`,
the compiler can write the fields directly from the input string. This applies
to a private list from `line.split(sep)` with a fixed one-byte ASCII separator.
The list can also supply its length. Imre caches the first eight field endings
and scans the remaining text for later columns. Negative indices count from
the end. Each index is checked when it is used, before the file is written.
Lists that escape or change keep their ordinary native representation.

## F-strings and repr

The string `%` operator accepts an exact integer or string operand. A text
operand supports `%s`, `%r`, `%a`, and a single Unicode character for `%c`.
Literal widths and precisions count Unicode characters. Escaped percent signs
do not consume an operand. A missing argument or a conversion which requires a
number raises a Python exception.

F-strings interpolate exact `int`, `float`, `bool`, `str`, `bytes`, `None`, sealed builtin exception values, fixed records, and lists of values with a supported representation. Ordinary, raw, triple-quoted, and adjacent literals are supported, including escaped braces, Unicode, and escaped NULs. Each field expression and its conversion complete before the next field evaluates. Nested f-strings may appear inside field expressions. Optional values require the same local narrowing as other scalar operations.

```python
def describe(name: str, quantity: int) -> str:
    return f"{name}: {quantity} units"
```

The default conversion and `!s` use scalar conversion or the fixed record’s `__str__` method. Records without that method use their generated representation. A list renders each element with its repr, including for `f"{rows[:5]}"` and `f"{rows!s}"`. `!r` and `repr(value)` additionally format supported containers, tuples, unions, and optional data, recursively composing generated dataclass repr. Strings use Python quoting and escaping. For exceptions, the default conversion and `!s` call their string formatter, and `!r` calls the same formatter as `repr(error)`. This preserves user overrides even in a builtin handler. File-open errors show errno and strerror in repr; UTF-8 decode errors show the encoding, original bytes, half-open bounds, and reason. Resources and callables have no supported repr. The existing restriction against rebinding builtin names still applies. An absent or explicitly empty format specification, as in `f"{quantity:}"`, is supported.

Numeric fields additionally accept literal `f`, `%`, `.Nf`, and `.N%` specifications, with decimal precision `N` from 0 through 1000. Omitted precision is six. All four forms accept a leading `+`, `-`, or space sign option, as in `f"{change:+.2%}"`. Integer and boolean values convert to binary64 using the ordinary checked conversion, so an oversized integer raises `OverflowError` before any later field runs. Fixed-point formatting rounds ties to even and preserves signed zero. Percentage formatting first multiplies the binary64 value by 100 and appends `%`; infinities and NaNs use lowercase spellings. For example, `f"{ratio:.2%}"` and `f"{bytes_used / 1024:.2f}"` are supported. Numeric specifications cannot follow `!s` or `!r`.

Integer and boolean fields support decimal `d` and the `+`, `-`, and space sign options with or without `d`. For example, `f"{change:+}"` produces `+0`, `+3`, or `-3`. Decimal formatting preserves arbitrary integer precision and formats booleans as zero or one.

Integer and boolean fields also accept `x` or `X` with a literal width up to
1000. Use `#` to include the `0x` or `0X` prefix. Zero padding follows the
sign and prefix, as in `f"{code:#06x}"`. `hex(n)` accepts an integer or boolean
and returns the same string as `f"{n:#x}"`, including for arbitrary-precision
integers. `chr(int)` returns
a one-character native string for Unicode scalar values. Out-of-range integers
raise `ValueError`; isolated surrogate code points cannot be represented by a
native string.

String fields accept a width, alignment (`<`, `>`, or `^`), optional fill
character and `s` presentation type. Width counts Unicode code points.
F-strings also support `!a`, debug `=` fields and nested scalar specifications. Records support a statically resolved `__str__` method. Custom `__format__` and `__repr__` methods are unsupported.

Raw prefixes apply only to their own literal text. Expressions inside a raw f-string still follow their ordinary string rules, and adjacent parts keep their individual prefixes. Surrogate escapes in non-raw literal text or field expressions are rejected consistently with ordinary strings; tabs and form feeds inside literal text remain data.

The built-in `format(value)` and `format(value, spec)` accept the same
scalar types as f-strings. Both arguments are positional. The specification
may be a string computed at run time.

A literal `str.format` template accepts automatic, numbered and named fields
with scalar specifications, as in `"{0:02x} {label:>8s} {0}".format(n, label=s)`.
Field values may be strings, bytes, integers, booleans or floats.
Conversions `!s`, `!r` and `!a` use the native f-string formatter. Arguments evaluate
once in call order before formatting, including unused arguments. Fields render
in template order. `{{` and `}}` produce literal braces. A missing positional
argument raises `IndexError`, a missing name raises `KeyError`, and mixing
automatic and manual numbering raises `ValueError`. A specification can include
one level of nested fields, as in `"{:>{}}".format(label, width)`. These
fields share the numbering sequence and the saved arguments. The compiler
rejects field traversal and deeper nesting.

Positional fields also work with a module global initialized once with a
string literal. Computed templates such as `url.format(filename=file, line=42)` accept only
named string and integer arguments. An empty specification and `!s` are supported.

The `bin` and `oct` builtins also accept integers and booleans.

A literal bytes template can contain a single `%s` or `%b` with an exact bytes operand. Double percent signs insert a literal percent. Other bytes formatting operations fail to compile. Imre may reuse or allocate immutable results differently from CPython. Compare formatted strings and bytes by value.

Standard output accepts individual scalar arguments and an optional string
terminator, as in `print(a, b, end="")`. Combining `end` with other keyword
arguments is unsupported.

`print()` writes a newline. A single set uses its checked Python
representation. Element order depends on the implementation. Printing to
`sys.stderr` accepts zero or more scalar arguments and writes a space
between them, followed by a newline. Other keywords cannot accompany
`file=sys.stderr`.

`print(text, file=stream)` and `print(file=stream)` accept an open text file or an `io.StringIO` stream and write a trailing newline.

`textwrap.dedent(text)` removes the common prefix of spaces and tabs on nonblank lines. Each tab counts as a distinct character. Whitespace-only lines become empty as in Python 3.14. Interpolation happens before dedenting, so newlines in field values participate in the common-prefix calculation.

`textwrap.indent(text, prefix, predicate=None)` preserves line endings, including CRLF and Unicode line separators. By default it prefixes lines that contain a non-whitespace character. An optional `Callable[[str], bool]` receives each complete line, including its terminator. Errors raised by the predicate stop iteration.

`textwrap.TextWrapper`, `wrap`, `fill`, and `shorten` support string input, explicit wrapping options, and mutation of a wrapper between calls. Word splitting follows CPython's whitespace and hyphen rules, including its Unicode word characters. Boolean options also accept integers; when choosing how to split, CPython checks whether `break_on_hyphens` is the singleton `True`. A dynamically assembled keyword dictionary still needs the compiler's normal keyword-unpacking support.

## Binary records

`struct.pack`, `struct.unpack`, and `struct.calcsize` accept literal text
formats. `struct.Struct` exposes `format`, `size`, `pack`, and `unpack`.
The compiler computes field offsets and the unpacked tuple type.
Formats support byte order and alignment prefixes `@ = < > !`, repeat
counts, and padding `x`. Fields can be integers (`bBhHiIlLqQ` and native
`nN`), floats (`fd`), booleans (`?`), or immutable bytes (`cs`).
`struct.calcsize` also accepts the native pointer code `P`.

The compiler rejects dynamic formats, other codes, mutable buffers, and
mismatched argument types or counts. Layouts have at most 256 fields and
occupy at most 64 MiB. Integer range, character length, and buffer length
errors raise `struct.error`. Float overflow raises `OverflowError`.

## Immutable bytes

`bytes.startswith` and `bytes.endswith` accept a bytes argument and optional positional integer or `None` bounds. `bytes.find`, `rfind`, `index`, `rindex` and `count` also accept a single byte as an integer from 0 to 255. They follow the string search rules with offsets measured in bytes.

`data.split(sep=None, maxsplit=-1)` returns a `list[bytes]` without decoding the input. A bytes separator such as `b"\0"` preserves empty fields, including one after a trailing separator. An empty separator raises `ValueError`. Omitting `sep` or passing `None` splits on runs of ASCII whitespace. Both arguments may be passed by name. A nonnegative integer `maxsplit` limits the number of splits. A limit outside the signed index range raises `OverflowError`.

When a loop or comprehension iterates directly over an unlimited split with a one-byte literal separator, Imre can scan the input as it goes. For example, `for row in payload.split(b"\n")` can stop at the first matching row without allocating the remaining fields. If you save a row or pass it to an extension that retains it, its contents stay valid after the loop ends. Under memory pressure, the scan can raise `MemoryError` after the loop has processed earlier fields.

The MD5, SHA-1, SHA-2 (224, 256, 384 and 512) and SHA-3 (224, 256, 384 and 512) constructors accept exact bytes in typed code. Pass the initial bytes positionally, as `data=`, or as `string=`. Supplying both names raises `TypeError`. The constructor checks the truth of `usedforsecurity` before reading the input. `update(data)` adds bytes and returns `None`. Text passed to a constructor or to `update` raises `TypeError`.

The `shake_128` and `shake_256` constructors expose variable-length digests. Their `digest(length)` and `hexdigest(length)` accept an integer index and squeeze that many bytes from a snapshot. Like CPython's non-OpenSSL SHAKE provider, they accept lengths from zero through `2**29 - 1`. Their `digest_size` is zero and their block sizes are 168 and 136 bytes, respectively.

An assignment shares the hash state. `copy()` creates an independent state, and `digest()` and `hexdigest()` leave the state open for further updates. The read-only attributes are `name`, `digest_size` and `block_size`. The named constructor `hashlib.new(name, ...)` resolves supported names and aliases at runtime. The mutable sets `algorithms_available` and `algorithms_guaranteed` contain the canonical names. Adding an entry to a set does not register a provider. Unknown names raise `ValueError`.

`bytes` is an exact immutable type distinct from `str`. Ordinary, raw, escaped, and adjacent byte literals use Python's literal rules. Every byte from 0 through 255 is valid, including NUL and invalid UTF-8. Bytes can appear in classes, tuples, lists, dictionary keys/values, sets, and optionals. Literal bytes are also accepted as immutable parameter defaults.

Construct a mutable byte sequence with `bytearray()` or `bytearray(data)` for
bytes input. Integer indexing and iteration read the current contents, including
bytes appended during a loop. Slicing copies into an independent bytearray.
`bytes(buffer)` takes an immutable copy. A direct generator such as
`", ".join(str(b) for b in buffer)` can use precomputed decimal spellings
for bytes and bytearrays when the builtin conversion is unshadowed.

`bytes(text, "utf-8")` encodes a string. The second argument must be a
literal UTF-8 codec name. `int.from_bytes(data)` reads immutable bytes as an
unsigned big-endian integer. Pass the literal `"big"` or `"little"` as the
second argument or by keyword (`byteorder=`). The result has no fixed width.

`data.strip()`, `data.lstrip()` and `data.rstrip()` trim ASCII whitespace from
both ends, the start or the end. An optional positional bytes argument gives
the set of bytes to remove. For example, `data.lstrip(b"\0")` removes leading
zero bytes. Passing `None` uses the default whitespace set.

`bytes()` returns empty bytes; `bytes(count)` creates that many zero bytes; `bytes(list_of_ints)` checks each integer is in 0 through 255; and `bytes(existing_bytes)` preserves its value. Counts must fit a native signed index before the nonnegative check: negative representable counts raise `ValueError`, unrepresentable counts raise `OverflowError`, and out-of-range list values raise `ValueError`. Booleans do not satisfy these exact integer inputs. Other iterable constructors are unsupported.

For `needle in data` and `needle not in data`, a bytes needle searches for a contiguous subsequence (an empty needle always matches). An integer or bool tests for one byte. Integers outside 0 through 255 raise `ValueError`, even for empty data. Exact `None`, text, float, list, tuple, dictionary and set needles raise `TypeError`. User-defined index or buffer protocols and mutable buffer exporters such as `bytearray`, `memoryview` and `array.array` are outside this subset.

Indexing uses exact integer indexes, including negative indexes, and returns an `int` in 0 through 255. Out-of-range indexes raise `IndexError`. Slicing follows the sequence rules above and returns bytes. Iteration, comprehensions, and loop-head `enumerate` yield integers in byte order while retaining the original immutable source independently of rebinding. Concatenation requires two byte values; repetition accepts bytes and an exact integer in either order. Repetition converts the count to a native signed index even for empty input and rejects an overflowing result. All six comparisons use unsigned-byte lexicographic order. `print`, `str`, and scalar f-strings use Python's `b'...'` representation, including quote selection and hexadecimal escaping.

`base64.urlsafe_b64encode(data)` accepts immutable bytes and returns padded bytes using the URL-safe alphabet.

`text.encode(encoding="utf-8", errors="strict")` accepts positional and named string arguments. UTF-8, UTF-8 with a signature, ASCII and Latin-1 use the native codec registry's implementations. For example, `"¢".encode("ascii", "backslashreplace")` yields `b"\\xa2"`. ASCII and Latin-1 also support `strict`, `ignore`, `replace` and `xmlcharrefreplace`. Native strings contain Unicode scalar values.

`data.decode()` performs strict UTF-8 decoding. Its optional positional encoding may be a literal UTF-8 spelling; `data.decode("ascii")` supports strict ASCII and reports the first non-ASCII byte and its position. Decode errors raise `UnicodeDecodeError`, including Python's byte positions/ranges and invalid-start, invalid-continuation, or truncated-sequence message. Memory views, implicit text/byte conversions and other byte methods are outside this subset.

## Native paths and directory traversal

On Linux and macOS, `stat` exposes the POSIX mode constants, `S_IFMT`, `S_IMODE`, the file-type predicates, and `filemode`. These accept positional integer modes, including arbitrary-precision inputs: the accelerated CPython rules raise `OverflowError` when a value does not fit the platform's unsigned mode type. Direct calls also accept booleans. Darwin's whiteout type and file flags use Darwin values.

On POSIX, `os.devnull` is `"/dev/null"`. `os.path.commonpath(paths)` compares path components for lists of `str`, `bytes`, or native `Path` objects and literal list or tuple displays. It removes redundant separators and `.` components, preserves `..`, and rejects an empty sequence, mixed string and byte paths, or mixed absolute and relative paths.

`os.path.isdir(s)` follows links and returns false if the path cannot be
inspected or is not a directory. `os.mkdir(path, mode=0o777)` creates
one directory and requires an existing parent. Both take strings, bytes
or native paths. Directory descriptors are unsupported.

`glob.glob` accepts runtime string or byte patterns, a matching
`root_dir`, and boolean `recursive` and `include_hidden` flags. A local
import of the module or its glob function can provide the same binding.
Patterns can include wildcard directories and multiple recursive
components. With recursion enabled, `**` includes the starting directory
and follows directory symlinks. The resulting list preserves spelling,
scandir order, and duplicate matches. An explicit leading dot matches a
hidden entry. Recursive descent skips hidden names unless `include_hidden`
is true. Byte patterns match individual bytes. `dir_fd` and `iglob`
remain unsupported.

POSIX `expanduser` and `expandvars` accept the checked filesystem path
protocol. A leading tilde uses HOME or a POSIX account directory.
Environment substitutions are single-pass and preserve missing names.
The byte forms preserve undecoded bytes. Text remains subject to the
native Unicode scalar restriction. The exception names `re.error` and
`re.PatternError` identify the same category. Direct construction accepts
one text message.

On POSIX, `os.path.join(a, *parts)`, `basename(p)`, `dirname(p)`, `split(p)`, `splitext(p)`, and `isfile(path)` take strings, bytes, or native `pathlib.Path` values. Calls can also use `posixpath`, aliased modules, and imported function names. String and byte spellings preserve redundant slashes, dots, and trailing separators according to each function. A native `Path` supplies its normalized string spelling. A join accepts fixed positional components and raises `TypeError` when string and byte paths are mixed. Both split functions return pairs of strings or bytes. `isfile` follows symlinks and returns `False` if the path cannot be inspected or does not point to a regular file.

`os.path.normpath(path)` removes redundant separators and dot components and collapses `..` lexically. Exactly two leading slashes survive. `os.path.abspath(path)` applies the same rules after prepending the current directory to a relative input; it does not resolve symlinks or require the path to exist. Both accept `str`, `bytes`, and native `Path`. Byte inputs produce bytes even when a path or working directory contains invalid UTF-8. Text results must be representable as Imre strings.

`os.path.realpath(filename)` accepts a string or native `Path`. It returns
an absolute string, resolving symlinks and preserving missing components.
Only the default non-strict mode is supported.

`os.path.relpath(path, start=None)` computes the relative spelling between normalized absolute paths. An omitted start or literal `None` uses the current directory. An empty path raises `ValueError`. Both operands accept strings, bytes or native paths. Mixing byte and text spellings raises `TypeError`.

`os.makedirs(name, mode=0o777, exist_ok=False)` creates missing parents and applies the requested mode only to the leaf. It takes strings, bytes and native paths.

`from pathlib import Path` exposes a sealed native POSIX path type on both supported hosts. `Path()` represents the current directory; positional strings, native paths, and supported `os.PathLike` instances join left to right. Arguments are evaluated before conversion; an instance must return a string from `__fspath__`. Bytes and invalid protocol results raise `TypeError`. The `/` operator accepts a path and a string or path, including a string on the left. An absolute segment replaces the preceding path. Empty segments, repeated separators, and `.` components normalize lexically; `..` components and exactly two leading slashes remain intact. Construction and joining do not access the filesystem or resolve symlinks. `path.joinpath()` returns a fresh equal path. It accepts the same segments as the constructor. `path.with_segments()` constructs a fresh path from its supplied positional segments.

`PurePath` and `PurePosixPath` select POSIX lexical rules. `PureWindowsPath` handles Windows drive-relative paths, rooted paths, UNC share names and device prefixes on either host. Its equality and dictionary keys ignore case; paths of different flavors compare unequal. Nested paths of the same flavor preserve their original segments. Crossing flavors uses the other path's forward-slash spelling. Pure paths do not access the filesystem. All path types expose `drive`, `root`, and `anchor`.

`Path` and `PurePosixPath` compare lexicographically by splitting their
normalized spelling at each slash. For example, `Path("a/b")` precedes
`Path("a!")`. Ordering distinguishes the anchors `/` and `//`. This
also applies to list sort keys and path fields inside ordered tuples.
Ordering Windows paths or mixing path flavors is unsupported.

`name`, `stem`, `suffix`, and `parent` are read-only properties. Parent traversal stops at the anchor or current directory. Components follow [Python 3.14 semantics](https://docs.python.org/3.14/library/pathlib.html), including `Path("report.").suffix == "."`. On these POSIX hosts, `path.as_posix()` returns the same text as `str(path)`. Paths compare by normalized value with `==` and `!=`; `str`, `print`, and ordinary f-strings produce the path text, while `repr` and `!r` produce `PosixPath(...)`. Paths are always true, including `Path("")`. They can appear in exact fields, lists, dictionary keys and values, sets, tuples, callables, and nullable storage. Dictionary and set lookups hash the normalized path spelling without accessing the filesystem. Dataclass equality and repr traverse their native values. Path subclasses and arbitrary `os.PathLike` implementations are outside this contract.

```python
from pathlib import Path

root = Path("reports")
for path in sorted(root.glob("*.json"), key=lambda path: path.name):
    print(path.stem)
    print(path.read_text())
```

`exists()`, `is_file()`, and `is_dir()` follow symlinks and return false for failed filesystem queries, matching Python 3.14, including invalid NUL-containing paths.

`Path.stat(*, follow_symlinks=True)` and `Path.lstat()` return a native
`os.stat_result`. Its ten tuple entries include integral timestamps; the
named time attributes include fractions, and their `_ns` counterparts retain
nanoseconds. Linux and macOS also expose block size, blocks and device type.
macOS exposes birth time, file flags and generation. OS failures retain the
original path spelling in `OSError.filename`.

On POSIX, `os.path.splitdrive` and `posixpath.splitdrive` share CPython
3.14.5's Python function. Its result contains an empty drive of the same
type and the original path after `os.fspath`. Direct calls can combine
text, bytes, `Path` and checked path providers in a bounded input union.
No drive letters or UNC names are stripped on POSIX. This interface
does not supply Windows path parsing. Verify the source with
`python3 tools/posix_path.py /path/to/Lib/posixpath.py --check`.
[CPython's splitroot review](https://github.com/python/cpython/pull/101002#discussion_r1068958781)
explains why POSIX keeps its simple drive operation. The
[path conversion review](https://github.com/python/cpython/pull/118355#discussion_r1589992630)
explains why the result must retain the converted input type.

The POSIX `isabs` entry points compile CPython's Python definitions of
`isabs` and `_get_sep` from the same library file. A path provider runs once.
Ordinary `startswith` and `endswith` calls can use a single text or byte
affix when the receiver, the argument or both have type `str | bytes`.
Imre evaluates the receiver before the argument and raises `TypeError`
for a mismatched pair, including empty strings. Calls on known matching
types use their direct operations.

The target's native user and group ID functions support literal
`hasattr(os, "geteuid")` and immediate calls such as
`getattr(os, "getuid")()` when the named export exists. This does not
assume that an unknown export is absent. The immediate call requires
a two-argument lookup and the usual native function signature.

On POSIX, `os.path`, `genericpath` and `posixpath` share the Python bodies of
`getsize`, `getmtime`, `getatime` and `getctime`. They accept `str`, `bytes` and
`Path`. The native `os.stat` and `os.lstat` calls can select the concrete encoding
from a union of these path types after evaluating all arguments in source order.
To verify the bundled bodies against CPython 3.14.5, run
`python3 tools/path_metadata.py /path/to/Lib/genericpath.py --check`.
[Imre PR #8883](https://github.com/astral-experiments/imre/pull/8883) describes
why these imports should resolve to a single provider. File descriptors and
custom path protocols are outside this interface.

`Path.samefile(other_path)` follows symlinks and compares inode and device
numbers. It reads the receiver's metadata first. For a typed operand with a
`stat` method, it calls that method; a missing attribute or an `AttributeError`
during the call triggers path conversion and a filesystem query. A different
inode returns false without reading the operand's device number.

`Path.read_text(encoding=None, errors=None, newline=None)` and `write_text(data, encoding=None, errors=None, newline=None)` use the same native file backend as binary reads and writes. UTF-8 is the default; UTF-8 with signature, Latin-1 and ASCII are also supported. Strict, ignore, replace and backslash-replace error modes work for these encodings; single-byte writes also support XML character references. With no newline override, reads translate CRLF and CR to LF. Empty or explicit newline strings keep the input line endings; on POSIX, write-side CR and CRLF overrides replace each LF. Writes return the number of input Unicode scalars, independent of encoded length. Data of the wrong type raises `TypeError` before opening the target. An embedded NUL in the encoding, errors or newline argument raises `ValueError` before the file opens. Other invalid newline values and unknown codec names on an otherwise valid write are diagnosed after opening and truncating the file.

`mkdir(mode=0o777, parents=False, exist_ok=False)` creates a directory. The mode is an exact integer within the signed C-int range; larger values raise `OverflowError`. Boolean options require exact booleans. The process umask applies, and missing parents use mode `0o777` independently of the leaf mode. `exist_ok=True` accepts an existing directory, including a symlink to one, without changing its permissions. `unlink(missing_ok=False)` removes a file or symlink; its flag suppresses only `FileNotFoundError`. `rmdir()` removes an empty directory. These methods return `None` and preserve their normal filesystem error categories.

On POSIX, `new_link.symlink_to(target, target_is_directory=False)` and `new_link.hardlink_to(target)` accept strings, bytes, native paths, and typed `__fspath__` methods returning strings or bytes. Hard links follow a symlink source. Relative symlink targets retain their original spelling on disk; `readlink()` returns that target as a fresh Path without following it. OS failures retain the two converted pathnames. Reading a target containing undecodable bytes still needs surrogateescape support. An OS error involving a `StrEnum` source currently retains its text, losing the enum identity.

Concrete paths expose `info`, a view with `exists()`, `is_dir()`, `is_file()`, and `is_symlink()`. The first three accept the keyword-only `follow_symlinks` flag. A saved view retains its results after filesystem changes; a new `Path(p)` starts with an empty cache. Paths from `iterdir()` use the file type reported by the directory scan. Calling these predicates on a path directly queries the filesystem again.

`absolute()` prefixes a relative path with the working directory and preserves symlinks and `..` components. `is_absolute()` checks the lexical anchor without accessing the filesystem. `resolve(strict=False)` returns a new absolute path, resolves symbolic links, and removes `..` components in filesystem order. Its `strict` argument is an exact boolean and may be positional or named. With `strict=True`, missing components, non-directory traversal, permission failures, and symlink loops retain their operating-system exception categories. The default resolves as far as possible, appending unresolved components while still normalizing parents. Acyclic symlink chains are not limited by the kernel's per-system-call symlink count. Argument evaluation precedes filesystem access. Resolution requires UTF-8 paths and symlink targets.

`is_relative_to(other)` and `relative_to(other, *, walk_up=False)` compare lexical components and anchors. The Windows flavor compares components without case; POSIX distinguishes `/` from `//`. Walking up cannot cross anchors or climb over an unmatched `..` in `other`. `with_name`, `with_stem` and `with_suffix` return new paths of the receiver's flavor. The `suffixes` property returns a fresh list, including trailing single-dot suffixes.

`with_name(name)` replaces the final component with one nonempty string other than `.`. A slash in the new name or an empty name on the original path raises `ValueError`.

`Path.open()` defaults to a UTF-8 text reader. It accepts literal read, write, append, and exclusive-create modes in text or binary form, with an optional literal `encoding="utf-8"` for text. It uses the same stream operations and context manager cleanup as builtin `open`. Update modes, custom buffering and custom error handlers are outside the native subset. `read_bytes()` and `write_bytes(data)` read or write exact bytes without decoding. They close the stream before returning, including reporting a buffered output failure. `write_bytes` returns the number of bytes written.

`replace(target)` accepts a string or native path, performs POSIX replacement, and returns the destination `Path`. Relative targets refer to the process working directory. The original path value remains unchanged. A string target reaches the filesystem before its returned path is normalized, so a trailing slash retains its operating-system meaning. Existing files or empty directories can be replaced, subject to normal type and filesystem restrictions; cross-filesystem replacement fails. The rename is atomic on one filesystem, but does not promise durable storage. All mutation arguments evaluate in source order before the operation; positional and keyword calls follow the corresponding Python signatures.

`Path.match(path_pattern)` matches relative patterns from the right and anchored patterns against the whole path. `Path.full_match(pattern)` matches the entire normalized spelling and allows a `**` component to span directories. Both take strings or native paths and accept the keyword-only `case_sensitive` argument. `None` uses the POSIX case-sensitive default. These operations require no filesystem access.

On POSIX, `iterdir()`, `glob(pattern)`, and `rglob(pattern)` return iterators of native paths. They can be stored, shared, advanced with `next`, or consumed by loops and iterator pipelines. The glob methods take strings or native paths. They support multiple components, `*`, `?`, bracket expressions, recursive `**`, and a trailing slash for directories. Matching includes leading-dot names. The keyword-only `case_sensitive` flag overrides the platform default; `recurse_symlinks=True` follows directory symlinks when expanding `**`. Empty patterns raise `ValueError` in `glob`, and anchored patterns raise `NotImplementedError`.

Directory acquisition follows Python 3.14: calling `iterdir()` immediately snapshots directory entries and closes the scan, while `glob()` defers filesystem access until its consumer requests a value. A wildcard glob snapshots and closes the directory scan before yielding its first result. Later body mutations do not extend that snapshot. `iterdir` propagates scan failures; `glob` suppresses operating-system scan failures, but other errors retain their normal category. Hidden traversal owners are reclaimed after exhaustion, early exit, and exceptions.

Native strings contain Unicode scalar values and paths use UTF-8. A directory entry with undecodable filename bytes raises `UnicodeDecodeError`; Unix surrogateescaped filenames are outside this domain. Lexical operations retain embedded NULs, while accesses that require a valid OS path raise `ValueError` unless the predicate or glob behavior above suppresses that particular failure. No operation silently substitutes replacement characters.

## Scoped temporary directories

[`tempfile.TemporaryDirectory`](https://docs.python.org/3.14/library/tempfile.html#tempfile.TemporaryDirectory) is supported directly in a `with` item. Its keyword-only options are `dir=None`, `prefix="tmp"`, and `suffix=""`. The directory accepts a string, native path, or nullable form; prefix and suffix require exact strings. The optional `as` target is one string name. Import aliases and first-party re-exports retain the sealed constructor identity.

```python
from pathlib import Path
from tempfile import TemporaryDirectory

output = Path("report.md")
with TemporaryDirectory(dir=output.parent, prefix=".imre-") as name:
    staged = Path(name) / "report.md"
    staged.write_text("Complete report\n", encoding="utf-8")
    staged.replace(output)
```

Creation chooses an unused name, requests mode `0o700` subject to the process umask, and returns an absolute pathname. Prefix and suffix retain ordinary POSIX joining behavior, including separators. An omitted directory uses the first usable candidate from `TMPDIR`, `TEMP`, `TMP`, the standard temporary locations, and the current directory; this choice is cached for the process as in CPython. Creation failures propagate before the body starts.

Cleanup removes the directory tree on fallthrough, return, loop transfers, and exceptions. A hidden owner retains the original pathname even if the visible target is rebound. Multiple file and workspace managers enter left to right and clean up in reverse order; failure to create or enter a later manager still cleans up earlier ones. A cleanup error replaces an earlier exception or pending return, while outer cleanup continues. Returned or stored strings remain ordinary values after the directory is removed.

Missing entries and an already-removed root are tolerated. Descendant symlinks are unlinked without following them; a root replaced by a symlink or regular file raises an error. Cleanup repairs owner permissions where CPython does and traverses raw Unix entry names without decoding them into language strings. This permits removal of an opaque filename created by an external process while preserving the Unicode boundary for public path operations. Moving the entire root elsewhere leaves that moved tree outside the original scope's cleanup path.

Construction creates the directory immediately. A local can hold the manager before entering it. A normal or exceptional exit recursively removes the directory. If the last owner goes away before entering, cleanup is best effort. A conditional can choose between `TemporaryDirectory()` and `contextlib.nullcontext(path)`. The temporary branch yields its string name and the other branch yields the supplied `Path`. Passing that value to `Path(...)` accepts either representation. Constructor options remain limited to `dir`, `prefix`, and `suffix`.

### Filename patterns

The POSIX `fnmatch` module supports `fnmatch`, `fnmatchcase`, `filter`, `filterfalse`, and `translate`. Match filenames and patterns as strings or as bytes. A slash or leading dot is an ordinary character. The filters accept supported iterables, keep the original items in order, and raise `TypeError` at the first str/bytes mismatch.

## UTF-8 files and process arguments

`sys.stdin` and `sys.__stdin__` share a text stream. Its `read()`,
`readline()`, `readlines([hint])`, line iteration and `input()` share unread
data. On Unix, line reads stop at LF and preserve CR.

Text files accept the literal read modes `r`, `rt` and `tr`, and the
write modes `w`, `wt` and `tw`. With `newline="\n"`, a text reader
splits lines at LF and leaves all carriage returns intact. The default
translates CR and CRLF to LF. With `newline=""`, a reader recognizes CR,
LF and CRLF and preserves the original endings. Separate single-manager
`with` statements may use the same name for text and binary files when
the name is used only inside the corresponding suites. Keep distinct
names if the binding is read later or captured by a closure.

`open(path)` and `open(path, "r")` read text using strict UTF-8. `open(path, "w")` creates or truncates the file and writes UTF-8. Text append modes `a`, `at` and `ta` create a missing file and append UTF-8 output to the end of an existing file. These modes accept an explicit `encoding="utf-8"`. Literal `errors=None` or `errors="strict"` selects the default. With `errors="backslashreplace"`, reads escape each invalid byte as `\xhh`, including when a partial sequence crosses a read boundary. The path can be a string or a native `Path`. A positional call to `open` and a call to `os.path.dirname` also accept `str | None` and raise `TypeError` for an absent path. Each call returns a sealed `typing.TextIO` handle. The handle can be passed, returned, or stored in a field or container. All aliases observe the same open or closed state.

`read()` consumes the remaining file and decodes UTF-8 using the selected error policy. The default newline policy translates CRLF and bare CR to LF. Further reads at EOF return the empty string. `write(text)` writes UTF-8 and returns the number of Unicode scalar characters, including embedded NULs. `flush()` makes buffered output visible to the operating system; it does not promise durable storage. `close()` flushes and closes, marks the shared handle closed even on a close failure, and succeeds on repeated calls. `.closed` is read-only. Entering, reading, writing, or flushing a closed handle raises `ValueError`. Reading a write-only handle or writing a read-only handle raises `io.UnsupportedOperation`, which matches both `OSError` and `ValueError`.

`open(path, "rb")`, `open(path, "wb")`, `open(path, "ab")`, and `open(path, "xb")` return a sealed `typing.BinaryIO` handle. Binary calls accept no encoding or other keyword arguments. Read mode opens an existing file, write mode creates/truncates, append mode creates if absent and appends, and exclusive-create mode raises `FileExistsError` if the path already exists. `read()` returns all remaining raw bytes without newline conversion; `write(bytes)` returns the number of bytes written. EOF returns `b""`. Binary handles support the same shared ownership, `flush`, `close`, `.closed`, and context cleanup as text handles. Their access mode survives closure: reading a write-only stream or writing a read-only stream raises `io.UnsupportedOperation` even after it closes; supported operations on a closed stream raise `ValueError`.

`with` accepts these builtin handles and the temporary-directory scopes above, with optional name-only `as` targets and multiple managers. It evaluates and enters them left to right and cleans them up in reverse order. Cleanup runs on fallthrough, errors, returns, and loop transfers. A hidden owner retains the entered file independently of any rebinding of its visible target. A later manager's failure closes earlier files and removes earlier workspaces. A close failure replaces an earlier exception or return, while outer cleanup still runs. The target remains bound after normal exit, usually to the now-closed file.

Both reader types support `readline()` and line iteration. Text reads honor the selected error and newline policies across buffer boundaries. Binary lines retain their bytes and end at LF. A line includes its terminator when one exists. An empty read signals EOF, so a blank line and the last unterminated line are both observable. Aliases, `for` loops, comprehensions, and explicit reads advance the same cursor. Breaking a loop leaves the handle available to its owner. Binary `read(n)` accepts an exact integer, reads at most that many bytes, and returns the remainder for `-1`. Zero requests no bytes. Smaller negative sizes raise `ValueError`, and sizes outside the native signed index range raise `OverflowError`.

For a binary `readline` callback, `callback.__self__.name` can recover
an original text filename even after close. The checker traces local
bindings, direct arguments and supported generator frames. A bytes
filename, a file descriptor or an unknown owner can prevent compilation
of this lookup. A known bound source method uses ordinary receiver
attribute lookup. Plain functions lack `__self__` and `io.BytesIO`
lacks `name`.

Text files and `io.StringIO` support `readlines([hint])` and `writelines(lines)`, including through a `typing.TextIO` parameter. `readlines()` returns a fresh `list[str]` from the current position, preserving the line endings returned by `readline()`. A positive integer hint stops the read after the first complete line that brings the total character count above the hint, or at EOF. An omitted hint, `None`, or a nonpositive integer reads to EOF. The hint is positional and must fit the native signed index range.

`writelines(lines)` consumes a natively supported iterable of strings in order, adds no separators, and returns `None`. It checks that the stream is open even for empty input. Earlier writes remain visible if iteration or a later write fails. Imre rejects both methods on binary streams.

`gzip.open(path, "rb")` and `gzip.open(path, "rt", encoding="utf-8")` accept a string or native path and expose the same buffered read operations. Concatenated gzip members form a single stream. Consuming a malformed header or trailer can raise `gzip.BadGzipFile` (an `OSError`), a truncated member can raise `EOFError`, and invalid compressed data can raise `zlib.error`.

`gzip.compress(data)` and `gzip.decompress(data)` take immutable bytes.
Compression uses level 9, a zero timestamp, and OS byte 255. Imre uses
`zlib-rs`, so the compressed payload can differ from CPython's output.
Decompression checks every member's checksum and length. The compiler
rejects compression options and gzip file writes.

`zipfile.ZipFile(path)` opens a ZIP archive for reading from a string or native path. The mode may be omitted or given as the literal `"r"`. Each `namelist()` returns a fresh list of names in central-directory order, preserving duplicate names without inflating file contents. A `with` statement closes the archive on all exits; aliases share the descriptor, `close()` is idempotent, and the list of names remains available after close. Invalid directories raise `zipfile.BadZipFile`.

Read-only archives also accept a seekable binary file or `io.BytesIO([initial_bytes])`. `infolist()` and `getinfo(name)` expose ordered `ZipInfo` metadata; opening a duplicate by `ZipInfo` selects that entry, while a filename selects the last occurrence. `read(name_or_info)` returns bytes. `open(name_or_info[, "r"])` exposes a binary member reader that streams stored and DEFLATE data and checks CRCs as it reads. Independent readers can outlive the archive. `testzip()` returns the first corrupt member name or `None`. Caller-owned binary files remain open after closing their archive; the binary reader supports `seek(offset[, whence])` and `tell()` on seekable inputs.

Final reference release closes a file best-effort without callbacks or a new pending exception. Use explicit `close` or `with` to observe close errors. Update modes, text seeking, sized text reads, gzip writing, arbitrary codecs, newline options, generic context-manager protocols, and user finalizers are outside this contract.

Invalid UTF-8 raises `UnicodeDecodeError`, matching `UnicodeError` and `ValueError`. Embedded NULs in paths raise `ValueError`. Missing files, permission failures, directories opened as files, and non-directory path components use `FileNotFoundError`, `PermissionError`, `IsADirectoryError`, and `NotADirectoryError`; exclusive-create collisions use `FileExistsError`, also an `OSError`; other operating-system errors use `OSError`. Runtime-generated message text is not a CPython compatibility promise.

`sys.argv` and `sys.orig_argv` are independent mutable lists, each shared across aliases and modules. In a standalone executable both start with the arguments passed to its main function. With `imre run`, `sys.argv` starts with the source path followed by the program arguments after `--`; `sys.orig_argv` contains the actual Imre command, flags, and program arguments. Element writes and list mutation are supported; rebinding a module attribute or imported name is not. Native arguments must be valid UTF-8. Invalid Unix argument bytes raise `UnicodeDecodeError` when the list is first accessed; CPython's surrogateescaped strings are outside this runtime's string domain. Programs that never read process arguments emit no argument initialization or shutdown calls.

`imre [-I] [-B] [-O ...] [-X utf8[=0|1]] -c CODE [ARG ...]` compiles the command in memory and runs it as `__main__`. Python 3.14's command dedent applies before parsing. The program sees `['-c', *args]` in `sys.argv`; `sys.orig_argv` preserves the complete invocation, including the original indentation and option spelling. `sys.executable` identifies the Imre launcher. Commands may import supported source modules from the working directory and `PYTHONPATH`. `-I` excludes the working directory and ignores `PYTHONPATH` and other Python startup environment flags. The selected `isolated`, `ignore_environment`, `safe_path`, `no_user_site`, `dont_write_bytecode`, and `utf8_mode` fields are available through `sys.flags` in command mode. The native compiler's existing text, filesystem, and import restrictions still apply. `IMRE_ENCODED_FLAGS` and `IMREFLAGS` select the native compiler and linker settings independently of Python startup flags.

In command mode, each `-O` raises `sys.flags.optimize` by one. `PYTHONOPTIMIZE` can raise that level unless `-I` ignores it. At level one or higher, `__debug__` is false and assertions do not evaluate their conditions or messages. At level two or higher, the module docstring is `None`. File builds use level zero, including when LLVM code generation uses `--opt-level 3`.

A `-c` command can start with `import sys; sys.path = ['/opt/lib'] + sys.path`
to search explicit directories first, even with `-I`. Each entry must name an
existing absolute directory. Imre resolves string literals, concatenation and
`os.fsdecode` of UTF-8 bytes at compile time. You can import `sys` and `os`
before the assignment.

Commands and directly launched scripts report the launcher's installation
through `sys.prefix`, `sys.exec_prefix`, and their `base_` counterparts.
In a virtual environment, `sys.executable` keeps the launcher path and
`sys._base_executable` identifies the underlying interpreter. `sys.path` lists
the compiler's search roots. `site.getsitepackages()` also lists
installation directories that have yet to be created.

`sysconfig.get_path()` and `get_paths()` accept literal arguments for the
`posix_prefix` and `venv` schemes. A literal `vars` dictionary can override
`base`, `platbase`, and `installed_base`. `get_config_var()` reports Imre's
installation variables and returns `None` for unknown names.
`importlib.machinery.EXTENSION_SUFFIXES` lists the native archive suffixes
in import order. Imre rejects runtime changes to this list and `sys.path`,
including through aliases. Use `list(sys.path)` for a mutable copy.

## Command-line options

You can declare an `argparse.ArgumentParser` inside a function, at the top level of the entry script after its definitions, or directly inside the entry script’s `if __name__ == "__main__":` block. Register literal arguments immediately after creating the parser. The parser must stay in that scope. An explicit `list[str]` supplies the arguments to `parse_args()`. Omitting it or passing `None` reads `sys.argv[1:]`. Imre derives a read-only namespace with a concrete field for each option. Hyphens become underscores in field names. A choice of strings gives the field a string `Literal` type. A value option without a default or `required=True` produces an optional field.

```python
from argparse import ArgumentParser
from pathlib import Path

def options():
    parser = ArgumentParser(description="Check a file")
    parser.add_argument("--input", type=Path, required=True)
    parser.add_argument("--mode", choices=["brief", "full"], default="brief")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--verbose", action="store_true")
    return parser.parse_args()

args = options()
if args.output:
    args.output.write_text(args.input.read_text())
```

Positional and named arguments accept `nargs="?"`, `"*"`, `"+"`, or a positive integer. A fixed count (including `1`), `"*"`, or `"+"` produces a list. An earlier positional reserves enough values for the following positionals. A named option with `nargs="?"` uses its `const` when present without a value and its default when omitted. Named options accept one or more ASCII spellings, such as `-v` and `--verbose`, with `required` or `action="store_true"`. A list, tuple or `[member.value for member in Mode]` over a sealed enum supplies constant string choices. Omitted options with a nominal enum member as the default keep that member. Explicit values are strings. Constructor options include a literal `prog`, a literal description or `__doc__`, and `RawDescriptionHelpFormatter`. In the default configuration the displayed program name is the entry script's basename. The parser reads the current `sys.argv[1:]` and handles repeated options, unique long-option abbreviations, and `--`. Help layout and coloring follow CPython 3.14. Help and usage errors follow the native exception cleanup path and raise catch-only `SystemExit` with status 0 or 2. The `BooleanOptionalAction` class adds a `--no-` spelling for each long option, accepts short aliases, and stores the value of the last occurrence.

An unconditional `import argparse` in a function, including an `as` alias, can introduce a parser. The import must precede the use and remain its sole binding.

A positional argument may set a literal string `metavar` to change the
name shown in usage, help and errors. The namespace field keeps the
original argument name.

A named string option taking multiple values can use a list of literal
strings as its default. Imre requires one direct `parse_args()` call
immediately after the declarations, since argparse shares mutable defaults
between parses on the same parser. An explicit value replaces the default.

Arguments accept the built-in `int` and `float` converters. Integer arguments also support fixed or variable length lists. Literal numeric choices compare converted values; string choices may be a single string of characters, and integer choices may be a literal `range`. Failure to convert an argument reports that option and its original value on stderr. String defaults and constants are converted when used. An integer default or constant on a string argument retains its integer type.

Set `prefix_chars` to declare alternate option prefixes. The help flags follow the chosen prefix; `add_help=False` disables them and lets an application reuse their spellings. `allow_abbrev=False` disables single- and double-prefix abbreviations while preserving short-option grouping. Options may set a literal `dest` independently of their spellings.

Call `format_help()` or `format_usage()` to obtain a string, including its final newline. `print_help()` and `print_usage()` write to stdout by default and also accept stderr or a native text file. Parsers without mutable defaults can be reused for these operations and multiple parse calls.

Use `group = parser.add_argument_group(title, description)` to place arguments in a separate help section. Arguments added to a group bind in the same order and populate the same namespace as arguments added directly to the parser. A parser or titled group may create a mutually exclusive group. Repeating one member is allowed; selecting a different member reports both actions in the error. A required group needs an explicitly supplied member, even when another member has a default.

A subcommand is optional by default. With `add_subparsers(dest="command")`, the namespace contains `command=None` when omitted. Without `dest`, no command field is added. Use `required=True` or set the group's `required` attribute to require a selection. Each literal `add_parser("name", aliases=["alias"], help="...")` introduces a child parser with its own options. The destination retains the spelling the caller used; child help uses its canonical name. A `match args.command` case or `if args.command == "alias"` branch selects the child's concrete layout. A directly called handler may annotate that argument as `argparse.Namespace`.

For literal option declarations, a keyword outside the constructor signature of
`BooleanOptionalAction`, `store_true`, `store_false`, `store_const`, `append_const`,
or `count` raises `TypeError` at the `add_argument` call. An explicit `--no-` spelling on
`BooleanOptionalAction` raises `ValueError`. Keyword expressions run before the
constructor error. If the caller catches it, previously registered options remain usable.

Keep each builder local to a function or method. Declare parent options first, followed by each subparser and its options, then call `parse_args()` or `parse_known_args()`. The latter returns the namespace and a list of unrecognized arguments in order. An explicit list or tuple literal supplies the arguments; a standalone call still checks them and can raise `SystemExit`. Dynamic declarations and nested subcommands are outside this grammar.

The `store_true`, `store_false`, and `store_const` actions store a value without consuming the next argument. A `count` action increments once for each occurrence, including each letter in a cluster such as `-vvv`.
An unshadowed builtin class such as `object` or `int` can be a `store_const` value or its default. The namespace field contains the class itself.

## Standard logging


`logging.LogRecord` and `makeLogRecord` retain named scalar and container fields. `getMessage()` formats positional and mapping arguments when called. A record captures its creation time and thread/process metadata; changes to `logging.logThreads`, `logProcesses` or `logMultiprocessing` affect subsequent records. An annotated scalar read can fetch an extra field (for example, `request_id: str = record.request_id`).

`logging.getLogger(name=None)` returns the same native logger for each name. Omitted, None, empty, and `"root"` names refer to `logging.root`. Loggers expose `name`, `level`, `root`, `parent`, `setLevel(int)`, `getEffectiveLevel()`, and `isEnabledFor(int)`. Named levels inherit through dot-separated parents. Integer levels retain Python's full precision.

`debug`, `info`, `warning`, `error`, `critical`, `fatal`, and `log(level, message, ...)` write to standard error. Scalar message arguments support literal `%s`, `%r`, `%d`, and `%%`. Arguments execute in source order and conversion waits until the event is enabled. The fallback handler emits warning and higher levels before configuration. The module-level convenience functions configure the root handler on first use.

`logging.basicConfig` accepts `level`, `format`, `datefmt`, and `force`. A configured handler keeps its settings unless forced. Both configuration and `setLevel` resolve string levels in the native registry. `addLevelName` updates the integer label and the reverse name lookup; `getLevelNamesMapping()` returns a fresh dictionary. `getLevelName(number)` returns a string. For a string argument, use `isinstance(result, int)` to distinguish a registered name from the fallback text. The percent-style format accepts `name`, `levelname`, `levelno`, `message`, and local-time `asctime`. Custom handlers and filters are outside this surface.

## Synchronous subprocesses

On Linux with glibc, a command with an explicit executable path, a supplied environment, inherited stdin and two captured pipes can use `posix_spawn` with directory and descriptor actions. The general launcher handles PATH searches, child hooks, passed descriptors, nondefault process settings and systems without the required actions. Both paths use the same pipe readers and report failed directories and executables separately.

`subprocess.getstatusoutput(cmd, *, encoding=None, errors=None)` runs the command
in the native shell and returns its signed exit status and combined stdout and
stderr. `getoutput` returns the same text alone. Both normalize CRLF and CR to
LF and remove one final newline. The default decoder is UTF-8; UTF-8 with BOM,
ASCII, and Latin-1 use the same codecs as native path text reads.

On POSIX, `shutil.disk_usage(path)` accepts a string, bytes or a native `Path`. It queries `statvfs` and returns a tuple with `total`, `used` and `free` fields in bytes. Free space counts blocks available to the caller, which can exclude reserved blocks.

On POSIX, `shutil.which(cmd, mode=os.F_OK | os.X_OK, path=None)` searches for a non-directory accessible with the requested mode. It returns an owned string, bytes, or `None`. String and native `Path` commands produce string paths, and bytes commands preserve arbitrary filename bytes. The search path accepts strings, bytes, native paths, or `None`. A command containing a directory component is checked directly. A missing `PATH` uses the platform default, an empty search path finds nothing, and empty entries in a nonempty colon-separated path search the current directory. Native string results must be representable as UTF-8. `os.F_OK`, `os.R_OK`, `os.W_OK` and `os.X_OK` are available for mode expressions.

The runtime supports a sealed `subprocess.run` boundary with exact `list[str]` arguments. Output defaults to the inherited descriptors. `capture_output=True` captures both streams. Each `stdout` or `stderr` may also select `subprocess.PIPE`, `subprocess.DEVNULL`, `sys.stdout`, or `sys.stderr`. `stderr=subprocess.STDOUT` follows the child's stdout, including when it is a pipe. Captures return bytes by default. Literal `text=True` or UTF-8 `encoding` decodes captured bytes strictly and normalizes newlines. Inherited, discarded, and redirected fields are `None`. `check` is a boolean expression, defaulting to false. `cwd` accepts a string, native `Path`, or a nullable form of either, and `env` accepts `dict[str, str]` or `None`. Arguments may be positional or named `args`; the other parameters are keyword-only. All supplied expressions evaluate once in source order before launching the child, even when keyword order differs from parameter order.

```python
import os
import subprocess
from pathlib import Path

environment = os.environ.copy()
environment["REPORT_MODE"] = "json"
result = subprocess.run(
    ["/usr/bin/printf", "%s\\n", "hello"],
    capture_output=True,
    encoding="utf-8",
    check=True,
    cwd=Path("."),
    env=environment,
    timeout=15,
)
print(result.stdout)
```

The call waits for the child and inherits stdin. It closes other inherited descriptors in the child and restores the default pipe and file-size signal dispositions. Executable lookup respects the supplied environment and child working directory. Arguments pass literally to the executable; shell expansion is never implicit. Text captures translate CRLF and bare CR to LF. Byte captures preserve the original stream. Decoding happens after the child has been reaped and before a nonzero status is checked.

The result exposes read-only `args: list[str]`, `returncode: int`, and the two stream fields. Each stream has the exact type `str`, `bytes` or `None` selected by that call. `CompletedProcess[str]` and `CompletedProcess[bytes]` annotate results that capture both streams. A bare annotation retains the existing two-text-captures type. Signal termination produces a negative return code. Results can be stored in classes, containers, and optionals. Equality compares identity; `str`, `repr`, formatted output, and `isinstance` support the sealed result. `args` retains the original argument list, so later list mutation remains visible through that field. Calling `check_returncode()` immediately checks the stored status; escaping that bound method is unsupported.

`check=True` or a failing `check_returncode()` raises the catch-only `subprocess.CalledProcessError`, which matches `subprocess.SubprocessError` and `Exception`. It exposes read-only `returncode: int`, `cmd: list[str]`, and the captured or absent `stdout`, `output`, and `stderr` fields. `stdout` and `output` expose the same capture. `cmd` aliases the original argument list, and the diagnostic reflects its current contents. These fixed getters raise `AttributeError` on unrelated exception instances. Missing executables and invalid working directories retain their ordinary operating-system error categories; they are not subprocess status errors.

On POSIX, `os.open(path, flags, mode=0o777, *, dir_fd=None)` accepts text, bytes, or a native `Path`. It and `os.dup` and `os.pipe` return non-inheritable descriptors. `os.dup2` accepts an optional `inheritable` flag (true by default). Use `os.close`, `os.isatty`, `os.get_inheritable` / `os.set_inheritable`, and `os.get_blocking` / `os.set_blocking` directly on integer descriptors. `os.lseek(fd, position, whence)` reads or moves the shared offset. The runtime supplies the platform's open flags and `SEEK_SET`, `SEEK_CUR`, `SEEK_END`, `SEEK_DATA`, and `SEEK_HOLE` constants.

On POSIX, `select.poll()` creates an independent poller. Its positional methods are
`register(fd[, mask])`, `modify(fd, mask)`, `unregister(fd)`, and `poll([timeout])`.
Descriptors are integers; the poller never owns or closes them. A repeated registration replaces the mask.
Timeouts are milliseconds: zero checks immediately, and a negative number or `None` waits indefinitely.
Results are fresh `(fd, mask)` tuples. The kernel can report `POLLERR`, `POLLHUP`, or `POLLNVAL`
without those flags being requested. Unregister a descriptor before closing or reusing its number.
An event loop can register several clients for `POLLIN` and enable `POLLOUT` only while bytes remain to send.

`select.select(read, write, exceptional[, timeout])` accepts three integer lists and an optional timeout
in seconds. It returns three fresh lists in input order, including duplicate ready descriptors.
Closed descriptors raise `OSError(EBADF)`; descriptors outside the target's `FD_SETSIZE` raise `ValueError`.
The native poller is not subject to the select fd-set limit. Objects with a dynamic `fileno()` and Python signal
callbacks are outside this integer-fd interface.

`selectors.DefaultSelector` uses `selectors.PollSelector`, the most capable backend
exposed by this build. Both support integer descriptors, `register`, `modify`,
`unregister`, `select`, `get_key`, `close`, and `with`. The key is an immutable
`SelectorKey(fileobj, fd, events, data)` namedtuple. Ready results pair that same
key with `EVENT_READ` and/or `EVENT_WRITE` restricted to its registered interests.
Timeouts are seconds; a nonpositive timeout checks immediately. Opaque data can
use native payloads (`None`, booleans, integers, strings, bytes and
supported tuples). `get_map`, arbitrary data objects and automatic `fileno()`
conversion are outside this selector subset. Pass a socket's integer `fileno()`.

On Unix, `os.listdir(path=None)` returns a list of entry names in filesystem
order, excluding `.` and `..`. Omit the path or pass `None` for the current
directory. Pass a string, bytes, a native path, or an object whose
`__fspath__()` returns a fixed string or bytes type. Bytes paths preserve raw
names. Text paths raise `UnicodeDecodeError` for names that aren't valid UTF-8.
File descriptors are unsupported.

On Unix, `os.walk(top, topdown=True, onerror=None, followlinks=False)`
accepts text and native paths. It returns a lazy, single-pass iterator
of `(str, list[str], list[str])` rows, preserving the directory spelling.
For a top-down walk, edit the directory list before advancing to prune or
reorder the walk. Links to directories appear in that list. By default
the walk checks again for symlinks after each yield and skips those links.
Scan errors are ignored. Bytes paths and error callbacks are outside the
subset. Names must be valid UTF-8.

`os.chdir(path)` accepts a string, bytes or native path. It changes the
working directory of the whole process. File descriptors are unsupported.

POSIX `os.system(command)` invokes the system shell and returns its raw
wait status. It accepts text, bytes or a native path. For arguments
that should never undergo shell expansion, pass a list to
`subprocess.run` instead.

`os.environ.get(key)` and `os.getenv(key)` read a string from the environment and return `None` for a missing key. Both accept an optional `default` of type `str | None`. A string default gives a `str` result. `os.getcwd()` returns the current directory, and `os.fspath(path)` accepts a `str`, `bytes`, or native `Path`. `print(text, file=sys.stderr)` writes a string and a newline to standard error.

`shlex.split(s, comments=False, posix=True)` accepts a string or `None`
and boolean mode flags. `shlex.quote(s)` quotes a POSIX shell word;
`shlex.join(split_command)` quotes each item from a supported iterable before
requesting the next. Both handle false scalar values and concrete containers
before checking their type, as CPython does. The stateful `shlex.shlex` lexer
is unsupported.

A discarded `subprocess.run(argv, check=True,
stdout=sys.stderr)` forwards both child streams to the parent’s stderr while
the child is running. Failure raises `CalledProcessError` with uncaptured
streams set to `None`. A handler around direct calls with the same stream mode,
including `check_returncode()`, sees each field's exact `str`, `bytes`, or
`None` type. If a user call, explicit raise or different mode can supply the
exception, the field type includes the representations used by the program.

For standalone builds that explicitly launch Python helpers, `sys.executable` is the
absolute interpreter path selected by `IMRE_PYTHON`, or the first executable
`python3` on `PATH`. It is an empty string if neither is available. The
native program itself has no Python runtime dependency. `sysconfig.get_path("scripts")`
locates the console scripts directory for that interpreter on standard POSIX
installations and in virtual environments. `os.path.exists(path)` checks
whether the supplied path exists. `__file__` refers to
the module’s source location at build time, so neighboring resources must
remain available when the program accesses them.

`sys.getdefaultencoding()` and `sys.getfilesystemencoding()` return the native text encoding (`"utf-8"`). The native standard streams expose that encoding as `.encoding`, including through `sys.__stdin__`, `sys.__stdout__` and `sys.__stderr__`.

A comparison between `sys.version_info` and a numeric tuple literal of up
to three components uses Imre's five-field Python language version. In
reachable-only mode, a fixed version test can also select the active arm
of a conditional expression. A matching prefix still sorts before the full
version. Runtime operands retain their evaluation order.

Literal `hasattr(sys, name)` tests on the resolved module can use known native
exports or the executable target. This covers `getandroidapilevel`, the Windows
attributes `getwindowsversion`, `winver` and `dllhandle`, and `_emscripten_info`.
Native executables lack `frozen`, `pypy_version_info` and `pypy_translation_info`.
For known absent attributes, three-argument `getattr` evaluates the supplied
default once and returns it, preserving its concrete type and side effects.
Unknown platforms and unrecognized attributes have no assumed presence.
Attribute presence alone does not implement the corresponding operation.

`sys.platform` gives the target platform name; `os.name` gives its OS interface (`posix` or `nt`). `sys.stdout.write(text)` and `sys.stderr.write(text)` return the number of Unicode characters written. Each stream’s `flush()` flushes that stream.

`platform.python_implementation()` returns `"Imre"`. `platform.python_version()`
and `platform.python_version_tuple()` report the Python language version.
On Unix, `platform.machine()`, `system()`, `release()` and `version()` read
the host's `uname` data. The zero-argument forms of `platform.libc_ver()` and
`platform.mac_ver()` report the Linux glibc version and macOS release,
respectively, with empty strings for unavailable fields.

`_opcode.ENABLE_SPECIALIZATION` and `_opcode.ENABLE_SPECIALIZATION_FT` are both the integer `0`: Imre emits native code and does not specialize CPython bytecode at runtime. Other `_opcode` operations are unsupported.

`sys.exception()` returns the actual exception being handled, or `None` outside a handler. Nested handlers restore their caller’s active exception. Exception identity can be compared with `is` and `is not`.

`sys._jit.is_available()`, `is_enabled()` and `is_active()` all return `False`:
Imre compiles before launch and cannot switch a running frame into a JIT.
`PYTHON_JIT` therefore does not change these predicates.

`sys.exit()` raises `SystemExit` through the ordinary exception and `finally` paths. It accepts an optional `None`, boolean, integer or string. An uncaught string prints to stderr and exits with status 1. An omitted or `None` code exits with status 0. A caught `SystemExit.code` preserves the scalar for printing, truth tests, equality, and type tests.

On Linux with glibc 2.32 or later, `os.fork()` continues the native program in a child process and returns its PID to the parent. The caller must be the main thread in a process that glibc can prove is single-threaded. Once glibc loses that guarantee, including after a joined native worker, the call raises `NotImplementedError`. `os.register_at_fork()` accepts the keyword-only `before`, `after_in_parent`, and `after_in_child` callbacks. Before handlers run in reverse registration order. Parent and child handlers run in registration order.

`os.environ[key] = value` assigns a string in the current process. On POSIX, `os.environb[key] = value` accepts bytes. A string subscript reads the current value from `os.environ`. Deleting a subscript from either mapping removes the variable. New child processes inherit these changes. Both mappings support `clear()` and `update()` with a dictionary of matching key and value types. The text mapping also accepts keyword entries after the optional dictionary. Entries are assigned in order, so a failed update preserves earlier assignments. `os.environ.copy()` returns an independent `dict[str, str]` snapshot. Passing a dictionary as `env` replaces the child's environment; use a snapshot to preserve inherited variables before making overrides. `env=None` inherits the existing environment. Snapshotting undecodable Unix names or values raises `UnicodeDecodeError`; surrogateescaped strings remain outside Imre's string domain. NUL-containing arguments, directories, or environment entries, and environment keys containing `=`, raise `ValueError`. Imre accepts an empty environment name through `execve`, as does CPython's fork/exec path. CPython's `posix_spawn` path raises `ValueError` for that name.

The optional `timeout` keyword accepts signed integer literals or expressions of exact type `float | None` in seconds. `None` waits without a deadline. A deadline expiry kills and reaps the direct child, closes the capture pipes, and raises catch-only `subprocess.TimeoutExpired`, which matches `SubprocessError` and `Exception`. Its read-only fields include `cmd: list[str]` and `stdout`, `output`, and `stderr: bytes | None`. The exception retains the original integer or float for its message and `.timeout` field. A program can read `.timeout` when all its deadline sites agree on a numeric type. Partial captures remain bytes even in text mode, so incomplete UTF-8 is preserved. During pipe capture, an observed empty stream is `b""`; a stream not observed before the deadline is `None`. If both pipes close and waiting for the child itself expires, all capture fields are `None`, even after earlier reads, matching CPython. The runtime does not wait indefinitely for descendants holding inherited pipes. This API terminates the direct child and does not manage a process group.

An `except subprocess.TimeoutExpired as error` binding has these exact field types. Stored generic exception values can be narrowed with `isinstance(error, subprocess.TimeoutExpired)` before accessing timeout fields. `cmd` retains the original list and `stdout` aliases `output`. Launch precedes timeout validation, so a missing executable takes precedence over an invalid timeout. Zero and negative timeouts, including negative infinity, launch the child and expire immediately; NaN raises `ValueError`, while positive infinity or an unrepresentable polling duration raises `OverflowError`. Exceptions can be retained and re-raised through the existing sealed exception storage; constructing or annotating a `TimeoutExpired` value directly is unsupported.

Other subprocess modes are rejected, including `shell`, `Popen`, input data, arbitrary stream redirection, descriptor options, arbitrary encodings, and custom path or mapping protocols. Result construction, field replacement, exception construction, inheritance, and general access or mutation through `os.environ` are unsupported. For asynchronous child processes, see [native asyncio subprocesses](#native-asyncio-subprocesses).

## Structural pattern matching

`match` evaluates its subject once and tries cases in source order. Patterns support scalar literals, the `None`/`True`/`False` singletons, captures, `_`, `|`, `as`, fixed tuple and list sequences with one starred rest, dictionary mappings with optional `**rest`, and keyword fields on declared classes. Guards use Python truth tests and run only after a successful pattern. The first successful guard selects one case; cases do not fall through.

```python
def describe(rows: dict[str, list[int]]) -> str:
    match rows:
        case {"counts": [first, *tail], **other} if first > 0:
            return f"first:{first}, tail:{len(tail)}, other:{len(other)}"
        case {}:
            return "no positive first count"
        case _:
            return "unreachable for a dictionary"
```

Captures own their values before the guard runs. A false or raising guard leaves those bindings in place. Subsequent cases inspect the original captured subject, including mutations to that container made by an earlier guard. Starred sequence rests are new shallow lists, and mapping rests are new shallow dictionaries retaining the original insertion order. Contained lists and class instances keep their identities. Hidden subject and pattern roots are released on normal exit, exceptions, returns, and loop transfers.

Imre commits captures only after the complete pattern succeeds, so a failed pattern leaves existing bindings unchanged. Python deliberately leaves partial bindings from failed patterns unspecified; programs intended to run under both implementations must not observe them. This does not apply to failed guards, whose successful pattern bindings are retained in both implementations.

Each capture has one concrete storage type, following ordinary assignment rules. OR alternatives must bind the same names with the same type, or types that join as `T | None`. Duplicate captures, unreachable alternatives after an irrefutable pattern, and an unguarded irrefutable case before the final case are rejected. A local used after a match must be assigned on every path reaching that use. A successful non-None pattern narrows an optional subject; a failed `None` pattern permits later cases to use its payload. Only a still-unmodified local subject receives those facts.

A match on `tuple[bool, bool]` is exhaustive when unguarded literal pairs cover all four combinations. OR patterns may group pairs. For `match (left, right)` on two locals, a final wildcard can contain `assert_never((left, right))` as its sole statement once the four pairs have been covered. The assertion must repeat both locals in order, and a capture or guard that rebinds either local invalidates the proof.

Sequence patterns require concrete lists or fixed tuples, including an optional subject after excluding `None`. Tuple patterns cannot request more fixed positions than the declared tuple contains, and a starred tuple rest must fit one concrete list element type; `T` and `None` can form `list[T | None]`. An empty tuple rest uses an existing capture's list annotation when available and otherwise defaults to `list[int]`. Strings and user-defined sequence protocols are excluded. Mapping patterns require a concrete dictionary and literal keys. A missing key fails the pattern even when the value type is optional; a present key containing `None` remains distinguishable. Extra entries are permitted, and `{}` matches any dictionary.

Numeric literal patterns use exact Python value equality across integers, floats, and booleans, so `case 1.0` matches both `1` and `True` without changing the captured value's type. Huge integers are never rounded to floats for comparison. Singleton patterns use identity, so `case True` does not match `1` or `1.0`. Bytes literals compare bytes exactly and do not match strings.

Mapping literal keys use the dictionary's scalar equality, including `True` and `1.0` matching an integer key `1`. Finite integral float keys are normalized to their exact integer value; fractional and infinite float keys cannot match integer dictionaries and fail the pattern without a conversion error. Ordinary dictionary writes still require the exact declared key type. Repeated equal literal keys are rejected, including numeric aliases, signed zero, bytes, and repeated fractional or infinite floats, even for a dictionary with a different key domain.

Class patterns resolve imported aliases to a fixed nominal identity and inspect declared fields in keyword order. Another declared class does not match even if its fields have the same names. Positional class patterns, `__match_args__`, builtin class patterns, undeclared fields, dynamic value-pattern lookups, inheritance, metaclasses, and property lookups in patterns remain unsupported. All case bodies and guards are checked, including unreachable cases.

## String enums and literal strings

`enum.StrEnum` declares a closed set of string-valued members. Use a string literal, a previous member, or `auto()` on an ASCII member name. Imports and re-exports preserve the class identity. The first member with a given value supplies its canonical `.name`. Imre stores a member as an integer tag and shares the strings behind `.name` and `.value`.

```python
from enum import StrEnum, auto
from typing import Literal

class Source(StrEnum):
    OLD = auto()
    PREVIOUS = OLD
    NEW = auto()

def heading(source: Source, *, verb: Literal["added", "removed"]) -> str:
    return f"{source.value}: {verb}"

print(Source.PREVIOUS is Source.OLD)      # True
print(heading(Source.NEW, verb="added"))  # new: added
```

`==` compares string values, including across enum classes. `is` compares the class and canonical member. `str(member)` returns its value and `repr(member)` includes the class, canonical name, and quoted value. Sorting and typed keys use the string value. A qualified member in a `match` pattern uses value equality. Covering all canonical members with unguarded cases satisfies a function’s return check. For a nullable subject, cover `None` as well or narrow it first. Enum methods use the ordinary typed method rules. A user-defined function or field declared as plain `str` requires an explicit `member.value` or `str(member)`. Dynamic enum construction and custom enum hooks are outside the supported subset.

Use `typing.assert_never(member)` as a statement to check that every alternative of a local string enum has been handled. A nullable enum also requires handling `None`. Imre asks ty for the argument’s flow type at that line and accepts the call when it is `Never`. Adding a member without handling it makes the program fail to compile, including when the call carries a type-ignore comment. Calls inside a `finally` suite are rejected because that suite can also run during a return, break, or exception. For a member declared with `auto()` and then aliased, ty can require guards for both member names to prove exhaustion.

`Literal["added", "removed"]` accepts exactly the listed strings in parameters, returns, defaults, fields, and typed containers. A smaller set of allowed values can flow to a larger one or to `str`. A direct equality check against a fixed string can narrow a plain string local. Reassigning the local discards that proof. These annotations retain ordinary string storage and operations. Mutable containers keep their declared element types to protect writes through aliases.

## Fixed classes

An instance of a sealed `@dataclass(slots=True)` can be passed to an
`object` parameter or returned as `object` when the class has generated
initialization, equality and repr, no user-defined special methods or special
fields, and only scalar or fixed-tuple fields. The object keeps the original
instance alive: mutation through another reference is visible. Equality,
identity with a typed instance, truth, repr, and `isinstance` consult its
class. Guard a local with `isinstance(value, MyDataclass)` to read its fields.
A dataclass has neither tuple length nor indexing; both operations raise its
ordinary Python `TypeError`. Inheritance, mutable container fields, and
unguarded access on a general `object` are outside this subset.

If `Retry` defines a static method named `timeout`, a later assignment
in the class body can use `delay = timeout()`. Inside another method,
a bare name skips the class namespace. Use `Retry.timeout()` there.

A class body can also read its own `__module__`, `__qualname__`,
and `__firstlineno__`. In an inherited method, the implicit
`__class__` still refers to the class that defined the method.

Python changes names like `__port` to `_Net__port` inside a class
named `Net`. Imre rejects global lookups through `__port`. It can also
reject variables that use both spellings in the same file, even in
separate functions. This check ignores attribute names and keyword labels.

Class bodies may bind a string literal or a fixed tuple of up to 1024 string
literals. A tuple may alias an earlier tuple in the same class or concatenate
it with a literal suffix. Reads through the class, an instance, and an
inheriting class share the stored value. These attributes cannot be reassigned
or shadowed by an instance field or a subclass.

A class has one nominal identity and a fixed set of declared fields. Import aliases and package re-exports preserve that identity; another class with identical fields remains a different type. Fields may store any supported scalar, concrete container, optional value, or another fixed class. Class names and module-qualified class names are accepted in annotations, including quoted type expressions. Quote forward references when the class is not yet defined, including a method's reference to its own class.

```python
class Counter:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

    def add(self, amount: int) -> int:
        self.value += amount
        return self.value
```

Ordinary class bodies contain field annotations without defaults, typed methods, and optional docstrings. Instance methods and class methods bind their first positional parameter by position. The spellings `self` and `cls` are conventional. For an instance method the exact class type is inferred, or an explicit annotation must name that class. Other parameter and return types follow the same inference rules as direct functions; an initializer must return `None`. Method calls use the receiver's exact class and a fixed implementation. Passing or returning an instance preserves its identity, and aliases observe field replacement. Ordinary classes use identity for `==` and `!=`; distinct nominal classes compare unequal.

For a class without class-level field declarations, Imre can infer fields
from direct assignments in `__init__`.

```python
class Series:
    def __init__(self, samples):
        self.samples = samples
        self.peak = max(self.samples)

series = Series([4, 9, 2])
print(series.peak)
```

Here the constructor call gives `samples` the type `list[int]`, so the
second assignment stores an `int`. Inference supports scalars, enums,
fixed class instances, typed lists, tuples, sets, dictionaries, and
optional values. All constructor calls and later writes must fit the
same field type, including writes through a subclass. If callers provide
too little information, annotate the field or constructor parameter.
Incompatible uses and cyclic ownership produce compile errors.
The source checker rejects direct tuple initializers whose expanded type
would exceed 16,384 element slots. For example, in
`self.pair = (self.previous, self.previous)`, the checker counts the
slots of the earlier tuple twice.

Initialize each field exactly once. An initializer can compute local values,
read fields it has already set, check assertions, and initialize inherited
fields with `super().__init__`. Once all fields are set, it can run loops to
populate their containers. Initialization must hold even if a loop runs
zero times or a branch is skipped. A partially initialized receiver cannot
escape, including through a call to a base initializer.

When a checked guard narrows an optional record stored in a mutable field, each subsequent attribute read checks the current field; clearing it through an alias produces the usual `AttributeError`.

Two sibling classes can share one inherited layout when each adds only
ordinary methods, read-only properties or static methods. Both must have
the same single direct base, the same inherited constructor and the same
field prefix. A child searches its first parent, then its second parent,
then the common ancestors. A concrete property can satisfy an abstract
declaration. Direct `super().method(...)` calls keep the receiver and
start after the declaring class in that order. Combining independent
constructors, extra storage on both arms or arbitrary descriptors remains
unsupported.

An instance method or getter can read `super().name` when the next
descriptor is a plain property. Lookup starts after the class that defined
the method in the receiver's method resolution order. The getter runs on
the original object, so mutations and calls to overridden methods remain
observable. A cached property through `super()` is unsupported.

A truth test or an explicit `is not None` check on an optional scalar
property can narrow the immediately following read on the same local.
The compiler verifies that each concrete getter returns a single stored
field, including overrides selected by the receiver's layout. For example,
`if obj.name: names.append(obj.name)` can add to a typed string list.
An intervening setter, a callback in an earlier argument, a mutating
getter or a descriptor lookup that could run Python prevents this proof.
Both reads still execute.

`@property` marks a getter with only the receiver. Each read calls it again. A following `@name.setter` or a class binding `name = property(get_name, set_name)` uses a fixed instance method to handle writes. Assignment evaluates the value before the receiver and discards the setter’s return. Augmented assignment evaluates the receiver once, calls the getter before evaluating the right operand, then invokes the setter with the result. A subclass may replace a property, including by removing its setter. Deletion is unsupported. An ordinary fixed class can use `@functools.cached_property` on a getter with an annotated result: the first successful read caches the value on that instance, including `None`. A failed getter runs again on the next read. Overriding or deleting the cached attribute is unsupported. `@classmethod` binds a first positional parameter named `cls` to the declaring class; `cls(...)` and `cls.method(...)` resolve statically. `@staticmethod` has no implicit parameter. Class/static methods work through either a class or an instance, and an instance expression still evaluates before arguments. `Class.method(instance, ...)` also supports unbound instance methods. `typing.Self`, including aliases and quoted annotations, means the owning class in method annotations; it is not a runtime type object or a stored class value.

`@dataclass` and `@dataclass(...)` generate structural initialization, equality, and repr using the same fixed layout. Import aliases and reexports of `dataclasses.dataclass` and `dataclasses.field` retain their identity. This is a compile-time facility, not general decorator execution.

```python
from dataclasses import dataclass, field
from typing import Self

@dataclass(slots=True, frozen=True, kw_only=True)
class Snapshot:
    name: str
    values: list[int] = field(default_factory=list)

    @classmethod
    def named(cls, name: str) -> Self:
        return cls(name=name)

    @property
    def count(self) -> int:
        return len(self.values)

snapshot = Snapshot.named("sample")
snapshot.values.append(1)
print(snapshot.count)
```

Dataclass fields may use exact scalar literal defaults or `field(default_factory=list)`, `dict`, or `set`. Each omitted factory field gets a fresh container; explicit arguments retain their identity. Optional container factories preserve the distinction between an omitted value and explicit `None`. `kw_only` works at class and field level, including a field override. Fields also accept `compare` and `repr` flags. Flags require literal booleans; custom factories and mutable literal defaults are rejected.

Class options `init`, `eq`, `repr`, `frozen`, `kw_only`, and `slots` are supported. A mutable dataclass may retain an explicit initializer under the ordinary constructor rules; `init=False` requires one. Both values of `slots` keep the language's fixed-layout contract. Frozen records reject field assignments at compile time; their referenced containers remain mutable. Dataclasses accept exact string lists and fixed tuples of strings for `Iterable[str]` fields. They preserve the original container for representation, identity, truth, iteration, and length. The generated initializer calls an instance method `__post_init__(self) -> None` after assigning every field and default factory. An explicit initializer controls its own calls. Explicit frozen initializers, `InitVar`, `ClassVar`, `field(init=False)`, custom metadata, generated ordering, custom hashes, and weak-reference slots are unsupported. `match_args` is accepted without adding positional class patterns or runtime `__match_args__` access. Frozen records do not add class-valued dictionary keys or set members.

Generated equality follows modern CPython: an object equals itself; otherwise instances of the same dataclass compare selected fields in declaration order. `eq=False` preserves identity equality. Distinct records containing the same scalar NaN compare unequal. Compared container fields containing floats are rejected because native unboxed floats cannot preserve Python container NaN identity; use `field(compare=False)` or `@dataclass(eq=False)` for such storage. Nested record fields preserve their own identity and equality behavior.

Fixed classes and dataclasses can define `__str__(self) -> str`. `str(record)`, `print(record)`, `f"{record}"`, and `f"{record!s}"` call this method once. Without an override they use the record’s repr. The method also supports ordinary instance calls and bound method values.

In reachable builds, a program can compare two records even when an uncalled
`__eq__` writes out the generated dataclass comparison. Imre verifies that
the method returns `NotImplemented` for other types and compares each
participating field in order. The class must be sealed, and the field
comparison must agree with generated equality even for `x == x`. For
example, an explicit comparison of a float field could change the result
for NaN and is rejected.

Generated dataclass repr includes field names and values in declaration order, omitting `field(repr=False)`. `repr(record)`, `f"{record!r}"`, and representations of records inside containers use this repr even when the record defines `__str__`. With `repr=False`, the class uses the ordinary object repr, which includes its address. Resource fields require `repr=False` on the field or class.

Fixed classes reserve field names beginning with `__`. A fixed class can extend one concrete base and inherit its fields and methods. Its instances keep a statically known field layout. The compiler rejects multiple concrete bases, metaclasses and dynamically added fields. Class-field ownership types must form an acyclic graph, following list elements, dictionary values, tuple positions, and optional payloads. For example, fields `children: list["Node"]`, `named: dict[str, "Node"]`, and `parent: "Node | None"` inside class `Node` are rejected even when unused or initialized empty. Methods may accept or return their own class because those signatures do not create stored references.

Plain fixed classes may initialize unannotated scalar, list, set or dictionary attributes in their bodies. A class executes these assignments in order, once, at its definition. An initializer can call a typed helper and refer to an earlier assignment in the same class; an unqualified name does not search base classes. Instances inherit the same value, so mutating a shared container affects every unshadowed reader. Assigning to an instance creates an override; deleting it reveals the current class value. Assigning through a subclass name creates a subclass binding. Assignments retain the inferred data type. Literal strings and fixed tuples of strings keep their existing read-only class binding rules. These rules cover ordinary data attributes; arbitrary descriptors, class-body control flow, and deletion of class bindings are unsupported.

### Immutable value structs

Use the first-party decorator for a small immutable value whose identity is never observed:

```python
from imre import struct

@struct
class Point:
    x: float
    y: float

    def norm2(self) -> float:
        return self.x * self.x + self.y * self.y

points: list[Point] = [Point(1.0, 2.0)]
saved = points[0]
points[0] = Point(3.0, 4.0)
print(saved.norm2())  # 5.0
```

A struct is final and has one or more required, exactly typed `float` or `bool` fields.
The generated constructor accepts positional and named arguments. Fields are read-only;
update a list entry by replacing the whole value. Ordinary instance methods are allowed.
There are no field defaults, inheritance, or user-defined construction, equality, or hashing.

Struct equality compares fields of the same declared type. All float NaNs compare equal
*as fields of these values*, and the two signed zeros compare equal. Reading the float
itself still uses Python floating-point behavior. Hashing, list membership, dictionary
keys and set membership agree with that equality. Structs do not expose instance identity:
use `==`, never `is`, `id()` or a weak reference. `p is None` on an optional value
is supported. The enclosing list still has normal identity and mutation semantics.

Imre normally stores the scalar fields of consecutive elements of `list[Point]` contiguously.
Each field occupies an eight-byte slot; the example uses 16 bytes per element.
There is no record header, pointer, or reference count per element in that buffer.
For `points = [p] * n`, Imre can store one immutable point and the logical length.
Assigning `points[i] = q` changes that slot alone. Imre stores only slots whose
field bits differ from `p`; writing the original bits back removes the exception.
This includes the sign of zero, even though the two zeros compare equal. Copies,
slices, and pops can preserve sparse storage. When sufficiently many slots differ,
one write can reserve and fill a packed buffer in O(n); subsequent writes to it
update individual rows. These storage choices are private to Imre.
A point taken out of the list remains valid after replacement, growth or clearing.
The compiler can project fields directly or copy them to a stack temporary; uses that
need an independently owned record can allocate one. This layout is private to Imre.
On CPython, putting the repository's `stdlib/` on `PYTHONPATH` supplies the same
decorator and value operations, with standard slotted objects and a regular list.
CPython can still observe object identity; programs that do so are outside the contract.

## Concrete containers and optional values

A loop counting strings from a list into a dictionary can update several
entries in one native call. The keys are processed in order. If a count
needs arbitrary precision or a subscription is missing, the ordinary
update resumes at that key with all previous writes visible.

Append-only tables of integer pairs (`list[list[tuple[int, int]]]`) can
store pairs inline when all uses of the table and its rows permit it.
Aliases and direct calls must agree on the layout. An unrelated list of
the same type can use ordinary storage independently.

An empty tuple or a fixed tuple of homogeneous `str`, `bytes`, `int`, or `bool` supports `in` and `not in`. The needle and all tuple elements evaluate in Python order before the first comparison.

`collections.deque[T]` stores one concrete element type in a native ring. Its
constructor accepts an iterable and an optional nonnegative `maxlen`. It supports
append, pop, and extend at either end, clear, shallow copy, equality, length,
truth testing, and forward or reverse iteration. In-place reversal preserves
the bound and the positions of active iterators. A saved append, pop, or reverse
method keeps its receiver alive. An unannotated empty deque defaults to integer elements.
Calling `d.__init__(iterable, maxlen)` validates the new bound, clears the
same deque, and consumes the iterable. If iteration raises, items already
appended remain visible through aliases. Omitting `maxlen` removes the old bound.
Integer and boolean indices support reads, replacement, deletion and numeric
augmented assignment, including negative positions. Replacement keeps an
iterator valid; deletion invalidates it. Membership supports homogeneous
integers, strings and booleans.

`list[T]` has one concrete element type, such as `list[str]`, `list[Counter]`, or `list[list[int]]`. Types are invariant: an existing `list[str]` cannot become `list[str | None]` through assignment or a call. Every append and indexed write checks the exact element type. Repetition preserves element values and shares reference-type elements across positions. Lists of immutable value structs store scalar payloads inline; `list[int]` uses specialized tagged-integer storage. Other lists use owned runtime slots. Calling `reverse()` reverses either list in place and returns `None`; aliases and active iterators see the new order.

An unquoted `Sequence[T]` parameter from `collections.abc` or `typing` accepts
an exact `list[T]` or an omitted `()` default. Its body may iterate the
parameter, test its truth, apply `map(str, parameter)`, or call `len`. Parameters without a
tuple default also support read-only indexing and slicing. A list keeps its
identity, so mutations through existing aliases remain visible.

A module-level function with a required `Sequence[T]` parameter can also accept
an exact tuple of `T` when it uses the parameter only for iteration, integer
indexing, truth tests, or calls to the original built-ins `tuple` and `len`. List and tuple callers share
one compiled body. For example, `def first(xs: Sequence[int]) -> int: return xs[0]`
accepts both `first([1, 2])` and `first((1, 2))`.
Converting a sequence to a tuple takes a shallow snapshot of list elements
or returns the original tuple. Forwarding a parameter with an empty tuple
default to a checked sequence input preserves its actual owner, including
the default. A union of a nominal class and a sequence of integers,
records, or fixed tuples can be narrowed to the sequence by `isinstance`.

A function returning `Sequence[T]` can return an exact `list[T]`.

A fresh dictionary can infer its type from an indexed store. This can use
fields of an inferred tuple result, or an empty list followed by an append
to that entry. An intersection with a known set can supply a missing
element type for a fresh set. All writes must fit the inferred type.

`dict[K, V]` accepts exact `int`, `str`, `bytes`, `Path`, or immutable fixed-tuple keys and one concrete value type. Tuple keys may recursively contain `int`, `bool`, `str`, `bytes`, `Path`, `None`, and nullable forms of those immutable fields. Floats, records, mutable containers, and the `str | bytes` union are excluded from keys. Keys use value equality under one exact type; booleans cannot stand in for integer keys, and a bare `bool` is not a key type. Nonempty literals infer these types from their first entry; `{}` and `dict()` require a concrete contextual type. Duplicate keys keep the first insertion position and the last value. Replacing a value keeps its position, while deletion and reinsertion move the key to the end. `mapping[key]`, assignment, `del mapping[key]`, integer augmented assignment, `len`, and single `in`/`not in` comparisons are supported. Missing required reads and deletes report `KeyError`.

`mapping.get(key)` returns `V | None`, flattened when `V` is already optional or `None`. A default must fit `V | None`; a guaranteed `V` default gives a `V` result. `mapping.pop(key)` removes and returns a stored `V`, raising `KeyError` on a miss. With a default, it follows the same result typing as `get`. Defaults are evaluated eagerly even when the key exists. Container literals in defaults receive the dictionary's declared value type. Dictionaries are invariant in their key and value types.

Dictionaries and sets cache the internal hash of a reused long string. The
first hash reads the whole string. Comparing equal keys from different
allocations can still require a full comparison. The public `hash(str)` uses
a separate cache that respects Python's hash seed and Unicode representation.

The public `hash(tuple_value)` follows the CPython 3.14 64-bit tuple
algorithm for fixed, variadic and nested plain tuples of integers, booleans,
strings, bytes and `None`. Each member of a closed union must meet this
contract. This walk borrows the rooted tuple and uses an explicit stack.
It respects the same string and bytes hash seed as scalar hashing. Mutable
payloads and arbitrary user-defined hash methods are outside this projection.

For integer values, `d[k] = d.get(k, initial) + delta` and subtraction can
use one key lookup. The dictionary and scalar key must be the same bound
locals on both sides. The initial value and delta must be bound integer
locals or small integer literals. Calls and other expressions retain the
ordinary evaluation order.

`collections.Counter[K]` uses exact string or integer keys and arbitrary-precision integer counts. `Counter(iterable)` counts each key, and `Counter(mapping)` copies integer counts. A bare `Counter` annotation or unconstrained empty `Counter()` uses string keys. `Counter[int]()` and an annotated `Counter[int]` destination select integer keys. String-key counters also accept keyword counts. `update` adds its positional iterable or mapping and then the keyword counts, retaining negative and zero entries. A missing subscription returns zero without inserting. Membership, `get`, key iteration and `items()` inspect the stored entries. Deleting an absent key is a no-op. `total()` and `sum(c.values())` sum all counts. Frozen dataclasses can hold independently created counters with `field(default_factory=Counter)`. `subtract(iterable, **counts)` decrements instead of replacing counts and retains nonpositive values. Typed mappings contribute their counts; other iterables contribute one per occurrence. Bound and unbound update/subtract calls support native argument errors.

Counter equality and multiset inclusion (`<`, `<=`, `>`, `>=`) compare the counts for every key of either counter. An absent key contributes zero.

`Counter.elements()` returns an iterator over the stored keys in insertion
order. Each positive integer count repeats its key; a change to a later entry
is visible when the iterator reaches it.

`_collections._count_elements(mapping, iterable)`, also exported by
`collections`, adds one per yielded key. It accepts dictionaries with integer
counts and concrete classes with `get` and `__setitem__` methods. It updates
the receiver before requesting another key, so mutations survive later errors.

`mapping.clear()` removes every entry in place and returns `None`. Aliases see
the empty dictionary; a `Counter` still returns zero for a missing key, and a
`defaultdict` keeps its factory. `dict.clear(mapping)` and the inherited class
methods `Counter.clear(mapping)` and `defaultdict.clear(mapping)` do the same.

`Counter.copy()` preserves its zero for missing keys, and `defaultdict.copy()`
preserves the original factory. Each copy holds the original keys and values.

`mapping.update(other, key=value)`
evaluates its arguments first, replaces existing values without moving their
keys, then appends new keys in order. The positional source can be any supported
dictionary of the same key and value types; keyword entries require string
keys. A Counter retains its additive update behavior through a dict annotation.

`dict(source, key=value)` constructs a plain dictionary from a typed mapping
or an iterable of two-field tuples. Entries from the source precede the keyword
entries; replacing a key keeps its original position. The new dictionary shares
stored values with its input. A missing key raises `KeyError` even when the
source was a Counter or defaultdict.

Unary `+` and `-` select positive counts and negated negative counts. Binary `+`, `-`, `|` and `&` return a fresh Counter with positive counts, preserving the surviving left keys followed by new right keys in insertion order. Augmented assignment to a Counter local mutates the existing object, including when the right operand aliases it.

`mapping.copy()` on a plain typed dictionary returns a fresh dictionary in
insertion order. Each key and value is shared with the source; inserting or
deleting an entry in the copy leaves the source dictionary unchanged.

`array.array` is available as a class value: it retains its module, name,
representation and identity. `issubclass` recognizes its virtual registration
with `collections.abc.MutableSequence` and `collections.abc.Sequence`, and
distinguishes both from `collections.abc.MutableMapping`.

`dict.fromkeys(iterable, value)` builds a fresh dictionary in first-key order.
It evaluates the value once, defaults it to `None`, and shares that object
among all keys. A bound call uses the receiver's class without copying its
entries. A native defaultdict produces a new mapping with no default factory;
a native Counter raises `NotImplementedError`.

`collections.OrderedDict[K, V]` accepts the same typed mappings, pairs and
keyword entries as `dict`. Replacing a value preserves its position; deleting
and reinserting the key moves it to the end. Two ordered dictionaries compare
both their keys' order and their values. When one operand is a plain dictionary
of the same key and value types, equality ignores order. The bound `copy()`
retains the concrete mapping type and shares its values. Changing keys during
iteration raises `RuntimeError` if another key remained to be yielded.

`collections.defaultdict[K, list[T]]` accepts `defaultdict(list)` in a typed context. For a fresh local or module variable, a later `groups[key].append(item)` can establish both types. Annotate the variable if either type is ambiguous. A missing subscription inserts a fresh list and returns it. Further subscriptions return that same list through every alias, including a `dict[K, list[T]]` parameter. Membership, `get`, and key unions leave missing keys absent.

Its `default_factory` can be read and set to `list` or `None` through a typed
defaultdict. An explicit `__missing__(key)` call runs the list factory, then
returns the stored object if the key already exists. With no factory it raises
`KeyError` for any key of the declared type, even one present in the mapping.

`collections.ChainMap[K, V]` accepts dictionaries with matching key and value
types and exposes them in its mutable `maps` list. A no-argument constructor
starts with a fresh dictionary. Replacing `maps` affects all aliases of the
ChainMap; callers that saved the previous list still hold that list. Truth
testing checks whether any underlying dictionary is nonempty. `repr` uses the
current mappings in order. Subscription searches the layers in order, including
the missing-key behavior of a Counter or defaultdict. Membership never inserts a
key. `get(key, default=None)` tests membership before subscribing, and indexed
assignment writes through to the first dictionary.

The typed path supports `|` between direct `mapping.keys()` operands and sets of the same key type, including chained unions. Each union reads the two key sources after evaluating both operands, and returns an independent set.

`set[T]` accepts the same exact scalar or immutable fixed-tuple shapes as dictionary keys, with the same value equality. Nonempty literals infer their element type and evaluate every element from left to right, including duplicates. Empty `set()` requires a concrete contextual type. `add(value)` inserts an element, `discard(value)` removes it when present, and `update(other_set)` merges one set of the same element type. All three return `None`. Adding a duplicate or discarding a missing element is a no-op. `len`, single `in`/`not in` comparisons, direct iteration, and loop-head `enumerate` are supported. Set iteration and display order are unspecified. Iteration checks size changes and owns each yielded element before the body can remove it.

`set(cursor)` consumes a native iterator from its current position and owns each distinct element. `set` can also consume ranges, generator expressions and typed iterator pipelines directly. An empty `set()` in a conditional can take its element type from the other branch.

Sets with the same checked element type support equality, inequality, subset and superset comparisons, and f-string display. Union (`|`), intersection (`&`) and difference (`-`) on sets or dictionary key views return a fresh set. Symmetric difference, `remove` and `pop` are unsupported.

Direct calls to `issubset`, `issuperset` and `isdisjoint` on sets and
frozensets accept one positional iterable with a matching element type.
Superset and disjointness stop at the first counterexample. With a
general iterable, subset tracks distinct matches and stops once a match
completes the intersection. An empty receiver still consumes that
iterable. Exceptions and mutations while pulling items remain observable.

`s.intersection(iterable)` accepts one iterable with the same element type. It returns a new set and stops pulling from an iterator once a match completes the intersection.

After a terminating guard such as `if len(row) != 3: raise ValueError(...)`, `tuple(row)` can materialize a fixed tuple from a scalar list. A checked replacement of a list element preserves the length; a resize, rebinding, or unknown call invalidates it. Tuple types name each position, for example `tuple[str, int, list[Counter]]`; `tuple[()]` is empty. A tuple's slots cannot be reassigned, but a referenced list or instance can still be mutated. Indexes into a fixed positional layout must be in-range integer literals, optionally negative. Homogeneous runtime-sized tuples accept integer expressions and raise `IndexError` at runtime. Tuple concatenation and repetition are not supported. Tuple equality and inequality require the same concrete immutable shape accepted for dictionary keys. Ordered scalar tuple shapes additionally support lexicographic `<`, `<=`, `>`, and `>=`, including nested tuples and fields whose exact type is `None`. Nullable tuple fields permit equality but exclude ordering. Lists of matching immutable scalar tuples support `==` and `!=`. They compare lengths and then tuple values in order. Mutable tuple fields and float fields are outside this comparison.

Fixed tuples, lists, strings, and bytes support the nested and starred assignment patterns described in [assignment and container expansion](#assignment-and-container-expansion). Concrete list lengths are checked at runtime; fixed-tuple shapes are checked during compilation.

A plain `for` loop can iterate a fixed tuple with one element type, including a module constant. The tuple is evaluated once before the body runs.

`for value in values` evaluates a concrete list once and retains that original list even if the source name or field is later replaced. It reads the current length and acquires the next element at each step. Appending, removing, or replacing elements through an alias therefore has Python's index-based list-iteration behavior. The current item remains owned if the body removes it from the list. `enumerate(values, start)` captures the list before evaluating its optional integer start and yields fixed `(int, T)` tuples; its counter supports arbitrary precision and is independent of visible target rebinding. Both forms support `break`, `continue`, nested loops, and early returns. A target first introduced by a loop remains potentially uninitialized afterward because the loop may be empty. Escaping iterator values and user-defined iteration protocols are not supported.

Immediate consumers also accept `iter(lambda: expr, sentinel)` for an exact `str` or `bytes` result and a sentinel of the same type. The sentinel is evaluated once. Each pull reads the current enclosing locals; a matching result or a producer raising `StopIteration` ends iteration. Other errors propagate. The nullary lambda does not escape. Imre rejects a delayed pull that reads an exception binding the loop body can delete.

`for` and `while` support an `else` suite. It runs when iteration is exhausted or the condition becomes false, including zero iterations. `break` skips it; `continue` does not. Returns and escaping errors skip it. A `finally` block can override any pending transfer: a break replaced by continue can eventually reach else, while a continue replaced by break skips it. The completed loop is no longer an enclosing loop for its else suite, so `break` and `continue` there refer to an outer loop. Compiler-owned iterator and source roots are released before the else suite, preserving drop-time file flushing; the visible loop target keeps its usual last-item binding.

The checker joins assignments from surviving break paths with the normally completed else suite. A search can assign its result before every break and assign a fallback in else, then use the result afterward. An else suite does not make the iteration target initialized when the iterable was empty. False-condition optional facts are available inside a while-else suite; finally writes and exception-handler target deletion cannot preserve stale facts on break paths.

`for key in mapping` and `for key, value in mapping.items()` visit insertion order. `enumerate` accepts either form and creates the iterator after evaluating its start argument. `for value in mapping.values()` visits values in the same order. Each yielded key or value has its own owner before the body runs. If the loop replaces an existing value, later iterations see the replacement. A changed size at the next step reports `RuntimeError`, including after the last yielded item. Same-size structural mutation may report changed keys or skip entries.

Loops and reductions can consume dictionary views directly. Use `keys()`, `items()` or `values()` at the point of consumption.

Literal elements receive types from an annotated variable, an existing storage location, a function or method argument, or a return annotation. This also applies inside nested literals and list repetition: `rows: list[list[str]] = [[], []]` creates two independent string lists. It does not convert an existing container to a different element type.

`T | None` permits a value of exactly `T` or `None`. Storage, call, and return boundaries enforce the optional's exact payload type; a bare return or falling off an optional-returning function produces `None`. The bounded `str | bytes` union described above is also supported; arbitrary unions are not. Use `value is None` or `value is not None` before accessing an unknown optional payload. Direct checks of local names narrow the relevant branches, short-circuit operands, assertions, and guarded loop bodies; early exits preserve facts on the remaining path. Rebinding updates those facts, and possible stores in a loop invalidate facts that later iterations could contradict.

Narrowing applies to local bindings, not mutable fields or indexed elements. Copy a field or element into a local before checking it; the local owns its value even if an alias later replaces the original slot. Compare an optional payload only after narrowing it. A truth test also narrows a true optional local to its payload; a false optional container may still be an empty container.

## Eager comprehensions

List, dictionary, and set comprehensions support nested `for` clauses and zero or more filters using Python truth tests per clause. Sources include concrete containers, strings, bytes, ranges, and the supported immediate iterator pipelines. Targets use the same unpacking rules as ordinary loops.

```python
def positives(rows: list[list[int]]) -> list[int]:
    return [value for row in rows for value in row if value > 0]


names: list[str] = ["alpha", "beta", "alpha"]
unique = {name for name in names}
last_position = {name: index for index, name in enumerate(names)}
```

The leftmost iterable uses the enclosing scope and is evaluated once. All clause targets belong to the comprehension's separate scope, including names first assigned by later clauses; they cannot fall back to an outer binding before assignment. Targets may shadow an enclosing local of another type and never replace that outer binding. Nested comprehensions have their own scope. Static module/definition bindings and reserved builtins retain their existing shadowing restrictions.

Clauses nest from left to right. Each inner iterable is evaluated when its enclosing iteration reaches it; filters short-circuit in source order, and the element expression runs only after all filters pass. Dictionary keys are evaluated and owned before their values. Duplicate dictionary keys retain their first insertion position and last value. Set traversal remains unspecified.

Results have exact element/key/value types, inferred from the checked body or supplied by a typed storage, argument, or return boundary. Context also reaches nested literals and comprehensions. Filters can narrow optional local targets before constructing an element. These rules do not convert an existing container to a different element type. Filters use the same truth tests as ordinary conditions.

A final filter such as `if row.tag is not None` also narrows a direct read
of that stored field in the result. In a dictionary display the key must
preserve the field before the value reads it. Reading other stored fields or
`Path.name` satisfies that requirement. A call that can mutate the row does
not. Ordinary f-strings render a `str | None` field as its text or `"None"`.

Capturing an outer local preserves its value and shared object identity; field and indexed reads still occur where written inside the body. Mutations through aliases retain the existing list/dictionary/set iteration behavior. A failure propagates through normal handlers and finally blocks, releasing the partial result and temporary owners without rolling back earlier user-visible mutations. Eager comprehensions do not expose an iterator, closure, callback, or partially built result. Generator expressions use the separate lazy rules above; other generator functions, async clauses, and user-defined iteration protocols remain unsupported.

## Ownership and errors

If the result of pure integer arithmetic is masked with a nonnegative
literal below `2**62`, Imre can compute only the low bits that survive.
For example, `(x * x + i) & 0xFFFFFFFF` is exact even when the product
exceeds a machine word. A positive power-of-two remainder admits the same
optimization. Division and right shifts within the expression can depend
on high bits and keep their ordinary semantics. In a unit-step range
loop, a single masked update can keep the accumulator and index unboxed
between interrupt checks. Loops over immutable bytes can do the same for
successive updates to one integer, such as `x = ((x ^ byte) * prime) % size`.
If the divisor is a parameter, Imre checks for a positive power of two at
runtime before batching the updates.

Assignment and return expressions produce owned references when their type needs one. Operator and call operands may borrow a direct local only when later expression evaluation cannot replace that binding; earlier operands retain separate owners across assignment expressions. Parameters that can own a file take a reference on entry, so rebinding can close the previous value inside the function. Other unchanged parameters can borrow the caller's root. Owned local slots release their values on exit. A return acquires or transfers ownership even when returning a borrowed parameter. List-element reads generally remain owned across later evaluation; field and tuple reads, optional unwrapping, pops, and computed results are also owned, so mutation cannot invalidate an intermediate value. This also keeps a method receiver alive if later arguments replace its original field. An assignment publishes the replacement before dropping the old value. Ordinary subscript and field assignment evaluate the RHS first; augmented assignment instead captures the target and old value before evaluating its RHS.

Integer representation is canonical: values from `-2**62` through `2**62 - 1` always use tagged machine words; values outside that range use `num-bigint`. Checked arithmetic promotes and demotes as needed. Foreign adapters must preserve this invariant before passing integers to generated code.

Conservative interval facts track immutable integer values in local slots across reassignment and control flow. Heap reads and user-call results start unknown. Direct arithmetic requires proofs that both operands and the result fit the small representation; only proved representable arithmetic and tagging shifts receive LLVM's `nsw` overflow flag. Unknown bounds, analysis overflow, or a possibly zero divisor retain checked lowering. Division by zero remains a language error at every optimization level. `range` arguments are captured once, and a specialized hidden cursor must also fit after its final increment; assigning to the visible target does not change its progression.

A whole-function proof can omit old-value and exit ownership checks for an integer local when every possible write or move into that slot is proved small. Parameters and unknown replacements disqualify that whole-slot proof. A separate assignment-time proof can omit old-value cleanup after the RHS succeeds when its first operand reads that exact slot as a proved small integer and later evaluation cannot replace, clear, or move the slot. Exit and exceptional cleanup retain their own ownership checks.

A proved nonnegative small index may use a decoded native-index ABI. Ordinary reads and all writes still check the container's current bounds. A separately guarded canonical reduction can prove an exact source/cursor read in bounds before its unique cursor advance, while the source remains rooted and unchanged. Such reads use an infallible borrowed accessor; reads after the advance, in the loop's else suite, at another index, or from another source retain checks. Unknown calls, mutation, hidden writes, and early continue paths must satisfy the proof or keep the original checked loop. Negative or arbitrary-precision indices retain their normal normalization and error behavior.

Element reads otherwise acquire ownership before later evaluation can remove them. A direct integer-list read in a two-operand integer comparison can also borrow when both complete operand trees are proved nonmutating; the local keeps the list rooted until the comparison consumes the handle. Chained comparisons and potentially mutating evaluation retain owned reads. A same-list copy with simple, proved indices can combine its get and set, checking and acquiring the source before checking and replacing the destination.

Heap objects are nonmoving reference-counted allocations. Classes and fixed tuples use concrete fixed layouts. A tuple made from runtime-sized spreads owns its field layout. Homogeneous lists, sets and dictionaries store representation metadata once per container rather than in each element. Optionals occupy one nullable word: zero means absent, present integers and pointers keep their payload word, and optional booleans encode False/True as one/two. Present optional floats own a separate immutable binary64 allocation so every float bit pattern remains available; ordinary floats remain unboxed. These representations do not change the supported Python values or shared mutation behavior.

Writes acquire the replacement before releasing the displaced value, and reads acquire ownership before the receiver can be released, apart from the explicitly proved rooted integer borrows above. Fixed records start with zeroed fields and use a static destruction descriptor, so failed construction safely releases every initialized owner. Generated field accesses are direct; their receiver remains rooted and the checker proves complete initialization before a read. Container storage uses scoped `UnsafeCell` closures on one execution thread: mutable access is exclusive, operations cannot reenter through aliases, and no storage reference or resizable-buffer address may escape. Independently owned values and explicitly constrained borrowed integer handles may escape; displaced owners are dropped after access ends.

Dictionaries keep entries in insertion order. For evenly spaced small integer keys, the runtime computes an entry's position from the first key and the spacing. Deletion leaves a vacant slot. Other keys use a randomized hash index. During compaction, integer tables can also use a bounded array of positions indexed by the low bits of the key. Lookups always check the full key. A collision can use the hash index without moving earlier entries. Sets own keys without dummy value slots or an ordering guarantee. Iterators root their container and keep no storage reference across a loop body. Compaction adjusts active cursors to account for removed slots.

For fixed layouts, the compiler checks class fields for ownership cycles through classes and containers. There are no finalizers or user callbacks under storage access. Threaded or reentrant extension boundaries would need to preserve these rules. The Python object heap traces roots and can reclaim unreachable cycles. Extension ABIs, sandboxing, and memory-safety proofs require additional design and evidence.

Language errors propagate through explicit checked call results and can be caught. Each fallible runtime call records an owned pending exception and reports failure through either its result or a pending-state query; generated code checks before decoding or acquiring a result. Integer-list reads reserve raw zero for failure, while writes return a 32-bit success flag. Other calls retain the pending-state check. Proven fixed-field operations and functions whose complete bodies cannot raise omit redundant queries; their argument and receiver evaluations retain their own checks. Partial expression values, constructor fields, unpacking temporaries, and loop iterator roots are released when their scopes exit. Function propagation also releases owned locals. No Rust panic or native stack unwinding implements language exceptions. Uncaught errors print an exception category and message and return process status 1 after cleanup. Actual allocation failures and invalid internal ABI operations may still terminate the process. The compiler and runtime archive must be rebuilt together when this private ABI changes.

Exceptions contain an immutable category, message, optional explicit cause, and context-suppression flag. Process status errors additionally retain the original argument list, return code, and captured strings, and format their message from the current argument list. A cause can be attached only while raising a freshly constructed exception, and cause attributes cannot be written, so cause chains remain acyclic. Deep uniquely owned cause chains are released iteratively. There are no traceback, frame, or implicit context references. Function and generator frames release their owners while propagating an exception. A file may close earlier than in CPython, where a traceback can keep those locals alive. A source-defined exception can inherit from one known exception class. A subclass with a docstring or `pass` uses the inherited constructor and matches its ancestor handlers. A failing `asyncio.TaskGroup` can raise an exception group. Full traceback objects, implicit exception context, attaching causes to existing instances and `except*` remain unsupported.

## Exceptions and cleanup

Imre compiles the single-exception paths of CPython 3.14.5's
`contextlib.suppress` from Python source. Regenerate the annotated
projection with `python3.14 tools/contextlib_suppress.py` using that exact
release. Nested and reusable managers match subclasses, propagate
unmatched exceptions and return `None` on entry. An empty exception
tuple suppresses nothing. Exception groups are outside the native domain.

If a function's protected `try` or synchronous `with` body begins with
an absolute import whose top-level provider is provably missing, it raises
`ModuleNotFoundError` at the import. Managers enter before the import and
can suppress or propagate the error. An existing package missing an
attribute does not qualify. The search records missing files so that
adding a provider invalidates this decision.

A function or method can capture `*errors: type[BaseException]` from
statically known exception classes. Its immutable tuple can be held in a
record, tested for truth, measured with `len` or passed to `issubclass`
with the exception class received by `__exit__`. Computed class operands,
unpacking, item access and iteration over that tuple are unsupported.

A caught `Exception` or `BaseException`, including `cm.exception` from
`unittest.TestCase.assertRaises`, exposes its original positional arguments in
`error.args`. The tuple can outlive the handler. Its mutable contents still
refer to the original objects. Read its length, index it, or format it with
`repr`. An integer subscript on a retained dictionary looks up that key,
and a missing key raises `KeyError`. A retained exception from a task group
keeps its class and its own `str` and `repr` methods. An identity comparison with a known tuple (including another
`error.args` getter) compares the underlying tuple. Assigning a new `.args`
tuple and identity comparisons between arbitrary erased scalar values are
outside the native subset.

The args preserve how an error was raised. For example, a failed
`subprocess.run(check=True)` has `(returncode, cmd)`; a failed
`CompletedProcess.check_returncode()` also includes stdout and stderr.
`SystemExit(1, 2).args` is the same tuple as its code, while
`SystemExit((1, 2)).args` contains that tuple as one argument.

An explicitly typed local assigned in a `try` body may be read after a handled exception. When a simple assignment did not complete on that path and no earlier value exists, the read raises `UnboundLocalError` (a `NameError`). A successfully assigned `None` remains an ordinary value.

`ImportError` and its subclass `ModuleNotFoundError` retain their positional
arguments in `.args`. The keyword-only `name`, `path`, and `name_from` attributes
default to `None`; `.msg` is the sole positional argument, or `None`. Arguments
can be `None`, booleans, integers, strings, bytes, or fixed tuples of these
values. On a constructed or narrowed import exception, these fields support
`str`, `repr`, equality, truth, and type tests. Strings, bytes, and tuples also
support length and integer indexing. Reinitializing an instance resets omitted
fields. A fresh keyword dictionary display can supply the three fields. A
repeated key inside one display uses its last value; supplying the same key in
two call arguments raises `TypeError` before initialization. If a keyword is an
unknown name or an integer, the initializer updates `.args` and raises
`TypeError` at the first invalid key, preserving the import-specific fields. Arbitrary objects,
unpacking a separately stored dictionary, direct field writes, and pickling
remain outside this subset.

User exception classes keep their nominal identity in both builtin and user
handlers. A marker class may inherit several exception bases with a consistent
Python method resolution order. A class that carries fields can use an ordinary
typed initializer or a dataclass initializer with `__post_init__`. The usual
constructor must initialize its base exactly once. An explicit `Exception.__init__(self, ...)`
or `BaseException.__init__(self, ...)` keeps the positional arguments in `.args`,
including `None`, booleans, integers, strings, bytes, and fixed tuples of those
values. The `super().__init__` form accepts zero arguments, one string, or
multiple supported values. A fixed tuple can retain an unbound source
function when every target of its signature has compatible metadata.
A closed set of class constructors can also be retained. The compiler
follows result upcasts and checks every original constructor entry.
Printing the tuple shows the qualified class name. This storage proof
does not grant access to a function's metadata or an erased call ABI.
An isolated class whose initializer only forwards two or more typed
parameters to `super().__init__` can retain the tuple layout directly.
Constant indexes then recover strings, bytes, booleans, integers and
supported callable values with their original types. A negative index
counts from the end. Dynamic and out-of-bounds indexes still use the
ordinary tuple rules. A property annotation alone cannot authorize a
cast from an erased argument.

Constructor keyword arguments, typed fields, and custom `__str__` and
`__repr__` methods use the same object after a raise. A class attribute can name
such a constructor. A subclass can extend one inherited payload or inherit its
constructor unchanged. A base handler sees its original fields, argument tuple
and formatter; a sibling exception remains distinct. Two independent payload
layouts and dynamic constructor selection are unsupported.

One narrower form inherits the positional tuple created by
`BaseException.__new__`. A direct `Exception`, `RuntimeError` or
`ValueError` subclass can declare a single slot annotated `Final[int]`
and use an initializer whose only action assigns its integer argument
to that slot. Only a supplied positional argument enters `.args`.
A keyword or omitted default leaves an empty tuple. Calling this bound
initializer again writes the slot and preserves the original `.args`.
Other payload reinitialization and subclasses of this slotted form remain
unsupported. Literal integer `ClassVar` values are separate class data.
The checker rejects conflicts with descriptors such as `args`.

An unannotated variadic exception initializer can store named parameters in
fields and call `super().__init__` once, forwarding parameters or its positional
tail. A subclass can do the same with fixed or variadic parameters. Supported
values include None, bool, int, float, str, bytes, fixed tuples and typed lists
of these values. Lists preserve identity and mutations in stored fields and
in `.args`. A list whose elements contain `object` cannot be stored this way: a later mutation could create a reference cycle. Scalar literal defaults and keyword-only parameters are supported;
computed or mutable defaults, positional-only parameters, `**kwargs`, arbitrary
objects, and arbitrary code inside these unannotated initializers are unsupported.

The constructible builtin categories are `Exception`, `ArithmeticError`, `ZeroDivisionError`, `OverflowError`, `LookupError`, `IndexError`, `KeyError`, `ValueError`, `AssertionError`, `RuntimeError`, `StopIteration`, `EOFError`, `OSError`, `TypeError`, `AttributeError`, `MemoryError`, `SystemError`, `UnicodeError`, `FileNotFoundError`, `PermissionError`, `IsADirectoryError`, and `NotADirectoryError`, plus the imported `io.UnsupportedOperation`. A constructor takes zero arguments or one supported argument (a string, number, bytes, container, or `None`). Mutable arguments remain live through `.args` and formatting. `raise Category` constructs the zero-argument form; `raise value` requires an exception instance. The annotation `Exception` admits this sealed family and can be used in parameters, returns, fields, containers, and optional values. Specific subclass annotations are currently rejected rather than erasing their narrower contracts. `BaseException` also works as an annotation for this family. Both `BaseException` and `UnicodeDecodeError` are supported as handler categories; directly constructing them is outside the subset.

Handlers select the first matching fixed builtin category or nonempty tuple of categories, using the builtin hierarchy. A bare handler catches any supported exception. `except Category as name` binds an owned exception and deletes that name on every handler exit, even if it previously existed or was rebound inside the handler. Save it under another name to retain it. Bare `raise` uses the dynamically active exception, including from a called function or a `finally` block unwinding an exception; without an active exception it raises `RuntimeError`.

`raise ValueError("message") from cause` and `raise ValueError from cause` accept an exception, supported builtin exception class, nullable exception, or `None` as the cause. The raised exception evaluates before the cause. Readonly `error.__cause__` and `error.__suppress_context__` expose the resulting metadata; `from None` sets suppression with an absent cause. Ordinary re-raising preserves existing metadata. Uncaught explicit chains print their categories and messages in cause order, without traceback objects.

`else` runs only after normal fallthrough from the protected body; its errors are handled outside that try statement. `finally` runs on normal fallthrough, error propagation, `return`, `break`, and `continue`. A new transfer from finally overrides the pending transfer and releases its owned return value or exception. Loop transfers inside finally use the block's lexical loop. Nested handlers restore the previously active exception.

Handlers cannot assume a fallible assignment completed. Definite assignment starts from the protected body's incoming state, excluding names that a nested handler could delete. Optional facts for potentially reassigned names are discarded. Finally is checked against a similarly conservative entry covering all exit reasons; initialize values before try when finally needs them. Integer interval facts in handlers and finally start unknown, and facts after try are conservative. These restrictions can reject safe programs requiring more precise exceptional-flow analysis.

`str(exception)` and `print(exception)` expose the message, including Python's special quoting for a one-string `KeyError`. Missing dictionary keys report the actual integer key or quoted string key. KeyError quoting follows Ruff's repr rules and pinned ICU Unicode data; newly assigned characters can print literally where a CPython build with older Unicode data emits an escape (for example U+1FAEA versus CPython 3.14). Other runtime-generated diagnostic messages are not a CPython text-compatibility promise; category matching and explicitly constructed messages are stable within this quoting rule. `assert` is always enabled independently of optimization, evaluates its optional string message only when false, and raises an empty-message `AssertionError` when no message is provided.

Standard output uses bounded buffering for pipes and files, and flushes each printed line on a terminal. Pending output is also flushed before `input()` waits, before a reported runtime error exits, and before the generated process entry returns normally. If a write or flush returns an error, Imre reports `OSError`; fatal-error flushing is best effort and preserves the original exception category. Generated code explicitly flushes at process exit because its LLVM entry point does not run Rust's standard `main` lifecycle.

Before creating file writers or initializing standard output, the runtime ignores `SIGPIPE` once so disconnected pipes produce catchable I/O errors. The sealed runtime has no user signal handlers or signal API.

## Link options

`imre build` and `imre run` remove unreachable code and data at every optimization level.
Imre passes `-dead_strip` to the macOS linker and `--gc-sections` to the Linux linker.
To inspect an unused function in a linked executable, pass both `--all-definitions` to compile it and `--no-gc-sections` to keep its section. On Linux, Imre also enables full RELRO so the
loader can make the global offset table read-only after resolving dynamic symbols at startup.
Select `-C relro-level=partial` for lazy binding or `-C relro-level=off` to disable RELRO.

Optimized Linux builds discard native debug sections at link time and retain
symbol names, unwind tables and Python tracebacks. Pass `--keep-debug` to
retain any debug information in the runtime and extension archives for native
profilers and debuggers. `--opt-level 0` and `--sanitize` retain it by default.

Linux and WebAssembly accept `-C strip=none` (also `--keep-debug`),
`-C strip=debuginfo`, and `-C strip=symbols`. The last setting discards
the static symbol table and debug sections for deployment. Native
stack traces can lose their names, including sanitizer reports. Keep a
matching unstripped build for diagnosis. WebAssembly drops DWARF by default.
Changing the strip setting relinks cached native objects when available.

Pass `-C link-arg=ARG` once for each extra argument to Clang, in command-line order.
Use Clang's `-Wl,` syntax for linker options. For example, this Linux build writes a link map
and prints the Clang invocation to standard error.

```sh
imre build totals.py -C link-arg=-Wl,-Map=totals.map --verbose-link
```

Set `IMREFLAGS` to whitespace-separated build options. For arguments containing spaces,
set `IMRE_ENCODED_FLAGS` to UTF-8 arguments separated by ASCII unit separators (`0x1f`).
When set, the encoded variable replaces `IMREFLAGS`, even when empty. Imre reads these
options before the command line. The last value wins for individual settings, and
repeated linker arguments accumulate in order. For example, this command enables section
GC for one build.

```sh
IMREFLAGS='--no-gc-sections' imre build totals.py --gc-sections
```

These variables apply to `build` and `run`. Use `--` on the `run` command line to pass
arguments to the compiled program.

## Incremental builds

`imre build` and `imre run` share a per-user cache with the bundled native
Linux toolchain and an ordinary runtime archive. Source builds on x86-64
Debian and Ubuntu can also use the cache with distribution Clang 18 and GNU
BFD as the system `ld`. By default, both commands
reuse the last executable when its sources, import lookups, build options, compiler,
runtime, and native link inputs are still current. Program arguments and the output
path can change between invocations. Imre checks the executable's content
hash before reuse. `build` makes an independent copy. `run` uses a hard link
in a private temporary directory when possible and removes it before user code starts.

The Linux releases use the private Clang and LLD 18 in `imre-toolchain/bin`.
Imre passes the bundled startup objects and libraries to Clang when linking for
the host. Executables use the host's glibc. On x86-64 Debian and Ubuntu, a source
build checks for `/usr/bin/ld.lld-18` and otherwise uses the system GNU linker.
`--verbose-link` shows the selected driver arguments. Changing linkers relinks
with the existing module objects.

LLVM's dependency file cannot represent every POSIX filename. When LLD reads an
object path containing a literal backslash or a custom linker script outside the
system library directories, Imre keeps the module objects and repeats the link
on the next invocation.

After a source edit, Imre checks and lowers the entire import graph. It recompiles
the modules whose emitted LLVM changed and relinks the program. Changing a public
signature or a shared layout can also recompile a caller. Changes to section GC,
debug section retention or RELRO reuse the existing objects. `--verbose-link` performs the link
even when all the module objects are cached.

Build status goes to stderr. Use `-v` or `--verbose` to see each compiled and
reused module, or `-q` or `--quiet` to suppress progress. Set `NO_COLOR` for plain
terminal output. `--whole-program` optimizes all modules together and uses a
separate executable cache. `--no-cache` bypasses cache reads and writes while
preserving the selected code generation mode. These options also work in
`IMREFLAGS` and `IMRE_ENCODED_FLAGS`.

Default builds and `--all-definitions` builds cache executables separately.
A cached executable is reused only while source files and import resolution
are unchanged, including in modules with skipped definitions.

With `--entry-profile FILE`, Imre rereads the profile, checks the selected
code and relinks every time. It can still reuse unchanged module objects
unless you also pass `--whole-program`.

Custom Clang drivers and raw `-C link-arg` arguments, explicit targets, emitted
LLVM, sanitizers, ThinLTO, and unsupported toolchains bypass the native object
and executable cache. By default, cache data lives under
`$XDG_CACHE_HOME/imre/v1` or `~/.cache/imre/v1`. An absolute `IMRE_CACHE_DIR`
overrides the parent directory. Older objects stay available for reverts until
that cache directory is cleared.

## Build and validate

Install the Rust toolchain specified in `rust-toolchain.toml`, Clang 18, and CPython 3.14.5 for differential tests. Build the compiler and runtime together:

```sh
cargo build --workspace --release --locked
target/release/imre check tests/programs/ownership.py
target/release/imre build tests/programs/ownership.py -o /tmp/ownership --emit-llvm /tmp/ownership.ll
/tmp/ownership
```

Build the compiler and runtime archive from the same revision. Imre finds the archive beside the compiler executable, or accepts an explicit path with `--runtime`. `--clang` selects the Clang driver. An empty argument (`--clang ''`) restores the default toolchain, including after a driver was set in `IMREFLAGS`. `--opt-level` selects 0 through 3 (default 3). Every input module, executable, runtime, explicit ThinLTO linker, and saved LLVM output must have a distinct file identity; symlinks and hard links cannot bypass the input overwrite check.

For differential testing, pass `--plain-native` to `imre build` or `imre run`
to skip optional Imre specializations. Both modes use the native runtime and
have separate object and executable cache entries. To test at LLVM level zero,
use `--plain-native --opt-level 0`. Using `--opt-level 0` alone leaves Imre
specialization enabled.

`--lto-linker PATH` enables optional cross-language ThinLTO and requires explicit `--runtime` and `--target TRIPLE`. Build that runtime with `RUSTFLAGS=-Clinker-plugin-lto` in a separate target directory, and select an LLVM linker that can read both the Rust and Clang bitcode. On Linux, use Clang 18 with the pinned Rust toolchain's bundled LLD. At optimization level 3, Imre raises LLVM's import and inlining budgets to 1,000 so runtime accessors can inline across the language boundary; this trades additional code size and link work for fewer runtime calls. Other optimization levels retain LLVM's normal budgets. `--target` also works without ThinLTO; it does not expand the supported runtime platforms.

On Apple Silicon, build the bitcode runtime with `--target aarch64-apple-darwin` so Cargo builds host tools normally. Pass the resulting `target/lto/aarch64-apple-darwin/release/libimre_runtime.a` to `--runtime`. Use the Mach-O linker `ld64.lld` from an LLVM release that reads both the Rust bitcode and your macOS SDK.

The following example builds the dependency planner on Linux.

```sh
RUSTFLAGS=-Clinker-plugin-lto cargo build -p imre-runtime --release --locked --target-dir target/lto
IMRE_TARGET="$(rustc -vV | sed -n 's/^host: //p')"
IMRE_LTO_LINKER="$(rustc --print sysroot)/lib/rustlib/$IMRE_TARGET/bin/gcc-ld/ld.lld"
target/release/imre build examples/dependency_planner/__main__.py \
  --module-root examples --clang clang-18 --target "$IMRE_TARGET" \
  --runtime target/lto/release/libimre_runtime.a --lto-linker "$IMRE_LTO_LINKER" \
  -o /tmp/dependency-planner-lto
```

All native test harnesses accept the same `--lto-linker` and `--target` options.

`imre build` and `imre run` use the system allocator by default. On Linux,
`--allocator jemalloc` selects the statically linked jemalloc heap for runtime
objects. `--allocator system` selects the platform heap explicitly. macOS and
`--sanitize` use the system heap. The compiler looks beside its executable
for `libimre_runtime.a` (system) or `libimre_runtime_jemalloc.a` (jemalloc).
An explicit `--runtime` selects the allocator through the archive itself.
For a Linux ThinLTO build with jemalloc, use `-p imre-runtime-jemalloc` in
the Cargo command above and pass `--runtime target/lto/release/libimre_runtime_jemalloc.a`.
Pass a system-allocator archive when supplying a custom runtime to `--sanitize`.

`--sanitize` marks generated functions for AddressSanitizer and links its runtime. On macOS, use `--clang` to select a Clang with a matching sanitizer runtime when you also instrument the Rust archive. To instrument Rust runtime code, build a separate sanitizer archive. The test suites accept `--sanitize --opt-levels 1` to exercise this configuration, including leak checks on normal exits.

The [test guide](../tests/README.md) lists the toolchain and commands for
comparing compiled programs with CPython.

### Which definitions get checked

| Command | Default | Override |
| --- | --- | --- |
| `imre build`, `imre run` | Definitions reachable from the entry point and module initialization | `--all-definitions` |
| `imre script.py`, `imre -c` | Reachable definitions | `IMREFLAGS=--all-definitions` unless isolated with `-I` |
| `imre check` (including `--watch`) | All definitions in loaded modules | `--reachable-only` |

In reachable-only mode, Imre folds `==` and `!=` comparisons of
`sys.implementation.name` with a string literal or `sys.version_info[0]`,
`[1]` or `[2]` with an integer literal. A version guard can select a
module binding when both branches assign the same name. A fixed module
binding like `convert = lambda x: x` supports direct calls with one
positional argument.

A module-level `try` can import one known native `math` export or a
target-provided `os` credential function with an `except ImportError`
fallback importing a different export under the same local name from
the same module. Both check modes resolve the provider and rule out
shadowing. An unknown primary export is insufficient evidence to take the
fallback. Additional statements, `else` and `finally` remain unsupported.

An unused helper may contain an unsupported call. If your program starts
calling the helper, the build fails at that call. Imports must resolve,
and each reachable call needs a native implementation. Decorators, default
arguments and class bodies can run code during import and are still checked.
Imre can skip an unread module value when it can verify that its initializer
has no observable effects. Examples include extending a constant tuple with
a literal tuple and constructing a `defaultdict` with `bool` and a literal dict.
Imre still checks that dictionary keys are hashable and that unused compiled
regexes are valid.

### Closed entry profiles

Use `--entry-profile FILE` to select particular branches in reachable
functions. The JSON file maps each qualified function name to the condition
and value it requires. Combining a profile with `--all-definitions` is an error.

```json
{"tools.report.run": {"mode": "Mode.markdown", "args.debug": "False"}}
```

A profile can select a named arm of a simple `match`, or exclude the true arm of a named Boolean condition. The executable evaluates the original test. Entering an excluded arm raises a `ValueError` with the required value. A missing function or unmatched selector is a build error.

### Context variables

`contextvars.ContextVar[T]` stores bindings by variable identity. The native
scheduler copies the current context when scheduling a task and restores it at
every resume; directly awaiting a cold coroutine shares the caller's context.
`ContextVar.get`, `set`, `reset`, token context managers, `copy_context`,
and `Context.run` support nested and exceptional execution.

Contexts support shallow copies, lookup, membership and size. Callback arguments
in `Context.run` currently need an exact positional signature. Thread startup,
explicit task `context=`, context iteration and mapping equality remain outside
the subset.

### Native asyncio subprocesses

Typed coroutines support `await`, `asyncio.TaskGroup`, `asyncio.gather` and `asyncio.Semaphore` for subprocess-backed work. A coroutine starts when it is awaited or scheduled. A callback with an `Awaitable[T]` return type must be an `async def` function. A synchronous function that creates a coroutine can be called directly. A task retains its result across awaits. Exceptions returned by `gather(..., return_exceptions=True)` retain their positions among the results. Standard output and standard error are drained concurrently. Ruff’s live ecosystem checker also exercises loop signal handlers, `functools.cache`, suspended generator context managers, and `TemporaryDirectory` cleanup on exception paths.
