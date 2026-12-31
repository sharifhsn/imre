# Real package compatibility

## Acceptance gates

The [Black repository benchmark](../benchmarks/black/README.md) adds
166 source files to the CLI checks below. It includes the CPython output
hashes, a separate native verification step and a paired timing protocol.

Use CPython 3.14.5, Clang 18 and a compiler and runtime built together.
Use the [Rust 1.101.0 pin and locked dependencies](iteration/rust-1.101.md).
The private feature baseline used an explicit Rust 1.100.1 override.
Keep that toolchain separate for historical comparisons.

```sh
CARGO_PROFILE_DEV_DEBUG=0 cargo +1.101.0 build --workspace --locked
python3.14 tests/real_cli.py --compiler target/debug/imre \
    --runtime target/debug/libimre_runtime.a --clang clang-18 tokenize
python3.14 tests/real_cli.py --compiler target/debug/imre \
    --runtime target/debug/libimre_runtime.a --clang clang-18 \
    --wheels /path/to/wheels click black
```

Repeat with `--plain-native` at level 0 and with `--opt-level 3`. A failed
build fails its gate. The runner proceeds to the next independent program.
Each case compares exit status, full stdout, full stderr and the resulting
bytes of the input file. Each process gets an empty working directory and a
fresh cache. A pinned reference exit status also guards against accepting
a broken environment.

The package run uses uv to resolve and install the seven SHA-256 checked
pure Python wheels offline. To populate an empty wheel directory use
a CPython 3.14 pip installation with the following command.

```sh
python3.14 -m pip download --only-binary=:all: --platform any --abi none \
    --dest /path/to/wheels black==26.12.0 click==8.5.1 mypy-extensions==1.2.0 \
    packaging==26.4 pathspec==1.1.1 platformdirs==4.16.0 pytokens==0.4.1
```

* **tokenize** runs the unedited standard library script. The runner checks
  both `token.py` and `tokenize.py` against their source digests. The first
  19 inputs reconstruct the lost historical coverage. Twelve more exercise
  encoding failures, indentation, exact tokens, f-strings and template strings.
* **Click** has no packaged `__main__.py`. Its distribution contains the
  upstream executable greeting example in the README. The runner extracts
  that exact block from wheel metadata. Nine inputs include prompt handling,
  repeated output, Unicode, aborts and invalid options.
* **Black** runs the wheel's original `black/__main__.py` and imports all
  dependencies from the same installation. Ten inputs exercise help,
  version, inline code, stdin, line length, checks, rewriting a file, syntax
  errors and a bad option.

## Source resolution

Use `--stdlib-dir DIRECTORY` with check, build or run to provide standard
library source files absent from the bundled implementation. The compiler
checks and lowers those sources with the rest of the program. File builds
continue to reject local substitutes for protected standard library modules.
The root and selected files participate in dependency tracking. Ordinary
third-party wheels use `--site-packages DIRECTORY` as before.

## Baseline on 2026-12-27

Private revision `9eaa466021fb17eb43e890bb218bd03923387c6b`, tree
`3d211404c9eb8078ac2c5bc850e280d1ebadb18e`, restored as 7,939 commits.
An independent full Git object check passed. Debian 13 x86-64, four CPU
quota, 16 GiB RAM, Rust and Cargo 1.100.1, Clang 18.1.8, CPython 3.14.5.
The locked debug workspace build used `CARGO_PROFILE_DEV_DEBUG=0`.

At that revision, file builds could only search extension roots. Without
an installed source provider, tokenize stopped at line 35 on `token`, and
Black stopped at `black/__init__.py:7` on `tokenize`. Installing the two
unmodified files in the launcher's `lib/imre3.14` directory and using its
site-packages resolved both imports. Standalone tokenize built from the
launcher's emitted LLVM and matched all 19 reconstructed and 12 extra
cases. The original 19 inputs were absent from this checkout and the
reference kit, so their exact replay remains unverified.

Both package entries then failed before native execution with the same
first diagnostic.

```text
click/types.py:593:1: Imre: a fixed class requires an explicit or generated __init__ method
```

The declaration is `_NumberParamTypeBase`. Its bare annotation for
`_number_class` does not assign a value. CPython supplies the conversion
class through concrete subclasses. All nine Click and ten Black CPython
references ran. Five small generic and ABC programs matched natively and
instantiating an abstract subclass raised the expected TypeError. The
compiler rejected invalid arity, repeated or unbound parameters, misplaced
defaults and user-defined subscription effects.

## Work order

1. Keep tokenize passing and make interpreter-independent file builds use
   the same checked standard library sources. Keep pinned entry points and
   record exact new blockers with their locations.
2. Support the real Click inheritance chains, descriptors, module effects
   and command construction. Check negative cases for every extension,
   especially constructor safety, definition-time effects and dispatch.
3. Execute the unchanged Click CLI, then a second upstream command with
   nested commands and typed arguments. Check registration, help, options,
   prompts, output and failure exits against CPython.
4. Execute Black with the real dependency graph. Validate file edits,
   idempotence, syntax errors, configuration discovery and multi-file
   behavior. Preserve all earlier gates.
5. Expand coverage using the existing package and application inventories.
   Rank unsupported constructs by real, reachable failures. Keep the
   [diagnostic report baseline](../benchmarks/diagnostic_report/README.md)
   as a correctness and performance checkpoint while the CLI work proceeds.
   Start optimization only after the three CLI gates pass. Measure
   repeated, paired workloads on identical inputs with independent output
   checks, separating startup, build cost, cache state and steady-state
   execution. Record host limits, versions, variability and peak memory.

## Evidence after adding file build support

* Direct builds matched all 31 tokenize cases in O0, plain native O0 and
  O3. Both installed package builds reproduced the line 593 failure. The
  eight native-only integration tests passed, including invalidation after
  an installed source changed and rejection of a local shadow.
* The initial unmodified checkout's Rust run stopped in the compiler
  library with 696 passing tests, four failures and one ignored test.
  Investigate integer Enum admission, formerly unsupported module tuples,
  terminating assignment right sides and guarded handler flow separately.

## Shared class and flow checks

The next two full package builds reached the same sequence of declarations.
A constructor-free abstract parent can pass a bare annotation down to its
subclasses. The compiler now retains a fieldless sibling alongside a
specialized primary base when the two share a single ancestry and no
cooperative override changes the target of a base call. The sibling's
class data keeps its original owner. Tests cover shared mutable defaults,
method selection, abstract properties and both parents in `isinstance`.

Constructor branches may now initialize declared fields when their
normally returning paths agree. Reads are checked at the point of use in
each arm. A missing `else` adds an unchanged path. A postponed reference
to an inert `TypedDict` no longer constructs a fixed instance layout.
An ordinary runtime reference or an effectful declaration still roots it.

After the class and handler changes, the real CLI runner produced 31/31
tokenize matches at O0. All 9 Click and 10 Black reference cases completed.
Both native builds stopped before execution with the following diagnostic.

```text
click/_compat.py:59:32: Imre: the base must be a known fixed-layout class
```

The base is `io.TextIOWrapper`. The graph contains both a constructor in
`_make_text_stream` and an `isinstance` test in `_is_jupyter_kernel_output`.
The implementation must preserve the underlying binary stream and the
subclass's ownership and forwarding behavior.

The four original failing Rust cases passed in a focused rerun. Nominal
integer Enum aliases and transitive tuple concatenation execute natively.
The invalid cases now exercise mixed Enum payloads and addition to an
integer. A protected assignment whose right side cannot return leaves
the first real store free to choose a layout. A possibly falling handler
requires a runtime unbound-local check. The new protected-store differential
matched CPython at O0 and O3, including the exception messages.

## Native text stream foundation

At `55a613946`, `cargo +1.100.1 test --workspace --locked --offline
--no-fail-fast` passed 1,254 tests with one ignored. The class differential
suite passed 230 checks at O0 and O3, including 139 rejections.

Concrete `io.TextIOWrapper` now owns a reference to a sealed binary file
or `BytesIO`. The text decoder and pending writes are separate from the
underlying cursor. Closing the text layer closes the shared buffer, while
detaching flushes and returns it. A widened `typing.TextIO` value retains
the concrete stream identity for instance tests.

Four new file programs matched CPython at O0 and O3 and in O0 AddressSanitizer
runs with leak detection. Cases cover file contents, ownership on scope exit,
read-ahead, partial UTF-8 and CRLF boundaries, invalid input followed by a
second read, keyword ordering, all newline modes, encoding errors and
detaching. The workspace also passed a locked offline check with the
repository Rust 1.98.1 pin. This step covers direct wrapper calls. The
package gates still require subclass initialization and delegated methods.

## Native stream subclasses and forwarding

A direct subclass of `io.TextIOWrapper` can initialize the binary stream
through `super().__init__` and forward a closed set of named options. A
detach-only finalizer releases the text layer while preserving the shared
binary buffer. Other finalizers, arbitrary dynamic attribute lookup, and
escaping keyword dictionaries remain unsupported. A pure
`return getattr(self.field, name)` can forward statically resolved native
stream operations. Raw binary input opened with `buffering=0` preserves the
shared cursor without reading ahead.

Seven stream programs matched CPython 3.14.5 at O0 and O3, including file
contents and alias behavior. The seven O0 AddressSanitizer runs passed
with leak detection disabled. LeakSanitizer could not initialize under
tracing in this runner. All 17 focused invalid programs were rejected.

At O0, `tests/real_cli.py` still matched all 31 tokenize cases. All 9
Click and 10 Black CPython references completed. Both unchanged native
builds advanced to the same first diagnostic before execution.

```text
click/exceptions.py:333:5: Imre: an inherited field cannot be redeclared
```

`NoArgsIsHelpError` annotates `ctx` as `Context` after `UsageError`
declares it as `Context | None`. A child annotation must leave parent
aliases and the shared optional storage valid.

## Shared fields, lazy streams and constructor branches

At `b0b70105c` the file and argument suite passed 250 checks at O0 and
O3. A bare child declaration of the same optional payload now keeps the
parent's slot. Clearing the field through a parent alias remains visible
through the child.

Missing stream members can resolve through a checked zero-argument
instance method. Its body runs once per lookup, before the arguments of
the requested method. An exception skips argument evaluation. Inferred
direct stream fields retain their native owner. An augmented assignment
waits for the field's existing type. A conditional constructor can unpack
several declared fields in one branch and write each separately in
another. The right side may only observe initialized fields.

The alias, nested constructor, direct delegation and lazy delegation
programs matched CPython 3.14.5 at O0 and O3. The focused checks rejected
three incompatible slot declarations, thirteen unsafe constructor branches
and eight invalid delegations. The unchanged O0 gate matched 31 tokenize
cases. All 19 package references ran. Both native package builds reached

```text
click/_utils.py:7:1: Imre: pickle reducers are unsupported on native classes
```

The declaration uses `enum.Enum` with distinct `object()` values, identity
copy hooks and a qualified name representation. Preserve the identity of
each canonical payload and reject effectful overrides.

## Enum sentinels and conditional defaults

The native enum layout now supports distinct `object()` members with a
canonical payload for each member. Identity copy hooks and the qualified
name representation must match the checked bodies. The recognized
`__reduce_ex__` declaration is inert until called. Pickle calls remain
unsupported. A literal enum annotation must name an actual member.

The constructor checks now distinguish an override of an initialized
field from its first write. They admit bounded forms of population loops
over initialized owners and conditionally executed local imports. An
escape of a partially initialized receiver is still rejected.

The object enum, conditional import, loop population and override fixtures
matched CPython 3.14.5 at O0 and O3. The Rust workspace ran in batches
because the temporary build volume cannot hold every test executable at
once. Of 1,255 tests, 1,252 passed initially and one was ignored. Two
tests needed example sources that were missing locally. Both passed on
the same binary with those sources restored from the private checkpoint.

The optional `click-sentinel` probe runs against the unchanged wheel file
`click/_utils.py` in isolation. It matched CPython at O0 and O3. The
all-definitions check still diagnoses the reducer's parameter name
(`protocol` versus `proto` in the type stub). The CLI gate uses normal
reachable builds. At O0 tokenize matched 31/31 and all 19 Click and Black
CPython reference cases ran. The native builds stopped before execution.

```text
click/core.py:324:10: Imre: unsupported type annotation
mypy_extensions.py:55:22: Imre: the base must be a known fixed-layout class
```

Next, retain checked native owners in `Context.obj`, preserve the identity
of writable mappings, and check the definition-time effects of the
metaclasses and identity decorators used by Black's dependencies.

## Native field owners and exact callbacks

A tagged `Any` slot accepts only values for which the native runtime already
has an owner. It uses one representation of `None`, including in an
`Optional[Any]` annotation. A writable `MutableMapping` uses an invariant
dictionary layout so that changes remain visible through aliases.

An exact synchronous callback can occupy a field, an optional field or a
list. A whole-program check rejects signatures with a captured receiver,
wrapper or open target. This is conservative when a different use of the
same signature binds a receiver. A load retains the original target before
arguments execute. The fixture replaces the callback inside an argument,
then calls the new target separately.

A top-level decorator may return its one parameter directly. A variadic
factory may return an exact unary identity lambda. Both the lexical binding
and the arguments have to be safe at the point of application. Defaults
and decorators with observable work still require full checking.

The native terminal query reads positive integer overrides independently,
queries the original stdout when needed and falls back dimension by
dimension. CPython 3.14.5 and Imre matched on redirected stdout and four
pseudo-terminal settings, including a zero width and a zero height.

The three new differential programs passed at O0 and O3 and under O0
AddressSanitizer with leak detection off. The complete callable suite
passed 165 checks including 51 rejections. A first run timed out while
Rust was rebuilding. The same binary passed the isolated record sort
at both levels and then the complete suite with its original timeout.
Both focused Rust decorator tests passed. The next reachable checks stop at
`click/core.py:1024:15` on `Callable[..., Any]` and
`mypy_extensions.py:55:22` on the custom metaclass.

## Declaration-only imports and module lookups

The dependency probe `mypy-decorators` imports the installed
`mypy_extensions` 1.2.0 module unchanged. Its class and function exercise
`trait` and `mypyc_attr`. Both decorators keep the original object. Import
also creates classes that this caller never reads. The reachable build
can omit a group of such declarations only after checking the factory
body, its arguments and every associated initialization step. An
observable use of any product, factory or class metadata keeps the group
live. General metaclasses and annotation reflection remain unsupported.

A from-import can ask a module for `__path__`. An ordinary observable
hook still runs. For a hook delegating to an exact globals lookup the
compiler may establish a missing key and a side-effect-free
`AttributeError` branch. A changed key, namespace, exception or message
can invalidate that proof.

Run `python3.14 -IB tests/declaration_imports.py --compiler "$IMRE_BIN"
--runtime "$IMRE_RT" --clang "$CLANG"` to compare the three supported
imports at O0 and O3. The test also checks CPython's behavior on 21
variants where omitting the declarations or the hook would be unsafe or
outside the supported subset. All six native runs matched and all 21
variants were rejected. The wheel decorator probe matched at O0 and O3.

The full O0 gate matched tokenize 31/31 and both dependency probes 1/1.
CPython ran all nine Click and ten Black cases. Click's first native
build failure was `click/core.py:1024:15` on the callback's omitted
signature. Black advanced to `pathspec/gitignore.py:49:21` on an imported
generic parent. Neither entry point produced a native executable.

## Unbound functions, flag messages and imported generics

The compiler stores a plain native function behind `Callable[..., Any]`
without guessing a parameter list. Recovering an exact call requires a
single matching signature among all such stored sources. A direct
untyped call, a captured receiver or a mismatched projection is rejected.
The check is conservative across unrelated storage sites. A `bool | str`
slot preserves the distinction between flags and text, including empty
text and `False`. The callable suite passed 171 checks with 55 rejections.
The union suite passed 58 checks with 32 rejections. Both new programs
matched CPython at O0 and O3 and passed O0 AddressSanitizer with leak
detection off.

An imported generic application now resolves each root and parameter in
its own declaring module. Eager imports require a unique reaching
binding. Type variables are compared by declaration identity so aliases
cannot turn one type variable into two. Ordinary class arguments require
a checked chain of unmodified single inheritance and no generic hooks.
The expanded `tests/declaration_imports.py` passed 12 native comparisons
and 32 rejections, including intermediate parents and duplicate aliases.
The earlier generic sibling and class container programs still matched
at O0 and O3.

In a fresh O0 build tokenize matched 31/31 and each dependency probe
matched 1/1. All 19 Click and Black reference cases ran under CPython.
The first native failures were `click/core.py:2317:14` for a value or
callable default and `pathspec/pathspec.py:117:2` for `__add__`. Native
execution of either complete entry point remains open.

## Optional providers and string sequences

A value annotated with `Any | Callable[[], Any] | None` can store either
native data or a synchronous provider of the exact signature. The
`callable` guard projects the function arm before invocation. Boxed
`None` and a literal `None` have the same absent representation. A stale
guard, a receiver cycle or a different signature still fails checking.

A nested `Sequence[str]` annotation preserves a list or tuple owner. A
union with `str` keeps the single string distinct. The test checks the
empty tuple, negative indexing and changes through the original list.
Both new programs matched at O0 and O3 and passed O0 AddressSanitizer
with leak detection off. The union suite passed 69 checks including 39
rejections. An early link overlapped the runtime rebuild and lacked the
new symbol. The finished runtime exported it and the repeat links passed.

A class imported solely for type checking has no executable layout.
In a reachable build an optional callback with such a signature can use
only its absent arm. Every assignment is then checked against `None`.
The executable cannot receive a live function through that slot. The
three nullable spellings were checked with a provider whose import would
print a message. All-definition checks retain the missing-layout error.
The import suite passed 18 native comparisons and 35 rejection cases.

The fresh O0 gate matched tokenize 31/31 and both dependency probes.
CPython ran all nine Click and ten Black cases. The native builds still
stopped at `click/core.py:2359:20` for `ParamType[Any]` and
`pathspec/pathspec.py:117:2` for `__add__`. No native CLI cases ran.

## Generic storage, descriptor overloads and typed protocols

A parameterized field with only erased Any arguments keeps its nominal
class layout. The generic declaration, required arity and unique parameter
binding must still be known. Unbounded type variables use checked native
data. A float bound retains tagged integers as well as floats, including
integers beyond binary64 precision. Constructor arguments and later
stores must satisfy the selected layout. Adjacent overload declarations
can be discarded only when their inert descriptor kind agrees with the
implementation and the overload registry cannot be observed.

Typed length methods now support len and truth checks with the Python
integer size and sign checks. An explicit bool method still takes priority.
Addition, in-place addition and direct equality can call compiled methods
on fixed layouts. Reflected dispatch and nested comparisons requiring
unavailable equality implementations are still rejected.

Six programs matched CPython at O0 and O3 and passed O0 AddressSanitizer
with leak detection off. The class suite passed 310 checks including 193
rejections before a reachability correction. The locked Rust batches had
1,253 passes, two failures and one ignored test. The failures exposed
over-retention of an untyped length method on a class needed only during
initialization and an obsolete expectation that a pure identity decorator
must fail. The revised test also checks an effectful decorator. All 45
reachability tests passed on rerun after the correction.

When changing source roots under one Cargo target directory, verify the
compiler build in the log. A copied tree with older timestamps reused a
newer executable here. The following results use a forced compiler and
runtime rebuild with a distinct executable. The fresh O0 gate matched
tokenize 31/31 and both dependency probes. CPython ran the nine Click
and ten Black reference cases. Native compilation stopped at
`click/types.py:1127:25` on `type[_PathT_co]` and
`pathspec/pathspec.py:484:2` on the deprecated `match_tree` descriptor.
Neither CLI executed natively.

## Class objects, read-only sequences and IO

A validated type parameter with a default can supply a nominal class
object to an optional field. An identity test on that field does not
construct the class. Record sequences retain either their list or tuple
owner and require a single common element layout. Constructor-time
static factories must keep their descriptor kind on every overriding
layout. The standard override marker is inert for the supported descriptor
shapes. A literal warning decorator on an unused function is safe to
skip only when none of its arguments, defaults or metadata are observed.
Calling the wrapper still requires native warning behavior.

`IO[Any]` preserves the concrete stream in a tagged text or binary
owner. Zero-argument reads return text or bytes, and close, flush, file
descriptor and capability queries dispatch to that owner. File and
memory tests caught an incorrect writable and seekable result on
StringIO. The runtime now distinguishes these capabilities, including
the error after close. Sized text reads and arbitrary IO implementations
remain separate work.

The locked offline Rust batches passed 1,255 tests with one ignored.
The CPython 3.14.5 comparisons passed 266 file and argument checks,
331 class checks including 210 rejections, and 75 union checks including
43 rejections. Imports passed 20 native comparisons and 45 rejections.
Five focused programs also passed O0 AddressSanitizer with leak
detection disabled. Plain-native O0 and O3 matched all 31 tokenize
cases and both dependency probes. With the pinned packages, the O3
build reached a cyclic ownership diagnostic at `click/core.py:213:1`
and the deprecated `match` method at `pathspec/pattern.py:55:2`.
CPython ran the nine Click and ten Black reference cases. Neither full
native CLI ran at this checkpoint.

## Recursive records and unobserved declarations

The first cycle report pointed at Context because it reached a cycle.
The diagnostic now walks the retaining path and identifies the fields
that participate. Click required two distinct lifetime proofs.

* A concrete leaf record with no bases can initialize an optional
  parent from an existing constructor parameter in its first store.
  Subsequent assignments and explicit reinitialization are rejected.
* A leaf may own children through a fresh list comprehension assigned
  on entry. Its elements can include earlier instances of the owner.
  Check every compatible layout for an additional retaining path back
  to the owner. Reads are limited to iteration, indexing and verified
  builtin consumers. Capturing the sequence, mutating it and retrieving
  it by reflection or pattern matching remain unsupported.

The independent 12,000-node chain and shared-child examples matched
CPython at O0 and O3 and passed O0 AddressSanitizer with leak detection
disabled. The class suite passed 359 checks including 234 rejections.

An unused child of an ordinary local class need not inherit its parent's
initialization effects. The parent still executes. Subclass hooks,
effects in defaults or bodies and actual references keep declarations
live. Validated type parameter bounds and unobserved adjacent overload
dummies no longer request instance layouts by themselves. The import
suite passed 24 native comparisons and 59 rejections. In particular,
observing the overload registry still requires real registration.

The complete O0 gate matched tokenize 31/31 and both dependency probes.
The unchanged Click example reached its outer decorator at
`hello.py:3:1`. Black stopped at `pathspec/pattern.py:55:2`.
Only CPython ran the nine Click and ten Black cases. Next, test actual
source decorator factories and calls through an explicitly selected
receiver, including changed return values and import-time effects.

## Source decorators and returned callbacks

A plain, resolved source decorator may now replace a top-level function.
Evaluate factory expressions in source order and apply the results in
reverse order. Only publish the last value, including through from-imports.
Keep the original signature for the native function passed to the first
application. Defaults must be inert. Initializer checks still visit the
calls and reject reads of values that are unavailable at decoration time.

Returned adapters retain stable primitive and callback bindings in an
owned tuple. Rebinding, mutation and nonlocal writes remain unsupported.
The stable closure and source decorator examples matched CPython at O0
and O3 and passed AddressSanitizer at O0 with leak detection off. The
callable suite passed 178 checks including 58 rejections. Declaration
imports passed 28 native comparisons and 64 rejections.

The O0 gate matched tokenize 31/31 and both dependency probes. The real
Click build reached `click/core.py:124:35` at the parameter V of
`Iterable[V]`. Black reached the deprecated method at
`pathspec/pattern.py:55:2`. All 19 package CLI reference cases ran on
CPython only. Prove the actual receiver before requiring an unrelated
method that happens to have the same spelling.

## Receiver selection in reachable builds

An ordinary method wrapped by the recognized literal deprecation marker
can share a name with a method on an unrelated record. Defer its body
until a class, instance, protocol or attribute lookup selects it. Keep
the wrapper unsupported when observed, including through inheritance,
super, a bound attribute or reflective lookup. The import suite passed
30 native comparisons and 73 rejection cases, including each of those
accesses and a positive case that calls the unrelated method.

The O3 gate matched tokenize 31/31 and the two dependency probes.
Black progressed to the slotted subclass at `pathspec/pattern.py:90:1`.
Click still stopped at `click/core.py:124:35`. CPython completed all
nine Click and ten Black cases. Neither native CLI executable was built.

## Slotted records, constructor branches and shared base views

A slotted child extends its parent's prefix using a literal tuple of its
own fields. The empty extension keeps the prefix. A manually slotted
root dataclass can use a generated initializer when its slots match the
declared fields and have no conflicting defaults. Reject duplicate
descriptors, generated slots on top of explicit ones and incompatible
overrides. Calls that print a closed slotted dataclass alongside other
values retain the record until every argument has run.

An annotated local in a constructor now undergoes the same escape and
field checks as a simple assignment. The explicit spelling
`super(Owner, self).__init__` requires the lexical class, original
receiver and builtin super. Constructor branches may assert on ready
values and invoke an exact class factory. Check the bound descriptor and
arity again on each override. A fresh list containing several record
classes uses a unique most-specific shared view while retaining the
concrete descriptors. Existing mutable lists stay invariant.

Four examples covering inherited slots, explicit super, class factories
and manually slotted dataclasses matched CPython at O0 and O3 and passed
O0 AddressSanitizer with leak detection disabled. The class suite passed
411 checks including 278 rejections. The offline locked Rust workspace
passed 1,255 tests with one ignored, including the example and doc runs.
The O3 gate matched tokenize 31/31 and both dependency probes. The nine
Click and ten Black references ran on CPython. Native Click stopped at
`click/core.py:124:35` on the generic iterable. Native Black reached
`pathspec/_backends/hyperscan/pathspec.py:234:2` at a private method.
That source module imports an optional dependency inside a try block.
Its presence in the graph does not establish that a backend is usable.

## Inference for function type variables

Top-level ordinary functions can use an earlier, stable unbounded
TypeVar in an input and reuse it in other inputs and the return. The
existing argument and body solver supplies a concrete signature. Project
each declared list, homogeneous tuple, iterable or iterator layer from
the solved type and check that every occurrence of the variable agrees.
Independent functions have independent evidence. Unresolved, rebound
and return-only variables cannot establish a layout.

The function example matched CPython at O0 and O3 and passed O0
AddressSanitizer with leak detection off. The callable suite passed 193
checks including 71 rejections. The plain-native O0 gate matched tokenize
31/31 and both dependency probes. The unchanged Click example passed
the generic signature and stopped at `click/core.py:128:1` on
`@contextmanager`. Its batch operation still requires a separate test
of the body. Black stopped at the private method in
`pathspec/_backends/hyperscan/pathspec.py:234:2`. Only CPython ran
the nine Click and ten Black CLI cases.

## Repeated iterators and the Click batch probe

`iter` on a supported native sequence creates a cursor. Calling it on a
cursor preserves position and identity. In `zip(*repeat(cursor, n))` the
inputs share that position. Pull one complete row at a time. A short
last row consumes the remaining elements, with the exact shorter-input
error for strict zip. A nonpositive count leaves the cursor untouched.
The ordinary batched adapter continues to yield a final incomplete row
unless strict mode is requested. Repeating a container instead of a
cursor would require independent iterators and remains unsupported.

The iterator suite passed 202 checks including 92 rejections. The shared
cursor example and Click's exact batch helper matched CPython at O0 and
O3 and passed O0 AddressSanitizer with leak detection off. In the real
CLI driver, use `click-batch-body` for the original definition plus
its imports and type variable extracted from the verified wheel. Its
CPython reference always imports `click.core` through the package.
The separate `click-batch` case requires that complete native import.

The isolated case matched in standard O0, plain-native O0 and O3 modes.
The plain-native and O3 runs also matched tokenize 31/31 and both earlier
dependency probes. In the O3 gate the full batch import and Click CLI
stopped at `click/core.py:128:1` on a context manager. Black reached
`pathspec/_backends/hyperscan/pathspec.py:234:2`. No package CLI native
cases ran. The Click and Black reference programs completed all 19.

## Context managers in module functions and methods

The checked frame path now admits direct synchronous contextmanager
factories with one bare yield on each successful path. The generator can
annotate a None yield with Iterator or Generator. Handler bodies must
propagate or replace the exception, and cleanup cannot leave by return
or a loop transfer. The receiver and arguments survive from the factory
call to entry. Reusing a manager gives the CPython 3.14.5 AttributeError.
Escaping factory values, yielding data and suppression remain unsupported.

The callable suite passed 207 checks including 83 rejections. The new
program matched CPython at O0 and O3 for multi-manager unwinding, setup
failure, early return, exception replacement and identity, delayed entry
and reuse. AddressSanitizer passed with leak detection off. Twelve new
negative frames were rejected.

At O3 the native tokenize gate matched all 31 comparisons. The isolated
batch, sentinel and decorator probes also matched. The full batch import
and Click CLI progressed to the Sequence.index call at
`click/core.py:165:26`. Black stopped at the private callback in
`pathspec/_backends/hyperscan/pathspec.py:234:2`. All 19 package CLI
reference cases completed. Both native CLI builds still fail before
execution.

## Sequence lookup and class selectors

Read-only Sequence arguments can flow to sorted and a single-argument
list index lookup. The latter currently requires list-backed storage.
Record searches use identity only after checking all concrete layouts
and their ancestors for inherited, generated or custom equality. The
needle runs once before the search length is read. Missing values keep
the original list exception text. Tuple input to index, extended bounds
and user-defined comparisons remain outside this path.

A class object, a variable tuple of class objects and one record family
can share a nullable tagged union. A class handle retains its own
representation inside containers. A runtime descriptor separates tuples
and records sharing the same ownership tag. Tests cover either order of
the arms, empty tuples, subclass truth methods, exact instance tests,
None propagation, nested display, and class identity after projection.

The complete finite union suite passed 86 checks including 52 rejections.
The sequence and selector programs matched CPython at O0 and O3 and
passed AddressSanitizer with leak detection off. Nine negative sequence
programs rejected unsupported calls and comparison behavior.

The O3 gate matched tokenize 31/31 and all three isolated probes. Both
the full Click batch import and the CLI reached the PathLike argument
in `click/_compat.py:362:17`. Black reached the private method in
`pathspec/_backends/hyperscan/pathspec.py:234:2`. All 19 CLI references
ran. Both native builds failed before execution. A separate local sort
probe also exposed an int assigned to a float-annotated priority, so
the sequence checks alone do not establish parameter ordering parity.

## Class-private callbacks and named factory arguments

A private method binds its canonical class key before inheritance. Its
body resolves private attributes in the defining class. The original
private override rejection is now a positive CPython comparison, also
checked under reachable-only compilation. Bare private lookups, duplicate
spellings, private abstract declarations and slot collisions stay closed.
A contextmanager method annotated as Iterator now uses the same frame
checks as a module factory before the ordinary iterator transformation.

The private method build passed 434 class checks including 293 rejections.
The three new programs passed O0, O3 and AddressSanitizer with leaks off.
Black then reached the constructor branch at
`pathspec/_backends/hyperscan/pathspec.py:71:3`.

The next build permits named inputs to a checked static or class factory.
The argument binder still checks each concrete target. No argument may
expose an incomplete receiver or read a field before its first store.
The mixed keyword program matched CPython at O0 and O3 and passed the
same sanitizer check. All existing constructor factory rejections and
six additional keyword rejections passed on this build.

Both O3 gates matched tokenize 31/31 and the three isolated probes.
Click and its full batch import stopped at `click/_compat.py:362:17`.
The latest Black build reached the changed inherited tuple declaration
at `pathspec/_backends/hyperscan/gitignore.py:48:2`. Investigate the
proven missing optional dependency and its raising constructor before
changing layout rules. All 19 package CLI reference cases ran. Neither
native CLI build succeeded.

## Path-like file arguments

Resolve os.PathLike through the import graph, including the concrete
text and byte protocols. Keep the receiver until a path operation needs
its value. A text protocol can admit a native Path and an unambiguous
record implementing __fspath__. The byte protocol needs a matching
record. Multiple candidate records and incompatible or overridable
implementations stay closed. A descriptor may be a separate integer
arm alongside text, Path and a concrete path record.

All 103 finite union checks passed including 63 rejections. The three
new programs matched CPython at O0 and O3 and passed AddressSanitizer
with leaks off. O3 matched tokenize 31/31, Click's sentinel, the mypy
decorators and the isolated batch body. The full batch import and Click
now reach `click/parser.py:63:18` at the conversion to deque. Black
still stops at `pathspec/_backends/hyperscan/gitignore.py:48:2`.
All 19 package CLI references ran. No native CLI executed.

## Local copies of sequence arguments

A direct function-suite assignment can consume an incoming Sequence
once with an unshadowed collections.deque constructor. Validate prior
reads and keep the original storage through evaluation. Subsequent
operations use an independent deque with the same element type.
Branch-local conversions, changes before copying, captured inputs and
shadowed constructors remain outside this rule.

The finite union suite passed 117 checks including 75 rejections. The
new case matched CPython at O0 and O3 and passed AddressSanitizer with
leaks off. O0 matched tokenize 31/31 and the three isolated components.
Both the full batch import and Click now stop at the nested return type
of _unpack_args at `click/parser.py:53:32`. Black still rejects the
inherited field at `pathspec/_backends/hyperscan/gitignore.py:48:2`.
All 19 package CLI references ran. Neither native CLI built.

## Grouped text and enum values

The finite union solver can carry text, one nominal enum, and groups
whose elements use exactly that pair. Tuple views can widen an existing
tag set or expose raw text with tag zero. Mutable list layouts stay
invariant. An untagged enum cannot pass as a tagged tuple element.
An unrelated local function no longer blocks a safe direct conversion.
In a single top-level branch, an empty replacement consumed only through
list() may use a fresh empty owner. Captures and observable deque uses
are excluded.

All 138 finite union checks passed including 92 rejections. The two new
programs matched CPython at O0 and O3 and passed AddressSanitizer with
leaks off. The O3 gate matched tokenize 31/31 and the three earlier
components. Add `click-unpack click-unpack-body` to the gate to compare
twelve argument layouts per probe against the normal click.parser import.
The latter extracts the unmodified _unpack_args body from the pinned
wheel and imports its unmodified _utils locally. It currently stops at
the reversed slice assignment. The full import, batch and Click all
reach `click/termui.py:128:36` at the generic result V | str. Black
still rejects the field at `pathspec/_backends/hyperscan/gitignore.py:48:2`.
All 19 CLI reference cases and both sets of 12 parser references ran.
Neither native CLI built.

## List slice assignment and native argument unpacking

A list source is rooted before target and bound evaluation. A reverse
iterator captures its starting offset then reads the current contents
at consumption. The native runtime acquires a shallow snapshot before
mutating the target. Extended slices check cardinality first. Unit-step
empty slices retain their insertion position. Owners displaced by the
store are released outside the borrow. This supports exact same-layout
lists and their direct reversed() iterators. Arbitrary iterables still
need a checked acquisition path. tuple(deque) uses the existing live
deque cursor.

The unpacking suite passed 105 checks including 49 rejections at O0 and
O3. Its new matrix compares 3,969 combinations of starts, stops, steps
and replacement lengths. The other programs test side effects in bounds,
self-assignment, growth and shrink of the RHS, nested object identity,
large integers and independent deque snapshots. All four also passed
AddressSanitizer with leak detection disabled.

The pinned Click _unpack_args body matched normal CPython click.parser
12/12 at O0, O3, plain-native O0 and an AddressSanitizer build. The O3
gate retained tokenize 31/31 and all three prior component matches. The
full parser and batch imports and the actual Click CLI still stop at
`click/termui.py:128:36`. Black still rejects the tuple declaration at
`pathspec/_backends/hyperscan/gitignore.py:48:2`. The CLI references
ran all 19 cases. No native Click or Black CLI execution yet.

## Generic results with a scalar alternative

A bound TypeVar can be joined with an unshadowed scalar or None in a
function result. Check the solved return against the input binding,
the alternative and their supported join. A scalar-only return still
requires every input agreement and container projection to hold.
The two-arm union and typing.Union forms accept either order.

The callable suite passed 221 checks including 95 rejections. The new
program matched CPython at O0 and O3 and passed AddressSanitizer with
leak checks off. The O0 gate matched tokenize 31/31, the isolated parser
12/12 and the three earlier components. The two full Click component
imports and the actual CLI now reach `click/termui.py:170:14` at the
None-defaulted generic argument to prompt. Black still stops at
`pathspec/_backends/hyperscan/gitignore.py:48:2`. All 19 CLI references
ran. Neither native CLI built.

## Nullable generic inputs and direct callbacks

Allow closed generic arguments with a None default, including a synchronous
callback with exact positional scalar parameters and a generic result. A
missing argument does not bind the type variable. A present operand and
the actual body result must agree with the other input evidence. Revisit
initializers blocked before the last return was inferred. For a direct call,
retain its known function arguments when checking publication order. Apply
the binder's permutation, drop evidence for overwritten formals and check
each distinct set of targets. An unknown target retains the full check.

The callable suite passed 244 checks including 114 rejections. Both new
programs also passed O0 AddressSanitizer with leak checks off. CPython
raised NameError in all seven early-access probes. The preceding slice
checkpoint's full locked Rust batches finished with 1,255 passes, no
failures and one ignored test. This O3 run matched tokenize 31/31,
isolated argument unpacking 12/12 and all three smaller components.
Click and both full Click imports stop at `click/termui.py:173:11`
on the parameterized class alternative. Black still stops at the
inherited field in `pathspec/_backends/hyperscan/gitignore.py:48:2`.
All 19 CLI references ran. Neither full CLI built.

## Closed generic class inputs and guarded globals

Project a variable from the original direct parent application of a
checked subclass. Require a matching nominal parent, arity and every
fixed scalar argument. A class object uses the normal checked record
constructor. The class and instance alternatives can share a variable.
A leading None guard on an omitted generic callable can supply a
provisional early return for discovery. A later concrete caller invalidates
it and the normal checker still checks the whole function.

Narrow an immutable module slot within a branch or conditional expression
guarded by an exact None test. Mutable loads, other slots, shadowed locals
and fresh calls cannot use this proof. All nine invalid guard programs
raised AttributeError on CPython and were rejected before native execution.

The callable suite passed 271 checks including 137 rejections. The three
new or extended inputs also passed O0 AddressSanitizer without leak
checks. Plain-native O0 matched tokenize 31/31, isolated unpacking 12/12
and three smaller components. The full Click imports and greeting now
reach `click/termui.py:616:29` at the integer, RGB tuple and string
annotation. Black remains at the incompatible inherited field in
`pathspec/_backends/hyperscan/gitignore.py:48:2`. All 19 CLI references
ran. Neither full CLI built.

## Finite numeric and tuple choices in string formatting

Keep the exact tag of a value declared as an integer, a string or a
single fixed tuple of integers. Support checking a narrowed subset
without guessing that a boolean has the same representation. Named
fields resolve in template order and only when used. A live exception
local exposes its short class name through `type(exc).__name__` without
converting the exception to text. Existing qualified names in exception
reports are unchanged. Custom exception `__str__` methods remain
unsupported.

The finite union driver passed 158 checks including 104 rejections.
The four new programs also passed O0 AddressSanitizer with leak checking
disabled. The isolated color driver compares Click's unedited palette
and `_interpret_color` source to importing the full package on CPython.
All 12 cases matched at O0, O3, plain-native O0 and O0 AddressSanitizer.
This includes exceptions for invalid values within the declared layouts.
Unannotated alternative inputs such as boolean channels remain outside
this gate.

O3 matched tokenize 31/31, isolated unpacking 12/12 and the three smaller
components. The full color, unpacking and batch imports stopped at
`click/core.py:560:19` on `type[BaseException]`. The greeting stopped at
`click/decorators.py:169:17` on `_AnyCallable`. Black still stopped at
`pathspec/_backends/hyperscan/gitignore.py:48:2`. All 19 package CLI
references ran. Neither package CLI ran natively.

Locked offline Rust workspace tests in batches passed 1,256 with one
ignored and no failures. The full package probes remain separate from
the isolated component passes.

## Layout after an absent dependency

A reachable-only import snapshot can prove an initializer's first guard
must raise a saved ModuleNotFoundError. Keep its test, any proven
assertion, and the raise in the ordinary method. A tuple diagnostic of
plain fallback loads is lazy. The unreachable stores that follow no
longer force a slot on subclasses. Keep layout checks when a binding can
change, a parameter shadows the import, a method is a generator or the
branch can continue. The current loader still rejects the present
optional backend in a try block.

The import suite passed 38 native comparisons and 81 expected
rejections. New comparisons checked both None operand orders, a saved
error imported from another module, constructor argument effects and
exception identity. The plain-native O0 run matched tokenize 31/31,
isolated unpacking and color 12/12 each, and three smaller components.
All 19 package CLI references ran. The full native builds remain blocked.
Click still reaches the callable alias at `click/decorators.py:169:17`.
Black passed the incompatible Hyperscan field and reached
`pathspec/util.py:710:19` on the generic CheckResult dataclass.

## Generic slotted dataclasses and earlier path aliases

A checked dataclass decorator stays on its definition when the Generic
marker is removed. Follow an earlier eager alias in a TypeVar declaration
only after checking its arguments and scope. Reuse the annotation checker
for storage. The text path bound keeps the original string or Path through
construction, equality and repr. Convert that closed pair to text for
str and positional print, including an explicit end. Arbitrary path-like
records do not take this display route.

The new path-bound record matched CPython at O0 and O3 and passed O0
AddressSanitizer with leak checks disabled. All 12 invalid shapes or
arguments were rejected. The complete class driver passed 456 checks,
including 311 rejections. The O3 package run matched tokenize 31/31,
isolated color and unpacking 12/12 each, and three smaller components.
All 19 CLI references ran. Imre still rejects Click's callable argument
in `click/decorators.py:169:17`. Black advanced to the deprecated
forwarding initializer in `pathspec/patterns/gitwildmatch.py:27:2`.
Both a direct import of CheckResult and a GitIgnoreSpec matching probe
reached the same failure. No full native CLI run succeeded.

## Deprecated forwarding methods

Recognize a literal warning decorator on a constructor or classmethod
that forwards both original packs to the same single-parent method.
The checked parent signature retains its exact receiver and field
contract. Evaluate source arguments before consulting the warning
filter. Only a displayed warning consults the source cache. An error
filter raises before the parent body. Unsupported descriptor values and
constructor callbacks are rejected. In reachable-only mode an inherited
initializer with no new storage can reuse its slotted parent layout.
Dictionary access and unknown attributes are still unsupported.

The complete import driver passed 50 native comparisons and 92 expected
rejections. The 12 new native comparisons include repeated calls, inherited
warnings, an initializer classmethod hook and an argument that raises.
They check the complete warning lines, including source and pathname.
Three more isolated probes matched CPython at O0 under AddressSanitizer
without leak checking.

O0 matched tokenize 31/31, isolated unpacking and color 12/12 each,
and the three smaller components. All 19 CLI references ran. Click still
fails on the callable alias and Black now reaches a list of dataclass
slots at `pathspec/_backends/hyperscan/_base.py:41:2`. The same
failure appeared under direct Pathspec imports. Neither CLI ran natively.

## Slotted data and ordinary Enum numbering

Keep literal slot lists on generated dataclasses as mutable class values.
The fixed fields use their original names and offsets after list mutation.
An extending dataclass can add its own literal slots without replacing
parent descriptors. An inherited list or tuple annotation that describes
a subclass preserves the original storage and read contract. A validated
class bound on a generic record uses the declared base layout.

Ordinary Enum now recognizes the imported zero-argument auto function.
The next value is one above the maximum integer seen so far, starting
at one. Repeated integers and aliases reuse the first canonical member.
Custom generators, mixed payload types and integers beyond 65535 remain
unsupported.

All 493 class checks passed, including 338 expected rejections. Five new
programs matched CPython at O0 and O3 and under O0 AddressSanitizer with
leak detection off. The plain-native O0 gate matched tokenize 31/31,
isolated unpacking and color 12/12 each, and the smaller components.

Use `black-preview-body` to compare the exact Preview class and its enum
import with the installed package. All 36 names, values, by-value lookups
and representations matched in plain-native O0, O3 and O0 AddressSanitizer.
The separate `black-preview` probe imports the package. The tokenize script
now has a separate directory to prevent shadowing a package's stdlib import.

All nine Click and ten Black reference runs completed. At this checkpoint
Click compilation stops at `click/decorators.py:169` on an erased callable
alias. Black and the full Preview import both reach `black/mode.py:311`,
where the generated initializer needs the imported default line length.
Neither CLI ran natively.

## Callable alternatives, constructor binding and Black modes

Recognize imported Callable[..., Any] aliases and bounded function type
variables. Distinguish a class instance from a callback with the record
descriptor before reading fields. An erased callback still needs a single
proven source signature before invocation. Class factories bind positional
arguments, keywords and mapping expansions against the selected initializer.
Duplicate keywords, duplicate parameter values and unexpected keys preserve
their respective errors. Keep the call site and annotation source distinct.

Forwarding a positional pack into an ordinary argument must preserve its
tuple identity. A nonempty exposed pack has an independent tuple. Empty
packs use the same singleton identity as (). Retain the existing borrowed
path only for read-only consumers. A workspace regression exposed the
missing distinction. A second regression in a nested debug check required
growing the frontend stack before descending into a complex expression.
Both tests now pass with the default Rust test thread stack.

An immutable integer imported before a class body can supply the direct
or field() default of a dataclass. Preserve import initialization and reject
late, shadowed and reassigned sources. Check instance membership through
__contains__, including inherited overrides and truth conversion. Honor
an explicit integer __hash__ on a mutable dataclass, including Python's
normalization of -1. Do not infer structural hashability for mutable data.
A generic base can retain a decorator proved to return that class unchanged.

The locked offline workspace run passed 1,258 tests, with the one
opt-in slice-sum validation ignored. At O0 and O3, the callable suite
passed 328 checks including 168 rejections and the finite union suite
passed 158 including 104 rejections. The class suite passed 520 including
355 rejections before the final pack and decorator changes. New targeted
runs also covered argument binding, membership, hashing and tuple identity
under O0 AddressSanitizer with leak detection disabled.

The new `black-mode-body` gate loads the unedited mode.py and const.py
in a package with an empty initializer. It compares all 36 Preview members
on five mode configurations to CPython importing the complete Black wheel.
All five matched at O0, plain-native O0, O3 and O0 AddressSanitizer.
The O3 run also matched tokenize 31/31, unpacking and color 12/12 each,
the isolated batch and Preview programs, Click's sentinel module and the
installed mypy decorator probe.

All nine Click and ten Black CLI reference cases ran. Click compilation
reaches the option decorator's FC annotation at `click/decorators.py:354`.
Full Click helper imports stop at the exit signature in `click/core.py:560`.
Black and its full mode and Preview imports reach the guarded __new__
at `blib2to3/pytree.py:67`. Neither CLI executed natively.

## Callback bounds and context cleanup

Resolve quoted class-or-callback TypeVar bounds in their declaring scope.
An erased callback can only be invoked through a proven signature. Accept
an unbounded result parameter when it flows into a checked erased return.
Check that every supported Never or NoReturn function has no successful
return or fallthrough path.

Pass native exception class and traceback projections through checked exit
methods. Keep their exception alive through argument evaluation and cleanup.
Use the existing generator and context storage for single-yield context
managers with precise entered values. Exercise nesting, early exits, a new
error during cleanup, argument order and error propagation. The ExitStack
path handles non-suppressing zero-argument callbacks. Other exit behavior
still needs proof before using that path.

The frozen build passed 559 class checks including 384 rejections and
353 callable checks including 187 rejections at O0 and O3. The eight new
programs also matched CPython 3.14.5 under O0 AddressSanitizer with leak
detection disabled. Plain-native O0 matched tokenize 31/31, both installed
sentinel and decorator probes and all five isolated helper programs
including unpack and color 12/12 each and Black mode 5/5.

Added the full Click context probe for normal, deferred, nested, exceptional
and repeated use. The five CPython cases ran. It and the untouched Click
CLI now reach the UNSET default in `click/core.py:2341:57`. Black still
stops at `blib2to3/pytree.py:67:5`. Both CLI reference suites ran, nine
Click and ten Black cases. Neither entry point ran natively. Next resolve
enum defaults, help text formatting and guarded tree allocation.

## Enum defaults and sequence formatting

Capture an earlier enum member or its stable imported alias at a parameter
default. Keep nominal identity across direct, optional, erased data and
nullable data-or-callback parameters. Compare enum tags only on the data
arm. The installed Click sentinel program now exercises omission, None,
two distinct sentinels, a string and a function.

Allow read-only sequence arguments to named fields on proven string
receivers. Format actual list and tuple shapes for homogeneous strings
and integers, including a singleton tuple, escaped characters and repeated
fields. Plain leaf instance methods may use the list-or-tuple calling
convention when there is no override or default. Dynamic templates remain
limited to supported named fields. Literal conversions include ascii.

The two new programs matched CPython at O0, O3 and O0 AddressSanitizer
with leak detection off. Eight new enum and seven sequence rejection
cases passed. The union suite passed 167 checks including 111 rejections.
Checking every definition in the standalone Click sentinel module still
reports a __reduce_ex__ parameter-name override mismatch with enum.pyi.
The reachable native build matched the public sentinel behavior.

O3 matched tokenize 31/31, the two installed probes and all five isolated
helpers. The Click CLI, its context probe and all full Click helper imports
now stop at the OptionHelpExtra TypedDict annotation in
`click/core.py:3423:47`. Black and its full helpers reach the allocation
guard at `blib2to3/pytree.py:67:5`. All 9 and 10 CLI reference cases ran.
Neither native CLI ran.

## Record construction, equality and copying

Check the guarded allocation pattern in blib2to3. Accept the exact
assertion against a stable declaring class and a resolved
`object.__new__(cls)` at Python optimization level zero. Evaluate call
arguments in order, including the error paths. Subclass initialization
must establish every inherited field.

For equality, handle the exact class mismatch guard that returns
NotImplemented before the comparison. Evaluate operands once, run the
matched slot only on equal runtime classes and require both sides to
decline before falling back to a mismatch. Reject direct calls that could
expose NotImplemented through a bool result. Bind a quoted receiver
TypeVar to the actual subclass in the supported deepcopy protocol. Invoke
the user implementation with an unobserved memo only where the checked
body cannot inspect that memo or recurse.

Guarded construction, equality and copying matched CPython at O0, O3
and O0 AddressSanitizer with leak detection off. The full class suite
passed 624 checks including 439 rejections. The offline Rust workspace
passed 1,259 tests with one ignored bounded-slice test. Corrected two
outdated format rejection tests after native comparisons confirmed that
integer lists now work in literal, dynamic and inferred-field formats.
Floating-point list fields remain unsupported.

Plain native O0 matched all 31 tokenize cases and seven package probes.
The nine Click references and ten Black references ran. Click still
stops at `click/core.py:3423:47` on the TypedDict. Black reaches
`blib2to3/pytree.py:243:9`, where a child can retain its parent before
the sibling maps are initialized. Both full native builds still fail.
Preserve the real parent lifetime and construction failure behavior when
addressing this cycle.

## Typed dictionary fields and read-only mapping lookups

Accept checked TypedDict declarations with deferred annotations, declared
keys, required fields or total=False, and supported scalar and tuple
field layouts. A literal key selects its declared field after a real
dictionary lookup, including KeyError on absence. Reject unknown keys,
mutable escapes and unchecked expansion or mutation that could invalidate
the projection. Use the installed OptionHelpExtra declaration in a new
isolated probe, with full installed Click as its CPython reference. Keep
the full import probe separate.

Use the original dictionary for read-only Mapping views. A view can read
a typed record without boxing it, and can expose a subclass through an
ancestor's checked fields. Evaluate receiver, key and default before
looking up the value, even if a key already exists. Retain omitted None,
explicit enum sentinels, optional lookup keys and mutation through other
aliases. Reject unsupported equality instead of using address comparison.

The class suite passed 671 checks including 480 rejections. The 22 new
TypedDict and 19 new Mapping negatives were each checked in both modes.
Native O0 and O3 matched CPython on field selection and mapping lookups.
AddressSanitizer passed both core fixtures with leak detection off.
O3 matched tokenize 31/31 and eight package probes, including all five
isolated help-field cases. Full Click now stops at
`click/core.py:3733:26` on forwarding a Sequence through the base
initializer. Black still reaches `blib2to3/pytree.py:243:9`. The 9 and
10 CLI reference cases ran. Both native CLI builds remain blocked.

## Inherited sequence arguments and method type variables

Resolve the lexical base and its explicit Sequence annotations before
allowing a read-only constructor argument to flow into super().__init__.
Check positional and named forwarding, including guarded optional
arguments. Reject writes, captures, shadowed super and escapes to mutable
or incompatible destinations. Preserve the original list or tuple.

Infer a method's free, unbounded legacy TypeVar when its argument and
result have a shared concrete layout. Reuse the generic signature solver.
Keep class-owned parameters separate and reject variance, shadowing and
incompatible applications of the same native method. A mutable list
returned through the method preserves its identity and subsequent writes.

The class suite passed 699 checks including 504 rejections. Both modes
rejected all 24 new invalid examples. Both fixtures matched CPython at O0,
O3 and under O0 AddressSanitizer with leak detection disabled. The
sequence change also passed 167 union checks including 111 rejections.
Plain native O0 matched tokenize 31/31 and the Click sentinel probe.
Both CLI reference sets ran. Click passed the sequence and conversion
declarations and now stops at `click/types.py:390:10` on a generic Mapping
key. Black still stops at `blib2to3/pytree.py:243:9`. Neither CLI has
executed natively.

## Scalar mapping keys and Unicode case folding

Preserve the underlying mapping for typed integer, bytes and enum keys
and for checked heterogeneous scalar keys. Use Python scalar equality
and compatible hashes across the boxed cases. In particular True and 1
address one entry, as do a StrEnum value and the equal string. Replacing
the value retains the first key. Require a proof at each key boundary.
Arbitrary objects and floats cannot enter this path. Project entries
only through supported lookups, iteration, items and values.

Lower str.casefold through the existing Unicode case mapping operations.
With CPython 3.14.5 (Unicode 16), a single stream of all 1,112,064
non-surrogate code points produced identical output at O0 and O3
(4,382,727 bytes, empty stderr). The argument error matched too.

The mapping-key fixture matched at O0, O3 and under O0 AddressSanitizer
with leak detection disabled. Thirteen new rejection cases passed in
both checking modes. The locked offline Rust workspace passed 1,259
tests with one ignored bounded-slice test. O3 matched all 31 tokenize
cases and 38 cases in eight package probes. The Click and Black CLI
references ran, but their native builds stopped at
`click/types.py:761:49` on signed integer literals and
`blib2to3/pytree.py:243:9` on a loop publishing the receiver.

## Signed integer literals

Keep integer Literal domains as canonical, sorted arbitrary-precision
values. Collapse duplicate spellings and signed zero. Propagate a proved
domain through method and function signatures, aliases, defaults and
optionals. Recognize equality guards on exact scalar locals and discard
the fact on mutation. Preserve normal Python integer arithmetic, truth
and ownership, including integers outside the tagged range. Reject
unproved values, bool substitutions, mixed domains and mutable escapes.
Report the declared domain in diagnostics.

Add an installed-wheel click-parameters probe covering open and closed
clamping, invalid ranges, Unicode choices, invalid choices and identity
through UNPROCESSED. Its eight CPython cases ran. The native import still
stops with the main CLI at `click/types.py:892:22` on `uuid.UUID | str`.

Six focused programs and the combined fixture matched CPython at O0
and O3. The fixture also passed O0 AddressSanitizer with leak detection
disabled. Both checking modes rejected all 16 new invalid programs. The
full class suite passed 732 checks including 533 rejections. Plain native
O0 matched tokenize 31/31 and all 38 cases in eight package probes. Both
CLI reference sets ran. Black still stops at `blib2to3/pytree.py:243:9`.
No whole Click or Black CLI case ran natively.

## String or record parameters

Use distinct native tags for a declared string or fixed record union.
Keep the actual record and runtime descriptor across projections.
Exercise subclass dispatch, custom subclass truth, optional values and
the error for passing a non-path object to os.fspath. Reject unguarded
field or string access, unrelated instances, multiple incompatible
record shapes, direct custom truth without a safe layout, invalidated
guards and mutable widening.

The UUID conversion, record dispatch and truth fixtures matched
CPython at O0 and O3 and under O0 AddressSanitizer with leak checking
disabled. The union suite passed 183 checks including 121 rejections.
Both checking modes rejected ten new invalid programs. Tokenize passed
31/31 at O0. Three additional installed Click conversions exercise UUID
case and whitespace, retention of the original instance and invalid
input. All 11 reference cases ran. That native gate and the greeting
entry now stop at `click/utils.py:194:5` on an ordinary iterator method.
The CLI reference sets ran. Black still stops at
`blib2to3/pytree.py:243:9`. Both full native builds remain blocked.

## Iterator method acquisition and stream positions

Ordinary methods returning a checked Iterator acquire the live cursor
when iteration begins. A method containing yield from still starts on
the first pull. Exercise side effects after later argument evaluation,
empty zip inputs, mutations visible through a live cursor and
acquisition failures. Preserve the original stream when a method
returns iter(file), including its closed state and shared read position.
Keep AnyStr limited to text and binary line streams. Stream identity
compares the same owner even through nullable and mixed stream views.

The three new programs passed O0, O3 and O0 AddressSanitizer with
leak checking disabled. Both checker modes rejected 11 invalid examples.
The complete class suite passed 749 checks with 544 rejections. At O3, tokenize
matched 31/31 and eight smaller package probes matched 38/38. The five
new installed Click lazy and borrowed file references ran in CPython.
The native import graph now reaches `click/parser.py:282:9` on a
Sequence parameter replaced by a comprehension. A possibly absent
stream must be guarded before iter in checked code. The nine Click and
ten Black reference CLI cases ran. Neither full entry point built
natively. Black still stops at `blib2to3/pytree.py:243:9`.

## Sequence replacements and enum markers

Recognize one dominating conversion of a Sequence parameter into a fresh
list comprehension. Preserve the incoming list or tuple and check every
read before and inside the conversion, including the filter. Keep the
declared item type during rebinding. Reject unsafe aliases, mutations,
captures and conditional replacements. A union of text, a text sequence
and members of one enum retains the exact string element layout. Check
typed marker comparisons in both operand orders and narrow before use.

Six new programs matched CPython at O0 and O3 and under O0 AddressSanitizer
with leak checking disabled. Fifteen negative examples failed in both
checker modes. The full union suite passed 210 checks with 136 rejections.
At O3, tokenize passed 31/31 and eight smaller package probes passed 38/38.
The ten cases for the installed Click option parser ran in CPython.
Native builds of that probe and the greeting entry now reach the
conditional Windows import at `click/_compat.py:518:5` on Linux.
The CLI references ran in CPython. The native Black entry remains
blocked at `blib2to3/pytree.py:243:9`.

## Native indexed removal and slice deletion

An indexed list pop returns an owned element. Index deletion discards
the same transferred owner and uses subscription errors. Match the
different overflow and out-of-bounds diagnostics even on an empty list.
Normalize slice bounds after evaluating the receiver and all bounds.
Reserve storage before mutating, compact survivors in order and release
removed owners after the list borrow ends. Preserve nullable words,
shared aliases and live nested lists. Propagate a failed allocation when
a compact record list needs mutable boxed storage.

Four differential programs cover Click's value extraction pattern,
index errors, side effects in bounds and 210 slice combinations.
They matched CPython at O0, O3 and O0 AddressSanitizer with leak
checking disabled. Both checker modes rejected ten invalid programs.
The assignment suite passed 90 checks with 55 rejections. In plain
native O0, tokenize matched 31/31 and eight package probes matched
38/38. Both reference CLI sets ran. Full native execution still stops
at `click/_compat.py:518:5` and `blib2to3/pytree.py:243:9`.

## Platform-guarded module declarations

Resolve module-level branches when the condition is proved by an
unambiguous eager import of sys.platform and the executable target.
Handle equality, inequality, literal prefix and suffix tests, negation
and short-circuit Boolean conditions. Keep the original module source
and token locations, including lines inside the selected suite. Parse
the entire input and check binding errors before selection. A shadowed
name, a possible platform write, an unknown target or an evaluated
operand with unknown behavior prevents selection.

The target test checks Linux, Windows and macOS with the same source,
including the original identifier ranges. Three focused programs
matched CPython at O0 and O3. The import suite passed 56 native
comparisons and 99 rejection cases. Across the Rust test batches,
1,260 passed and one was ignored. At O3, tokenize
matched 31/31 and eight probes matched 38/38. The unchanged Click
greeting and option parser now reach the defaulted callback argument
at `click/_compat.py:575:67`. Black still stops at the parent link
loop in `blib2to3/pytree.py:243:9`. Both CLI reference sets ran.
No native cases executed for either complete CLI.

## Callable arguments with omitted defaults

Pass a plain synchronous function through a shorter positional
signature when the omitted trailing parameters all have checked
immutable scalar defaults. Preserve the original function singleton
for identity tests. At invocation, select the corresponding adapter
from the declared target set and supply the defaults. Register reads
of those defaults for incremental recompilation. Keep bound methods,
variadic tails and mutable defaults outside this conversion.

Six programs matched CPython at O0, O3 and O0 AddressSanitizer
with leak checking disabled. They include a single function at
three arities, optional and keyword-only parameters, exceptions,
identity checks and mixed targets. Both checker modes rejected nine
invalid cases. The callable suite passed 374 checks including
196 rejections. Plain native O0 tokenize matched 31/31.
The new stream probe ran seven CPython cases covering text and
binary output, caching and stderr selection. It stops at
`click/_compat.py:580:17` alongside the unchanged greeting and
option parser. Black still stops at `blib2to3/pytree.py:243:9`.
The complete CLIs ran only under CPython.

## Read-only mappings of callbacks

Use the owner dictionary's exact key and callback layout for a
read-only view. Validate writes through mutable aliases. Check the
original source function when its shorter signature uses a default
adapter. Retain the selected callback across evaluation of arguments,
including a mutation that replaces it in the mapping. An eager get
default can change which entry the lookup finds.

Six programs matched CPython at O0 and O3 and under O0 AddressSanitizer
with leak checking disabled. The cases cover integer, text and bytes
keys, text and binary factories, missing-key errors, default evaluation,
mutating aliases and callback identity. Both checker modes rejected
eight invalid programs, including bound receivers and captures. The
callable suite passed 394 checks including 204 rejections. At O3,
tokenize matched 31/31 and eight probes matched 38/38. The installed
Click import paths reach `click/types.py:738:21` at a class attribute
holding int. Black still reaches `blib2to3/pytree.py:243:9`. Both
reference CLI sets ran, with no complete native CLI executions.

## Builtin classes as constructor attributes

Keep a builtin class in its class storage with its identity and name.
A call can use the resolved int, float, str, bytes or bool constructor
when the slot is immutable and the concrete receiver fixes the binding.
Evaluate the receiver first, including its exceptions. Rebinding a class
or instance attribute still permits reading the current value, but does
not provide a fixed target for a direct call. A generic base with an
annotation alone and different constructors in each subclass also needs
a separate dispatch proof.

Six programs matched CPython at O0 and O3 and under O0 AddressSanitizer
with leak checks disabled. Both checker modes rejected six invalid or
unresolved calls. The class suite passed 767 checks including 550
rejections. Plain native O0 tokenize matched 31/31. The installed Click
probes and greeting reach the quoted callable bound at
`click/core.py:55:5`. Black reaches `blib2to3/pytree.py:243:9`. The
nine greeting and ten formatter reference cases ran on CPython.
Neither native entry point built.

## Callable bounds on function type variables

Recognize direct and quoted Callable[..., Any] bounds through stable,
earlier imports from typing and collections.abc. Resolve names using
the original bound's source position. Keep callable identity and the
existing validation of the concrete function signature before a call.
Reject shadowed and unproved imports and incompatible signatures.

Five programs matched CPython at O0 and O3 and under O0 AddressSanitizer
with leak checking disabled. Both checker modes rejected ten invalid
programs. The callable suite passed 414 checks including 214 rejections.
O3 tokenize matched 31/31. The Click greeting and stream probe reach
`click/core.py:165:26` where the integer result of index() is assigned
to a float annotation. Independent probes expose parsed-table storage
for an option map, a tuple supplied to Choice and the type-only Self
return of Context.__enter__. Black still reaches the Node initializer
at `blib2to3/pytree.py:243:9`. Both CLI reference sets ran. Neither
native CLI built.

## Numeric priorities and stable captured lists

A fresh local float annotation with an inferred integer initializer
keeps the Python integer, including its exact value and runtime type.
Choose tagged int or float storage for that slot and for compatible
fields on the first checked return of a synchronous local function.
A narrower literal can enter the same tagged representation. Later
returns must fit the selected layout. Compare mixed numeric tuple
priorities without converting the integer to a float. Keep the existing
fail-closed NaN priority restriction. Stable captures may retain a list
of scalars or records. Mutations stay visible but rebinding the captured
name or deleting it still requires a shared cell.

Eight programs matched CPython at O0 and O3 and under O0 AddressSanitizer
with leak checks disabled. Cases include ties in both directions, 2**53
plus one, 10**350, infinities, a failed index lookup and retained aliases.
Both checker modes rejected eight unsafe or unsupported programs.
The callable suite passed 437 checks including 221 rejections. The
assignment suite passed 90 checks including 55 rejections. All 460
runtime unit tests passed. The installed ordering function separately
matched CPython at O0 and O3 with isolated record inputs.

O3 tokenize matched 31/31 and eight probes matched 38/38. The new
`click-order` gate uses real Option instances in seven cases. Its
installed import and the unmodified greeting reach
`click/core.py:2206:12` at iter(value) on an erased object. Black still
reaches `blib2to3/pytree.py:243:9`. Both full reference sets ran.
Neither native entry point built.

## Erased iterable inputs and ordinary iterator returns

Acquire the live iterator at iter(value) for supported erased containers.
Check non-iterables and closed memory streams on acquisition. Retain the
source and box each concrete field when pulled. Preserve dictionary and
set mutation checks, live list length, and exhaustion. An erased memory
stream is its own iterator. Multiple aliases share position, identity
and closure. A native record without an iteration protocol does not
expose its storage fields. Ordinary functions annotated Iterator[T]
must return a live iterator with compatible elements. An erased generic
iterable keeps erased elements and cannot promise a more specific type.

The full iterator suite passed 235 checks including 99 rejections.
Both checker modes rejected seven new negative programs. Thirteen new
programs matched CPython at O0 and O3 and under O0 AddressSanitizer
with leak checks disabled. The runtime suite passed 461 tests including
a lifetime test that drops the source and cursor before reading the
results. O3 tokenize matched 31/31 and nine probes matched 49/49.
The new `click-iter-body` case extracts the unchanged helper and its
dependencies from the verified wheel and compares it with an installed
CPython import. It also passed 11/11 under AddressSanitizer. The batch
case passed 1/1 after moving both isolated helpers into modules.

The installed `click-iter` and greeting still require the complete
package. Both reach `click/types.py:1341:22` at tuple(map(type, item)).
Black reaches `blib2to3/pytree.py:243:9`. Both full reference sets ran.
Neither native CLI built.

## Tuple pipelines and class identities

An immediate tuple consumer pulls map and filter in order through the
existing tuple builder. A mixed tuple supplied to map(type, ...) keeps
its original layout and yields each field through the erased cursor.
Native type() consults the rooted object, including collection policy,
record descriptors and qualified enum class names. A class object in a
tagged selector compares by its nominal handle. An instance compares
by address. Widening a nullable union preserves absence and the original
owner, including a subclass entering its declared base arm.

The iterator suite passed 292 checks, including 110 rejections. All
eleven new invalid programs were rejected in both checker modes. The
23 new positive programs matched CPython at O0 and O3 and under O0
AddressSanitizer with leak checks disabled. Runtime tests passed 462/462.
O3 tokenize matched 31/31 and nine package probes matched 49/49.

The installed `click-guess` probe ran 13 CPython cases covering explicit
parameter identity, scalar defaults, empty inputs and nested sequences.
Its native build and the unchanged greeting now reach the forwarded Any
argument at `click/types.py:1363:27`. Preserve that argument's contract
and check every caller before admitting it. Black remains at the parent
assignment loop in `blib2to3/pytree.py:243:9`. Both CLI references ran
(9 Click and 10 Black cases). Neither full native executable built.

## Forwarded class choices and I/O factories

A direct wrapper whose first operation forwards an erased parameter to
a nullable class selector now carries the receiver's checked contract.
Resolve wrapper chains before checking callers, including reversed
declaration order. The proof depends on the original function and
parameter bindings. Compatible read-only sequences can consume class
tuples without changing their layout. An initializer storing a class
as a callback keeps its class identity. Calls of unknown constructor
shape and mixtures of unrelated callable layouts still require proof.

Recognize a guarded Self alias only from its resolved provider. A local
typing_extensions module wins over the vendored declaration. An I/O
factory returning one concrete TextIOWrapper class preserves that class
so overrides and ownership survive the factory boundary. In broader
testing a pre-existing failure resurfaced in unions/flow.py. Keep
nullable storage promotion separate from union widening so a binding
expression still yields its original non-null RHS.

The class rerun on the corrected build passed 803 checks including 560
rejections after a concurrent CPython timeout on the first run. The
initial callable run passed 437 checks including 221 rejections.
All 13 new class programs matched CPython at
O0 and O3 and with O0 AddressSanitizer (leak detection disabled). Ten
negative programs were rejected in both checker modes. After the fix,
the expanded selector binding and original flow regression passed both
levels and ASan. All 210 union checks passed, including 136 rejections.
O3 tokenize matched 31/31 on both builds. The broader package run passed
the same nine component gates (49 cases). The corrected build reached
`click/_compat.py:156:27` in both the installed type-guess probe and the
unchanged greeting on the zero-length IO[Any] read. Black remains at
`blib2to3/pytree.py:243:9`. CPython ran 9 and 10 CLI cases respectively.
Neither native CLI built. Next cover sized reads and write probes with
the original package and compare ordinary, memory and closed streams.

## Stream probes on real files

Preserve the IO[Any] tag across read(size) and write(data). Text reads
count Unicode characters and share pending decoder bytes and newline
state with later reads. Binary reads use byte sizes. Evaluate receiver,
size and data once in source order, including failing writes. Preserve
the concrete wrong-payload and closed-stream exceptions. Analyze direct
predicate return paths and exception handlers for one-way facts.
typing.cast itself cannot establish the stream kind.

The nine new programs matched CPython at O0 and O3 and under O0 ASan
(leak detection disabled). Three mixed stdin comparisons passed at both
levels. The full union rerun passed 244 checks including 152 rejections
after an earlier O3 timeout. All 462 runtime tests passed. O3 tokenize
matched 31/31 and ten component gates matched 59/59, including all ten
original Click read/write predicate cases. Those ten also matched under
ASan. A CPython Black preview timeout interrupted the initial broader
run. Rerunning the remaining references completed, including 9 greeting
and 10 Black CLI invocations. Neither native CLI built. Click now stops
at `click/_compat.py:256:39` on a text-only formal receiving a tagged
stream. Black still stops at `blib2to3/pytree.py:243:9`. Next preserve
the actual buffer and metadata queried by the binary lookup helpers.

## Binary buffers and stream attributes

The text owner and exposed binary buffer share a single file and keep
distinct positions for pending decoded text and physical I/O. Repeated
buffer reads preserve identity. A retained buffer remains usable for
the lifetime of its owner and close effects are visible through aliases.
Select metadata and buffers using the actual stream tag. Evaluate the
default even when an attribute exists. Direct literal callers can
establish a finite attribute-name domain enforced at every call.

All eight new programs matched CPython at O0 and O3 and under O0 ASan
(leak detection disabled). The five new rejection cases failed in both
checking modes. Three stdin comparisons covered raw reads followed by
text. All 462 runtime tests passed. Using the original nine declarations
from the pinned Click wheel, click-find-body matched all nine reference
cases at O3 and under ASan. The previous ten read/write cases also
matched under ASan. O3 tokenize matched 31/31. The installed lookup
probe and greeting stop at `click/_compat.py:256:39`. Black remains at
`blib2to3/pytree.py:243:9`. The 9 and 10 CPython CLI references ran,
with neither full native executable available. Next check the same
stream passed through a cast and returned unchanged or wrapped.

## Mixed stream factories and callback contracts

A cast on IO[Any] can still carry either file kind. Widen direct
receivers when that input reaches a helper, then check its whole body.
A pass-through factory can keep either original stream (including a
closed BytesIO) or produce a concrete text wrapper. Carry the owning
record and its identity until an inherited operation projects the base.
A required metadata read on a binary stream raises AttributeError with
the actual class name. A defaulted lookup still evaluates its fallback.

A synchronous predicate taking a tagged stream and a boolean can
establish a binary-only true branch for a false fallback. Infer that
contract from the original parameter and directly resolved callers.
Enforce it again at the call boundary, including indirect calls. Check
both stream kinds, read and write success and error handlers. A false
outcome cannot distinguish text from a failed binary probe.

All 285 union checks passed including 167 rejections. Five new programs
matched CPython at O0, O3 and O0 ASan (leak detection disabled). Ten
new rejections were checked in both modes, including changed fallback
values, dishonest predicates, saved aliases and a substituted lambda.
O3 tokenize matched 31/31, click-io-body 10/10 and click-find-body 9/9.
The installed type-guess probe and greeting stop at
`click/_compat.py:575:67` on the defaulted callback for the cached stream.
Checking the original combined stream helpers separately reaches the
delegating record assignment in the text wrapper initializer.
Black remains at `blib2to3/pytree.py:243:9`. The CPython CLI references
ran 9 and 10 cases. Neither full native CLI built. Next preserve the
delegating buffer through construction and the cached callback result.

## Live binary method lookups

In a straight-line initializer the last target of an assignment can
give the incoming binary parameter a fresh slot for a checked delegate.
The old owner remains live until the assignment succeeds. Conditionals
and captured slots cannot use this transformation. A bound capability
query owns the stream and reads its state at invocation. Lookup still
evaluates the fallback and distinguishes unbuffered FileIO from
buffered streams exposing read1. Serve pending bytes first, otherwise
honor the single-read boundary, even on a short read.

The original Click proxy methods matched CPython with memory, forced
capabilities, buffered and raw disk I/O, closed buffers and temporary
update files. O3 and O0 ASan each passed all 25 cases across the three
original stream component probes. Five local regressions passed O0,
O3 and ASan and five negative programs failed in both modes. Leak
detection was disabled. The runtime suite passed all 462 checks.
A separate attempt to open an existing path with r+b remains unsupported.
The update case uses tempfile.TemporaryFile. O3 tokenize matched 31/31.
The combined helpers now reach the delegating buffer supplied to the
base text initializer. The installed proxy probe and the unchanged
greeting still fail at `click/_compat.py:575:67`. Black still fails at
`blib2to3/pytree.py:243:9`. Both CPython references ran all 9 and 10
cases respectively. The native CLIs remain unbuilt. Next retain the
actual buffer proxy and invoke its methods through the text owner.

## Delegated text buffers and combined Click stream correction

A wrapper built over an exact attribute delegate keeps that Python record
as its buffer. Changing an alias does not replace the buffer. Rebinding
the delegate's checked binary field affects subsequent operations.
Validate encoding first, call readable, writable and seekable in order,
and preserve buffer identity through detach. A checked read1 method
receives a request derived from the previous chunk's bytes per character.
Release all file-state borrows before invoking Python. Keep the receiver
alive, propagate its exceptions and validate the stream again on resumption.
Reject unverified overrides. A nested sealed consumer such as the CSV
reader still rejects callbacks while it holds its own iterator borrow.

The new click-compat-body gate compiles 15 unchanged stream definitions
together and compares the result with installed Click on CPython 3.14.5.
All 15 cases passed with O3 and O0 ASan, including malformed bytes,
buffered and unbuffered files, stdin, stdout, codec errors, detach and
wrapper lifetime. With the earlier stream probes both modes matched 40/40.
The two combined class fixtures passed O0, O3 and ASan after keeping
temporary file variables local. Five unsafe shapes failed in both check
modes. Leak detection was disabled. Runtime tests passed 462/462.
O3 tokenize matched 31/31. The installed click-compat probe and unchanged
greeting fail at `click/_compat.py:575:67` on the defaulted callback
result. Black fails at `blib2to3/pytree.py:243:9` on constructor loops.
The CPython references completed 15, 9 and 10 cases respectively. No
native full CLI executed. Next handle the stream cache's real weak keys,
nullable source and mixed wrapper callback results.

## Weak stream caches and callback result storage

A native stream keeps an optional observer anchor until final release.
Closing a stream preserves its identity. A weak table acquires its values
and removes them after dropping the table borrow, so releasing one value
can safely invalidate another key. Stable nested captures retain the
table, and immutable module bindings own the actual returned callable.
Preserve the stream tags used by all checked calls when binding a
defaulted callback or constructing a homogeneous read-only registry.
A direct required stdout read is valid only when there are no nullable
stdout stores in the lowered program. A deletion still raises on lookup.

The click-cache-body workload selects the unchanged definitions,
platform branch, cache globals and registries from the verified wheel.
Its nine CPython comparisons include changed output bindings, a missing
source, raw bytes, text replacement and distinct stderr. All nine and
the 15 combined stream correction cases matched at O3 and O0 ASan
with leak checking disabled. O3 matched 49/49 across the five stream
workloads and 31/31 for tokenize. Three new local programs passed O0,
O3 and ASan. Six incompatible programs failed with and without pruning.
The runtime suite passed 464 tests. Full callable and union sweeps are
running separately.

The installed cache probe and unchanged Click greeting now reach
`click/_compat.py:369:27`, where open receives a dynamic mode. Black
still stops at `blib2to3/pytree.py:243:9`. Their CPython references
completed 9, 9 and 10 cases respectively. No full native CLI executed.
Next compare the real file helper on path and descriptor inputs, including
mode errors, byte and text data, and descriptor ownership.

## Buffered open with runtime modes and descriptors

Use Python argument order for file, mode, encoding, errors, newline and
closefd. The runtime validates the mode before opening, then wraps binary
storage in an actual text codec after creation or truncation. The IO[Any]
tag survives a context manager, including exceptional exit after target
rebinding. A path produces an owned file. An integer source retains the
descriptor number and shared offset. Close it once if the stream owns it.
Failed FileIO initialization leaves a caller's descriptor live. A later
wrapper failure releases it according to closefd. Filename projections
include the descriptor on directory errors and use guarded comparisons.

The new click-open-body gate copies the unchanged _wrap_io_open function
and its imports from the verified Click wheel. It compares exit status,
both output streams and source.py bytes with an installed-package CPython
reference. All 21 path, descriptor, codec, update and failure cases matched
at O0, O3 and AddressSanitizer O0 with leak checking disabled. Three local
file fixtures matched CPython and file bytes at O0, O3 and ASan O0.
All 78 file rejection checks rejected. The runtime suite passed 464 tests.
The prior callable sweep passed 449 checks including 227 rejections.
The broader file and union sweeps are running separately.

The frozen O3 gate retained all 31 tokenize cases and 49 earlier Click
stream cases. The installed opener and unchanged greeting now fail at
`click/_compat.py:390:20` returning a real text wrapper in a tuple.
Black still stops at `blib2to3/pytree.py:243:9`. Their CPython references
ran 21, 9 and 10 cases respectively. No full native CLI ran.
Explicit openers, arbitrary buffering, non-text file name attributes and
arbitrary custom path protocols remain outside this lowering. Next keep
the concrete returned stream records and test atomic replacement on disk.

## Native atomic file publication and stream tuples

A tuple returning IO[Any] can carry a stream proxy alongside text and binary
handles. Candidate layouts come from constructors and checked factories.
Calls keep the actual owner, test the record descriptor before loading a
slot, and honor overridden close, isatty and closed members. The cast itself
proves no layout. POSIX name operations preserve both failed rename operands.
Local errno and random imports share module state. Native file repr retains
the filename or descriptor and the original text mode after close.

The new click-open-stream-body gate runs unchanged open_stream, _AtomicFile,
and their dependencies from the pinned Click wheel. The reference imports
the complete installed package. It checks status, stdout, stderr, file bytes
and mode, and unexpected temporary files, with umask 077 during atomic cases.
Existing group permissions survive publication. All 18 cases matched CPython
3.14.5 at O0 and O3 and with AddressSanitizer at O0, leak detection disabled.
The O3 run also matched 31 tokenize and 70 earlier Click stream cases. Five
new file programs matched at O0, O3 and ASan O0. Both checking modes rejected
nine invalid programs. Runtime tests passed 464/464. Earlier full file and
union sweeps finished with 273 and 300 checks respectively.

The installed Click opener and unchanged README greeting both reach
`click/_compat.py:497:18` where nested wrappers need field access after
an isinstance guard. Black reaches `blib2to3/pytree.py:243:9` where child
records gain a parent during construction. The installed CPython references
ran 18, 9 and 10 cases respectively. These three native builds still fail.
Prioritize descriptor-checked narrowing and real terminal policy tests,
then address strong parent links and partial initialization without exposing
uninitialized slots. Keep native CLI execution and differential tests ahead
of optimizer work.

## Guarded stream records and Click diagnostics

IO[Any] parameters can retain stream wrappers returned by checked factories
and distinguished by instance tests. Narrowed record sets still verify the
actual descriptor before reading a field. A shared record tag alone cannot
distinguish classes. Stream class names come from the actual handle.
Compound guards on the same local keep all remaining possible cases,
including None when a factory may return it. Rebinding, unrelated locals and
unverified attributes provide no new layout evidence.

At O3, 31 tokenize and 107 Click component cases matched CPython 3.14.5.
These include 8 diagnostic, 10 terminal and 10 cache cases, which also
passed at O0 and with AddressSanitizer at O0 (leak detection disabled).
Three new guard programs passed at O0, O3 and ASan O0, including the nested
record case that exposed a bad field load during development. Both checking
modes rejected nine invalid programs. Runtime tests passed 464/464.

The unchanged Click README greeting, installed diagnostics and installed
echo builds reach `click/utils.py:299:14` on str() | bytes() | bytearray().
Their CPython runs completed 9, 8 and 16 cases. Black still stops at
`blib2to3/pytree.py:243:9` after 10 CPython cases. These are build failures,
with no native entry-point runs yet. Two separate module-only probes also
expose inherited field redeclaration and a missing linked Context layout.
Next, support builtin class patterns, preserve bytearray identity across
augmented assignment, and verify the actual echo paths. Keep the strong
parent-link and partially initialized tree case on the Black track.

## Builtin class patterns, bytearrays and echo

Zero-argument unshadowed builtin class patterns use native instance tests.
A disjunction over str, bytes and bytearray preserves the checked member and
acquires the original allocation on success. This includes captures, guards
and optional subjects. An augmented local loads its old target before the
right side. Nonempty bytearray self-concatenation raises BufferError while
self-extension succeeds. Stream mismatches retain the Python argument type,
including on a closed text handle. The installed echo test now observes the
original bytearray after echo appends a newline.

Five new programs matched CPython 3.14.5 at O0, O3 and AddressSanitizer O0
(leak detection disabled). Both checking modes rejected nine invalid
programs. Runtime tests passed 464/464. The O3 run matched all 31 tokenize
cases and 39 Click cases across binary discovery, terminal, cache and IO.
The installed echo and Click greeting reference runs completed 16 and 9
cases. Both native builds now stop at `click/utils.py:321:43` passing a
wrapped stream to _find_binary_writer. Black completed 10 reference cases
and still stops at `blib2to3/pytree.py:243:9`. No full native CLI execution
is implied by the component checks.

Next, propagate actual wrapper layouts through direct helpers, verify that
a successful binary probe excludes every text arm and preserve the Python
buffer proxy through lookup and writes. Keep the Black constructor loop and
its strong parent links as a separate semantic gate.

## Delegated binary streams and display names

A checked direct helper can accept an IO wrapper and follow its inherited
stream methods. Override calls still require an argument layout that is
valid for the actual receiver. A binary discovery helper can return a
delegating proxy, keeping its Python identity and overrides through a
second call. Calls through an ordinary typed function value keep their
declared domain. The path component operations resolve __fspath__ once
and select text or bytes per arm. A projected assignment preserves the
actual subset until the next write or control-flow join.

Three new programs matched CPython 3.14.5 at O0, O3 and AddressSanitizer
O0 (leak detection disabled). Both checking modes rejected seven new
invalid programs. The full union run passed 347 checks including 197 rejections.
 The O3 run matched 31 tokenize cases and
86 Click component cases (19 compatibility, 10 filename, 9 binary search,
10 terminal, 10 cache, 18 open_stream and 10 IO). Compatibility and
filename also passed 29/29 with AddressSanitizer. These component tests
use the pinned function bodies and compare with actual installed Click.

Keep the two escaped-filename cases separate. The literal at
`click_filename_escaped.py:12:28` requires lone surrogates. A separate
probe reached NotImplementedError for os.fsdecode on non-UTF-8 bytes.
Both require a representation capable of preserving Python surrogates.

The installed Click echo and greeting builds complete their 16 and 9
CPython references and now stop at `click/utils.py:574:17` on the
sys.modules lookup of __main__. Black completes 10 CPython references
and stops at `blib2to3/pytree.py:243:9` on the constructor loop that
installs child parent links. None of those three native programs ran.
Next, support checked entry-module identity and package metadata, test
program-name detection, and preserve the separate Black loop gate.

## Direct script lookup and program names

A literal sys.modules lookup of __main__ returns the same rooted handle
on repeated reads. Retain the real source spelling and the optional
package, distinguishing a script from an imported top-level module and a
package member. A checked ModuleType parameter can use the source layout
when a direct caller or a local assignment supplies it. A mixed native
errno and source input still needs separate layouts. Dynamic registry
keys, writes, command-only entries and rebound metadata remain unsupported.
A getattr default still executes on a hit. Optional text membership in a
set of string and None literals checks the key once and retains the
original polarity, including when the set contains only None.

Three new programs matched CPython 3.14.5 at O0, O3 and AddressSanitizer
O0 (leak detection disabled). Both checking modes rejected ten new
invalid programs. The original errno_table program matched O0 and O3.
Runtime tests passed 464/464. Ten program-name cases with the pinned
Click helper matched installed Click at O0, O3 and AddressSanitizer O0,
including calls with an explicit imported module. O3 also matched all
31 tokenize cases and 29 filename and compatibility cases.

The installed echo and greeting builds stop at `click/utils.py:633:5`
on the function-local glob import after 16 and 9 CPython references.
Black still stops at `blib2to3/pytree.py:243:9` after 10 references.
No full native CLI ran. Next, check the original _expand_args directly
on POSIX. Its normal Click caller requests expansion on Windows. Verify
dynamic glob patterns and ordered flags, POSIX home and variable expansion,
and handling of missing matches against the pinned interpreter.

## Argument expansion and globbing

Resolve sealed function-local glob imports only in the lexical range of
the proven binding. Dynamic str and bytes patterns use directory traversal
in enumeration order, including recursive patterns, root_dir, hidden
entries, symlinks and directory-only matches. Expand user homes from the
environment or POSIX account data. Expand variables in one pass without
re-expanding substitutions. Recognize re.error as the PatternError class.
Preserve the existing non-UTF-8 directory entry boundary.

All 197 path checks passed (61 rejections, O0 and O3). A selection with
five fixtures passed 73 checks under AddressSanitizer at both levels.
Leak detection was disabled because the traced environment prevented
LeakSanitizer from starting. The glob comparison used 75 patterns across
four recursive and hidden-file settings with both bytes and text at O0
and O3. Three former negative cases now check runtime behavior, including
a valid scalar read with surrogateescape and failures for binary mode
with an errors policy and an integer home path. Runtime passed 464/464.

The unchanged Click _expand_args body matched the installed 8.5.1
implementation in 13/13 POSIX cases at O0, O3 and AddressSanitizer O0.
This exercises the helper directly. Click normally enables the automatic
argument expansion path on Windows. O3 also matched all 31 tokenize
cases and 39 Click program-name, filename and compatibility cases.
Installed echo and greeting reached `click/formatting.py:28:21` on tuple
padding after 16 and 9 CPython references. Black still stopped at
`blib2to3/pytree.py:243:9` after 10 CPython references. Neither complete
CLI ran natively. Next, check tuple arithmetic, aliasing of repeated
elements and deferred errors in Click's iter_rows against CPython.

## Tuple arithmetic and saved generators

Use checked native tuple builders for repetition and for concatenation
across variable-length layouts. Honor the Python index range even for
empty tuples. Preserve operand order and alias each repeated element.
Represent small fixed counts with their individual field types and keep
larger or unknown counts in the native variable-length representation.
An exact tuple can be reused for a single repetition or beside an empty
operand. CPython pooled two identical fixed literals where Imre allocated
two separate records, so their ambiguous identity and id comparisons
remain rejected. Dynamic row aliasing and empty identities are checked.

A registered source producer already has a checked item type, suspension
points and a native frame. A saved call now holds that frame in a cursor
shared by all aliases. Loading the generator leaves the body suspended
until the first pull. Errors during iteration propagate once. Subsequent
pulls report exhaustion. Unsupported suspension shapes remain rejected.

The iterator suite passed 309 checks including 119 rejections at O0 and
O3. Ten new rejection cases also passed in reachable and full checking.
All four new programs passed AddressSanitizer O0 with leak detection off.
Runtime passed 464/464. Click's original iter_rows body matched installed
Click in 11/11 cases at O0, O3 and AddressSanitizer O0, including row
identity, lazy overflow, negative padding and allocation bounds. O3 also
matched 31 tokenize cases and 23 expansion and program-name cases.

The installed echo and greeting builds reached the function-local
TextWrapper import at `click/formatting.py:62:5`. Black still stopped at
`blib2to3/pytree.py:243:9`. All 35 CPython references ran. No complete
native CLI ran. Next, distinguish imports of definitions with no
observable initializer from imports that require deferred execution.

## Local import scope and installed source

Resolve a direct function-local import of one declaration from a known
relative sibling only after checking the loaded source and proving the
module and its dependencies have no unhandled initialization effects.
The alias stays in the function. Conditional and effectful imports,
including effects in a dependency, still fail closed. The initial
iterator of a comprehension sees the enclosing binding, then a private
loop target may shadow that binding until the comprehension finishes.
Allow checked installed Python source to use the existing local inference
and sequence iteration rules.

The focused local and installed import matrix passed 20/20 in both
checking modes, including 12 rejections and eight O0 and O3 executions.
Two new iterator fixtures matched CPython at O0, O3 and AddressSanitizer
O0 with leak detection off. Three invalid private targets were rejected
in both modes. Click's option unpacker matched all 12 cases under the
same sanitizer. At O3, tokenize matched 31/31, row generation 11/11,
option unpacking 12/12 and argument expansion 13/13.

Added a 17-case comparison of installed Click wrapping with the original
wrap_text body and unmodified _textwrap.py. The reference completed.
Native compilation stopped at `click/_textwrap.py:26:13` on match with
an offset. The installed echo and greeting builds now stop at
`click/parser.py:124:23` on a guarded optional callback. Black still
stops at `blib2to3/pytree.py:243:9` on the parent assignment loop.
Next, retain the callback across argument evaluation, then support regex
regions with Python string indices and original subject identity.

## Optional synchronous callbacks

Only a proven exact synchronous signature can be called through an
optional value. Retain the loaded target before evaluating the positional
arguments. A missing target raises TypeError after those arguments, and
an argument exception takes precedence. This covers a field whose value
changes through an alias during a call. Keyword binding, wrong arity and
type mismatches remain checked. The type checker accepts the specific
non-callable diagnostic only after lowering the call, including a
terminating operand.

The original callable suite completed all 111 positive fixtures at O0
and O3 before stopping at an older rejection for an optional parameter.
CPython accepts its definition. Kept the function and added a call with
None as a runtime TypeError oracle, alongside the field case. The rerun
of all six runtime errors, four new fixtures and all 230 rejections
passed 250/250 checks, giving 464 distinct checks across the two runs.
The four fixtures passed AddressSanitizer O0 with leak detection off.
The new invalid calls also failed in reachable mode.

At O3 tokenize matched 31/31. Click's installed echo and greeting builds
reached `click/termui.py:73:19` on a substitution with re.escape.
Black remained at `blib2to3/pytree.py:243:9`. The 17 wrapping references
ran but the native build still needed match positions.

## Compiled pattern regions and Click visible truncation

Pattern.search, match and fullmatch now accept pos and endpos, with
keyword arguments bound in Python evaluation order. Preserve the subject,
bound the engine on its original left context, and truncate the right
context for assertions. String indices count code points. Bytes use byte
offsets. Test alternate full matches, absolute captures, end anchors
before a newline, reversed bounds including empty captures, integer
overflow before subject checks, and eight invalid call forms. Boundary
probes use re.ASCII. General Unicode word-boundary escapes remain
unsupported in fixed regexes.

All four new fixtures passed O0, O3 and AddressSanitizer O0 with leak
detection off. The text suite completed its first 68 fixtures at both
levels before a concurrent build timed out on urljoin_query. Running
the same harness from that fixture onward, including four limited-memory
fixtures and 89 rejections, passed 115 checks. Combined coverage was
251 distinct checks. The eight new rejections also failed in reachable
mode.

The original Click _truncate_visible from the complete _textwrap.py
matched installed Click in 10/10 cases at O0, O3 and AddressSanitizer
O0. Each case sweeps cut positions. Tokenize stayed 31/31 at O3. The
wrapping build advanced to the guarded max_lines comparison at
`click/_textwrap.py:85:16`. The installed Click and Black entry
points still stopped at `click/termui.py:73:19` and
`blib2to3/pytree.py:243:9`.

## Literal substitutions with word assertions

For an escaped literal inserted into a fixed pattern, match the original
text with up to one word or non-word assertion on each side. Preserve
missing neighbors, overlap after a rejected candidate, empty strings,
Unicode word characters, group zero and evaluation order. Accept a
checked replacement template, including an immutable module binding.
Keep general runtime patterns and unproven templates outside this path.

The installed Click _mask_hidden_input and the isolated original body
agreed in 18/18 cases. Native comparisons passed 18/18 at O0, plain
native O0, O3 and AddressSanitizer O0 with leak detection off. Both
new fixtures passed O0, O3 and the same sanitizer. Nine rejections
passed both checking modes. Rust runtime and regex tests passed 464
and 16 respectively. The full text harness initially timed out during
a concurrent build. The isolated rerun passed 264/264 checks including
98 rejections.

At O3 tokenize matched 31/31 and visible truncation matched 10/10.
Installed echo and the unchanged Click greeting now stop at the local
getpass import at `click/termui.py:80:5`. Black still stops at
`blib2to3/pytree.py:243:9`. Neither native entry point ran.

## Optional ordering and augmented field updates

Support ordered comparisons involving optional numbers, text or bytes.
Evaluate both operands before reporting unsupported comparisons against
None. Use their actual values for TypeError and preserve an argument
exception. For exact str and bytes fields, keep the original field value
alive across an augmented assignment even when another reference replaces
the field while computing the right-hand side.

Three programs matched CPython 3.14.5 at O0, O3 and AddressSanitizer O0
with leak detection off. Seven invalid programs failed in both checking
modes. The comparison change alone moved the original Click wrapping
failure from the max_lines check to the indent update at
`click/_textwrap.py:168:9`. After the field change the original wrap_text
body and unchanged _textwrap.py matched installed Click on all 17 cases
at O0, O3 and the same sanitizer. These cover indentation, ANSI escapes,
paragraphs, long words and invalid widths.

At O3 tokenize matched 31/31 and masking matched 18/18. Both installed
Click builds still need the local getpass import at
`click/termui.py:80:5`. Black still needs the constructor loop at
`blib2to3/pytree.py:243:9`.

## POSIX getpass and Click hidden prompts

Resolve the standard getpass module at module or function scope.
Preserve the controlling-terminal preference, supplied prompt stream,
echo restoration and warning path for a non-terminal stdin. The native
warning category inherits UserWarning. Test the original hidden_prompt_func
from Click as well as file and in-memory prompt streams, echo characters,
interrupted input, EOF and warning filters.

On Linux, tests/terminal_input.py gave each program synthetic pipes or
a fresh controlling pseudo-terminal. Thirteen pipe and thirteen terminal
comparisons at O0 and O3 plus nine invalid calls in both checking modes
passed 70/70. AddressSanitizer O0 passed 44/44 with leak detection off.
The Click body matched 6/6 at O0, O3 and that sanitizer level. The
tests verify filter behavior and fallback text. Default warning display
uses a short native `getpass.py:99` frame. Exact absolute source paths
and displayed source text remain unverified.

At O3 tokenize matched 31/31, wrapping 17/17 and masking 18/18.
The installed echo and unchanged greeting stop at
`click/termui.py:116:5` because an ordinary local shadows a module
function. Black remains at `blib2to3/pytree.py:243:9`.

## A local with a module function's name

Use the semantic scope of a direct, unconditional assignment or annotated
assignment. The first store must have no prior references, including in
its own right-hand side. Once the local receives a slot, lookups and
calls use the local binding. This also works for a module function with
overloads. Conditional first stores, early reads, global writes, type
changes and calls through non-callable locals remain rejected.

Two fixtures matched CPython at O0, O3 and AddressSanitizer O0 with leak
detection off. Six rejections passed both checking modes. Hidden prompts
matched 6/6 under that sanitizer. At O3 tokenize matched 31/31 and
wrapping matched 17/17. Echo and the unchanged greeting reach
`click/termui.py:118:43` reading type.choices after an isinstance guard.
Black remains at `blib2to3/pytree.py:243:9`. All three references ran,
with no full native CLI execution yet.

Next, keep parent links strong and handle escaped partial instances.
Validate collection with externally retained children and containers.
On the Click path, preserve Choice layout evidence across a compound
type guard and validate prompt construction against installed Click.

## Strong links in parent and child records

The ownership analysis admits a closed component of annotated slotted
records connected by record slots, including optional links, or one
level of exact list or int/string keyed dict holding records. It rejects
unsupported shapes in the component. Descriptors identify the marked
slots and classes. Periodic trials run at marked allocation sites
(starting at 256 records, then accounting for survivors), with a forced
trial after global cleanup. The registry borrows addresses. Trial
deletion subtracts internal owners and visits external roots, including
containers themselves. It completes discovery before mutation and
clears dead slots before releasing their owners.

- 467 runtime tests passed. Weak observers distinguish live external
  roots from dead cycles. Cases include aliased lists and mappings,
  duplicate owners, shallow copying and a 12,000-record chain.
- The full class suite passed 830 checks including 575 rejections.
  Three cycle programs matched CPython at O0, O3 and AddressSanitizer
  O0 with leak detection off. Six invalid programs failed both checking
  modes. The plain-native O0 mapping case also matched. Emitted IR
  showed the class marker, periodic calls and final forced call.
- LeakSanitizer reported a fatal error under ptrace on this host.
  AddressSanitizer results do not establish absence of leaks.
- Tokenize matched 31/31 at O3. Click echo and the unchanged greeting
  stopped at `click/termui.py:118:43`. Black and an installed
  `blib2to3.pytree` component test (11 reference cases) both reached
  the parent assignment loop at `pytree.py:243:9`. No full native
  Click or Black execution yet.

Next, allow only checked parent publication from an initializer and
model missing late slots separately from explicit None.

## Publishing a parent from a checked initializer loop

A slotted initializer may assign itself to a loop child's field after
initializing the iterated collection. Keep the receiver binding and
check the loop, including assertions. A parent exposed before the last
field is initialized can escape through a child on an exceptional exit.
Restrict those late fields to explicitly annotated optional slots on
the class itself and reject derived layouts. Track presence separately
so reads, class patterns and literal hasattr can distinguish an absent
slot from an assigned None. Check annotated stores in a reset hook and
allow a property setter after initialization.

Three publication programs matched CPython at O0, O3 and AddressSanitizer
O0 (leak detection off). Seven rejection cases passed in both checking
modes. A separate imported Parent probe matched the missing-slot
AttributeError at both optimization levels.

Tokenize matched 31/31 at O3. The unchanged Black main module now stops
at `blib2to3/pygram.py:26:1` requiring an explicit or generated
initializer. The installed tree component stops on `list[NL]` at
`blib2to3/pytree.py:65:20`. Its NL alias uses two forward references.
Click echo and greeting still stop on `type.choices` at
`click/termui.py:118:43`. Reference cases ran for all four (10, 11, 16
and 9 respectively). Native builds for these four did not finish.

Record one measured baseline for these new ownership semantics before
further compiler changes. Leave optimizer work behind the CLI gates.
Resume with forward aliases in the tree, inherited initialization from
a symbol map and Choice narrowing after a compound guard.

## Diagnostic report correctness checkpoint

The [application canary](../benchmarks/diagnostic_report/README.md)
uses 102,400 generated records with pinned input and output hashes.
The full Click wheel and source components matched for 12 CPython
reference combinations. Six linked executables across the prior and
current compilers passed all 24 configurations including the Python
controls. All produced the same 11,354,053-byte report. An independent
row check validated every label, mask, score, team count and retained
sample sum. This exercises specific Click components. Full Click and
Black CLI acceptance remains open.

All 105,600 marked records were observed individually per density in a
separate current O3 diagnostic. At 0%, 25% and 100% linked batches,
cyclic record counts were 0, 26,400 and 105,600. Periodic trials removed
0, 19,569 and 92,466 keys. Final collection removed 0, 6,831 and 13,134.
No keys remained. CPython with automatic GC temporarily disabled saw
the same cyclic populations before explicit collection and zero after.
The workload checks externally retained children, lists and indexes
before those roots leave scope. All six O0 AddressSanitizer cases passed
with leak detection off. Enabling LeakSanitizer at full density hit its
ptrace limitation after producing the expected output.

The [evidence](../benchmarks/diagnostic_report/evidence/) includes
three no-cache builds of each executable and source provenance. Compare
fresh processes separately from sustained memory, allocator wrappers
and optimized profiles. Keep uninstrumented release runtimes for timing.

## Measured diagnostic report baseline

See the [results and limitations](../benchmarks/diagnostic_report/BASELINE.md),
[all tables](../benchmarks/diagnostic_report/TABLES.md) and
[raw measurements](../benchmarks/diagnostic_report/evidence/).
On this host, all 576 measured fresh processes matched. At 100% links,
wall medians were 1.446 s CPython, 1.348 s native O0 and 1.158 s O3.
O3 median peak RSS was 17.16 MiB versus 25.98 MiB CPython. All 240
sustained memory snapshots passed. At full linkage O3 post-pass RSS
held at 13.33 MiB from pass 5 through pass 16.

The within-round full-density O3 gap to the current acyclic control
was +290 ms. Allocating trials used 29.91% of CPU in separate diagnostic
links and gprofng attributed 28.48% of samples inclusively to the
collector. Untracked controls made identical allocation requests on
the two revisions. Timing variability was substantial and the profiler
reported sparse ticks. Check longer paired runs, independent instruction
counts and memory diagnostics before relying on smaller differences.

Rank future performance work after the CLI gates. First measure graph
construction, edge lookup and the collector's 85.34 MiB of cumulative
requests under dense linkage. Then measure regex search, StringIO writes
and repeated allocation on both graphs. Preserve identity, external
roots, exception cleanup, masking and wrapping results. Recheck against
the same input, controls and package versions. Do not infer package-wide
speedups from this component workload.

## Five-report repeat series and memory controls

The [diagnostic report](../benchmarks/diagnostic_report/BASELINE.md)
adds 288 measured processes after 12 warmups, each producing five
checked summaries and a checked final report. The original single-run
tables still reproduce byte-for-byte with `analyze.py --primary-only`.
At full linkage the repeated O3 median was 1.222 s per report versus
1.445 s in CPython, with median process peaks of 19.08 and 34.21 MiB.
O3 won 18 of 24 paired rounds. The additional linked cost over the
zero-link tracked/control difference was +280 ms (+176 to +388).
The prior and current acyclic controls remain indistinguishable within
the reported intervals.

Callgrind measured 11.85, 143.41 and 596.86 million inclusive collector
instructions at 0%, 25% and 100% linkage, reaching 11.76% of the full
workload. Instruction share differs from CPU time. Six Memcheck report
runs and both empty-program controls all returned status 40 with one
64-byte possible loss at Rust current-thread setup during stdio startup.
Zero bytes were definitely or indirectly lost. Three full reports left
the same five blocks as a single pass. Preserve the unsuppressed finding
and investigate it separately from the graph work.

Next audit the compiler and runtime from the private parent of BLACK32
through this checkpoint. Stress renamed and relocated equivalents,
negative counterexamples and third-party holdouts before resuming the
unchanged package entry points. Repeat the canary gates after changes.

## Generalization review and two silent errors

The [audit](generalization/README.md) spans the private parent of BLACK32
through `f676baf9`. Its source manifest covers 188 changed files under
`crates/`. I found receiver and slot spelling requirements, an invalid
interpretation of erased methods as binary readers and an older rewrite
that replaced an observable single-pass iterator with a reusable list.

The paired 183 programs include 22 wrong outputs in the earlier build.
Five now execute correctly. The compiler refuses the other 17 at the
relevant checks. A further 18 previously refused programs now run.
On the final build, 87 matched CPython in 342 native runs. Six required
reachable checking. The remaining 96 include 58
guard counterexamples and 38 outstanding coverage gaps. Three of eight
independent package probes ran, all from iniconfig. Keep the paired
evidence and command lines in `docs/generalization/` as a regression gate.

All four tokenize configurations matched 31/31. The unchanged report
workload reproduced all output, sanitizer and lifecycle checks. Preserve
the prior timing series. Neither unchanged Click nor Black has passed
its native build. Recheck both entry points, then address object guards
at `click/termui.py:118`, inherited initialization at `blib2to3/pygram.py:26`
and recursive aliases at `blib2to3/pytree.py:65`. Continue with native
execution and package resolution before optimization.

## Optional mappings, erased iteration and native style output

The compiler now projects a guarded erased value only when its nominal
class is unique. It unwraps the optional outer layer before selecting a
class, stream or text view. Two different imported classes called Item
exercise the distinction. Immediate nullable field reads have a checked
load at that read. They do not establish an enduring field fact across
calls or mutations. A cast to a class still needs a compatible operand.

The erased iterator handles mixed tuple inputs to map(str, ...) and reads
a bytearray through a live cursor. Differential probes caught incorrect
bytearray iteration and length, and a lost str check for StrEnum. Another
probe caught native aborts on a non-string passed to join. Both the tuple
and object join helpers now participate in exception checking. Keep
the failing index, run the Python handler, and test recovery after a
list alias has changed the input.

Membership and indexing of an optional ordinary dict preserve their
different operand orders. The negative paths include an absent mapping,
a missing key and ill-typed writes. This does not cover every dict layout,
including the separate JSON representation. The optional factory checks
also distinguish a local parameter from a name supplied via **kwargs.
A previously obsolete stream rejection is now a positive execution test
covering argument side effects when the method is absent. The reference runner invokes
fixture scripts directly so the main module's package agrees with a Python
script invocation.

### Validation on the frozen sources

- CPython 3.14.5, Rust 1.100.1, Clang 18.1.8. Run
  `tests/unions.py --compiler "$IMRE" --runtime "$RT" --clang "$CLANG"`
  with the pinned interpreter. All 447 checks passed, including 105
  fixtures at both O0 and O3 and 237 expected rejections.
- In separate development runs, all ten accepted optional mapping
  variants matched with O0, O3, full checking at O3 and ASan. Four
  additional forms were refused, including a valid unsupported layout.
  Earlier development runs exercised the corrected bytearray and join
  exception paths in those configurations. ASan covers the generated code.
  The Rust runtime was uninstrumented and leak detection was off.
- Use `tests/real_cli.py` with the same compiler, runtime, Clang and
  `--wheels "$WHEELS"`. The 31 tokenize vectors matched at O0, plain
  native O0, O3 and O0 with ASan. The isolated upstream style body
  matched all 11 cases at O0 and O3. This isolates the implementation
  from package startup. The installed package remains a separate gate.
- With `--opt-level 3 click-style click-prompt click black black-tree`,
  all 50 CPython references ran. All five native builds stopped before
  execution. The installed style and prompt probes reach
  `click/core.py:807:20` (calling a mapping value without a proven
  signature), the README entry reaches `click/decorators.py:225:32`
  (function attributes), Black reaches `blib2to3/pygram.py:26:1`
  (inherited initialization), and the tree probe reaches
  `blib2to3/pytree.py:65:20` (recursive alias). No new speed claims.

Next, prove plain callback identity and metadata through default
arguments and erased signatures. Cover guarded calls through mappings,
recursive aliases and inherited initialization before expanding CLI
execution. Keep the full package gates, the report canary and the
independent generalization corpus ahead of optimizer work.

## Function objects and shortened callback views

A function passed through a signature with omitted trailing defaults
still owns its original Python name, docstring and attributes. The
target collector in `frontend/callables.rs` now records the source
identities behind adapters. `frontend/typing.rs` checks these identities
before granting access through a typed or erased callable. This fixes
a null metadata access seen under ASan when a one-argument view could
refer to either a one-argument definition or a two-argument definition
with a default. Builtins, bound methods, cache wrappers and unknown
targets still need their own proof.

The runtime shares initial function metadata and detaches on writes.
A literal attribute name can identify a list with one inferred element
type from annotated appends. The compiler checks assignments and
rejects incompatible hints, reserved attributes and ownership it
cannot prove safe. The subset covers aliasing, deletion, missing
attributes and reassignment. It does not model an arbitrary function
dictionary. A Python optimization level which strips docstrings is
separate from the native backend optimization level.

Evidence against CPython 3.14.5 with the pinned toolchain and wheels

- `tests/callables.py` passed 505 checks, comprising 131 executions
  each at O0 and O3 and 243 rejections. New durable coverage includes
  12 positive fixtures and seven refusal cases.
- Of 48 development cases, 32 matched in reachable O0 and O3, full O3
  and ASan (128 native executions). Fourteen negative controls were
  refused. Two valid cases were also refused, a nested function
  through a variadic erased view and a custom property named
  `__name__`. ASan covers generated code, with an uninstrumented Rust
  runtime and leak checking disabled.
- All 50 CPython references for `tests/real_cli.py --opt-level 3`
  with the five installed or README probes ran. Native builds still
  stop at the same locations as the preceding checkpoint, including
  `click/core.py:807:20` and `click/decorators.py:225:32`. No native
  execution of these five probes, fresh canary results or speed
  claims here.

Next, check guarded calls after storing functions in object-valued
mappings, then exact argument binding, record ownership in function
attributes, recursive aliases and inherited initialization. Preserve
the unmodified installed and README entry points as acceptance gates.

## Guarded calls through boxed objects and quoted casts

A value can carry a synchronous nullary provider through `Any`,
including in a mutable mapping. For this subset the compiler knows
every stored target. It checks signatures, adapters, captured receivers
and result boxing in `frontend/callables.rs` and `frontend/typing.rs`.
Runtime function records have a separate provider flag, preserved
across attribute updates. Projection checks the live kind and flag.
A record whose concrete result needs boxing shares its source identity
with the adapted entry. No Python dispatch or unchecked signature cast
is involved. Closures, bound receivers, incompatible unions, and
unknown or nonzero required arity are outside this proof.

In early differential runs six programs compiled with a wrong false
`callable` predicate. The union checker had incorrectly treated a boxed
object as incapable of containing a function. All six now exercise the
dynamic check. Flow facts survive assignment only for known sources,
expire on replacement and intersect at joins. The first guarded read
of a particular field can pass through a resolved `typing.cast` with
a quoted annotation. The checker identifies the read by its syntax
range. An intervening effect, property, other receiver or second read
does not inherit the proof.

- CPython 3.14.5 development matrix of 76 programs. 46 matched in
  reachable O0, reachable O3, full O3 and reachable O0 with ASan
  (184 runs, Rust runtime uninstrumented, leak checking disabled).
  All 25 rejection controls were refused. Five valid programs still
  fail closed, covering a concrete result through a typed callable
  parameter, iteration over function tuples, identity between unknown
  boxed values and two unprojected optional callback outputs.
- `tests/callables.py` passed 533 checks. All 140 programs matched
  at O0 and O3 and 253 negative checks were rejected. This includes
  nine new positive fixtures and ten new rejection controls.
- The runtime library suite passed 470 tests serially. A one-CPU
  run previously missed a one-second child-process timeout. The
  unmodified test passed in the serial rerun without CPU pinning.
- Seven probes in `tests/real_cli.py` completed 70 CPython cases.
  The new installed Click probes exercise 11 default lookup cases
  (disabled calls, replacement, exceptions) and 9 invocation cases
  (command forwarding, binding errors and nested contexts). Native
  compilation stops at `click_default.py:27:32` (dictionary layout)
  and `click_invoke.py:9:21` (optional field access). Style and prompt
  now reach argument expansion at `click/core.py:911:20`. The README
  entry still stops on function attribute storage at
  `click/decorators.py:225:32`. Black and its tree probe stop at
  `blib2to3/pygram.py:26:1` and `blib2to3/pytree.py:65:20`.
  Zero native executions of these probes. No new timing claims.

Next priorities are writable dictionary aliases and optional receiver
ordering, recursive record annotations and inherited initialization,
function attribute ownership, and checked packed calls. Keep the real
entry points and unchanged baseline canary as acceptance tests.

## Optional field lookups, callable identity and dictionary owners

A boxed callable can compare by identity with a known function or
callable in either operand order. The runtime checks the current object
kind and compares the underlying record. This operation neither invokes
nor projects the function. Identity between arbitrary boxed values
remains unsupported. Optional record reads now check for absence before
evaluating method arguments. The normal path evaluates the receiver once.
Special attributes that can exist on None require their own rules.

For `dict[str, Any]` the annotation alone cannot choose storage.
A parsed object has a different representation from a live dictionary
that holds callbacks. During discovery, `frontend/documents.rs` and
`frontend/inference.rs` propagate writable uses back to the responsible
literal, field, formal or return. The alternatives of a conditional
supply possible owners, never evidence of an exact value or type.
Nonempty read-only literal data can continue to use the same reader
as parsed JSON. The final checker still validates every store, argument
and return, without copying aliased data. A fully annotated wrapper may
perform the only write through a class field. Skipping such bodies had
made a field alias depend on the presence of unrelated functions in
full checking. Include field-bearing graphs in discovery.

- An intermediate development matrix, before that last field fix,
  covered 74 programs. 59 matched in all four modes, 15 were refused.
  Those refusals include valid unsupported forms, such as mixing
  a live and parsed reader, writing through a parsed alias, arithmetic
  on an unprojected JSON value and a shared mutable default.
- On this revision all 15 added positive fixtures plus eight additional
  programs matched CPython 3.14.5 at reachable O0/O3, full O3 and
  reachable O0 with ASan, 92 native executions. Two additional controls
  were refused for parsed and invariant typed mapping arguments.
  The Rust runtime was uninstrumented and ASan leak detection disabled.
- `tests/json_records.py` passed 143 checks including 57 rejections.
  The reference runner previously tried to patch a removed BOOTSTRAP
  variable. It now copies the CPython compatibility package beside
  scripts in a separate project, outside the native module root.
  The former negative case with an unused setter is now a supported
  formal. A positive fixture uses the setter through an alias and the
  replacement rejection exercises an actual parsed object.
- The callable suite matched 148 preexisting or added execution
  cases at both optimization levels before stopping at a former
  rejection. A sweep of all 257 negative cases found precisely nine
  unguarded reads of optional receivers now compile. The original
  sources, including global mutation and receiver shadowing, all
  produced CPython's exact output, final exception line and exit
  status in four modes ([raw comparison](real-cli/guard-errors.jsonl)).
  Moved these unchanged sources to runtime-error checks.
  The replay passed 18 native error executions and all 248
  rejections. Combined coverage was 562 checks in two stages, without
  rerunning the unaffected programs.
- `tokenize` matched 31/31 cases at O0, plain-native O0, O3 and
  ASan O0. Seven installed or README probes ran all 70 CPython
  references. Default lookup and invocation now reach the same
  `click/core.py:911:20` argument expansion error as style and prompt.
  The Click README remains at `click/decorators.py:225:32`, Black
  at `blib2to3/pygram.py:26:1` and its tree test at
  `blib2to3/pytree.py:65:20`. No native executions of these probes.
- The [canary replay](real-cli/mapping-canary.json) used the original
  pre-collector tools and interpreter. The manifest, reference,
  independent row audit, sanitizer results and lifecycle table were
  byte-identical to the [pinned baseline](../benchmarks/diagnostic_report/BASELINE.md).
  All 24 output checks and six sanitizer runs passed. At 100% density
  periodic collection released 92,466 objects, the final trial
  released 13,134 and no observed keys survived. The changed compiler
  used its development runtime for correctness, so these runs cannot
  be compared to the release-runtime timing samples.

Next priorities are recursive record aliases, precise union dispatch,
immutable integer sets and inherited initialization for grammar records,
then checked indirect argument expansion and function-owned metadata.
Keep the pinned sources unchanged and require actual matching executions.

## Recursive aliases, record access and assertion arguments

`typing.Union` can describe distinct fixed records by bare forward
names. The declaration remains subject to the inert-expression checks
in `modules/type_aliases.rs`. The loader follows referenced type
positions in the alias's own module (`Reachable::union_layouts`), even
when a caller constructs only one arm. A string in `Literal`, an
unreferenced alias and an unused method do not request a layout.
`Types::exact_record_arm` limits this to declared unions of concrete
slotted records with no overlapping concrete descendants, data class
machinery or custom truth protocol. It does not change list variance.

All record arms share a tagged owner. Matching the descriptor in
`frontend/dispatch.rs` selects the actual slot or property in
`frontend/properties.rs`. The receiver is evaluated once. An assignment
computes the right-hand side first, and a failing expression skips
evaluation of the target. Tests include three different offsets,
accessor effects and failures, a read-only property, two modules with
the same class names, and parent pointers across collection trials.
One case retains a list through 1,400 other trees, checks duplicate
references, then empties it with an independent dictionary still live.

`Checker::ordinary_exception` preserves the actual message object in
`AssertionError.args` on the failure edge only. The same representation
is used by explicit exceptions. A list mutated after its handler exits
therefore still changes the exception's text. Unsupported payloads
including arbitrary custom string conversion still fail checking.

- [Focused evidence](real-cli/alias-assertions.jsonl) records 47 programs.
  34 matched CPython 3.14.5 in reachable O0, O3, ASan and all-definitions
  O3. Four more matched the three reachable builds while full checks
  rejected deliberate dead `globals()` calls. Nine were refused in both
  modes. That is 148 matched native executions. ASan checks generated
  code, without leak detection or Rust instrumentation.
- Six additional runs of the integer-message fixture plus
  `print("done", __debug__)` matched with ordinary flags, Python
  `-O` and `-OO` at each of native O0 and O3. Both native optimization
  levels preserve assertions by default.
- The full O0/O3 suites passed 476 union checks, including 246
  rejections, and 191 exception checks, including 57 rejections.
- The installed Black tree probe passed its 11 CPython references.
  The native build advanced from `blib2to3/pytree.py:65:20` to
  `pytree.py:459:36` at `Optional[frozenset[int]]`. It did not run.

Gaps include runtime use of a typing union as a class test, chained
aliases outside this subset and arbitrary assertion payloads. Next,
test exact immutable integer membership and the installed tree program,
then work on module-level initialization, callable argument expansion
and metadata. The unchanged Click and Black entry points remain the gates.

## Immutable integer sets and the installed Black tree driver

`frozenset[int]` has a distinct read-only type. Exact integer lists
and set displays build an owned table with the same key semantics as
an integer set. A typed empty constructor and an existing frozen owner
also work. Copies preserve identity, while clearing a source list has
no effect on the keys. The compiler uses the readable set element for
length, truth, membership, iteration and sorting. Mutable operations
still require a writable type. `frontend/function_caches.rs` routes
direct, saved and returned membership methods through the same
receiver-first adapter for frozen strings and integers.

- The [two-stage comparison](real-cli/frozen-sets.jsonl) started with
  44 cases. Twenty matched four builds and 24 were refused. The common
  adapter then fixed all four direct or contextually typed predicate
  misses. Those four plus five additional cases matched in O0, O3,
  all-definitions O3 and ASan. Five more were refused in both modes.
  The compiler hashes distinguish the two stages. These are
  correctness checks with the development runtime.
- Eight durable fixtures in `tests/fixtures/containers` and
  `tests/fixtures/callables` matched all 32 builds, including 24,000
  wide inputs, duplicate keys, evaluation order, retained receivers
  and exceptions. The generic oracle stops on an uncaught CPython
  exception, so the four final negative fixtures in `tests/unions.py`
  were checked separately. Both attempted writes raised AttributeError
  in CPython. Mismatched element and callback signatures both printed
  False. Full and reachable checking refused all four.
- `cargo test --locked --offline -j1 -p imre-runtime --lib --
  --test-threads=1` passed all 472 tests. Weak observers verify retention
  of the first equal wide key and its release. Another test roots two
  distinct cyclic record layouts through a dictionary, removes the
  direct parent edge and finally releases the dictionary. Both records
  survive the indirect root and both become unreachable on release.

The first O3 retry got past `pytree.py:459`. The local copy test passed
a variable inferred as `list[Leaf]` to an invariant `list[Node | Leaf]`
parameter. Annotating that one local in our driver kept the executable
instructions, constants and all 11 CPython case results identical. The
installed source is unchanged. The original unannotated program is still
a valid Python gap. The revised driver reached
`blib2to3/pgen2/token.py:82:22` on `list(globals().items())`. No native
tree cases ran. This driver is separate from the full Black CLI.

Still unsupported here are arbitrary iterable inputs, heterogeneous keys,
mixed numeric lookups such as True in an integer set, general set algebra
and exact representation. Next, check observable module snapshots and
inert forward annotations, then re-run the installed programs. Preserve
the release timing baseline independently of these functional runs.

## Exact-class namespace snapshots and forward references

`frontend/namespace_items.rs` recognizes a top-level list snapshot of
the current globals, locals or vars items only when the loop observes
an exact int, bool, float or bytes class. Both fresh target names must
be dead outside the body. The checker enumerates only a side-effect-free
prefix of known assignments, disjoint literal containers and selected
sealed imports. The native list captures each matching value in insertion
order before the first body effect. This preserves repeated values under
different names and keeps bool separate from int. The loop body and calls
still go through normal checking. A live view, dynamic initializer,
rebinding, subclass test or observable target requires a different proof.
Bare `Final` infers storage from the initializer.

`modules/type_aliases.rs` parses a restricted quoted expression without
evaluating the referenced object. Ordinary `Optional[T]` uses the same
inert hash check as a union. Even `Optional[T,]` must be refused because
the tuple is an actual subscription argument. The reachability walk
follows qualified union arms in the defining module, including a class
that is never directly constructed. This does not implement runtime
alias reflection, arbitrary subscriptions or metaclass side effects.

[Comparison records](real-cli/namespace-aliases.jsonl) use CPython
3.14.5, both checks, reachable O0/O3, full O3 and reachable O0 with
AddressSanitizer. The Rust archive was not instrumented. Counts below
include reruns across compiler revisions.

| Stage | All four matched | Both checks refused |
| --- | ---: | ---: |
| Namespace snapshots | 25 | 14 |
| Quoted types and deferred import | 9 | 12 |
| Optional and cross-module alias cases | 16 | 10 |
| Committed positive fixtures | 6 | 0 |

A future-annotations import initially failed and is covered again after
the fix. These 56 matches represent 224 native executions. Separately,
both checks refused all 12 malformed forward references, all 11 invalid
optional declarations and ten committed negative fixtures. Some refused
programs are valid Python. For example, lookup through a hook and use of
an alias as a runtime value still need a live object implementation.
Use `tests/unions.py` for the durable fixtures. The other records contain
source hashes and outcomes of development probes.

On the installed Black tree import at O3 the failures moved from
`token.py:82` through the path and label aliases in
`blib2to3/pgen2/grammar.py` to its line 228 dynamic module lookup.
All 11 CPython references ran. At the quoted-type step the unchanged
Click example and full Black entry ran 9 and 10 CPython references.
Their O3 builds still stopped at `click/decorators.py:225:32`
(function-owned list) and `blib2to3/pygram.py:26:1` (inherited
initialization). No native package cases ran in those three gates.
Next, check finite attribute selection, function list ownership and
inherited initialization. Keep the timing baseline unchanged.

## Finite module lookup and dictionaries populated by indexed stores

The installed Black 26.12.0 dependency now builds its operator and token
tables natively. The new `black-grammar` gate imports
`blib2to3.pgen2.grammar.opmap` and `blib2to3.pgen2.token.tok_name` from
the pinned wheel. All 11 CPython 3.14.5 comparisons matched in each of
reachable O0, plain-native O0, O3 and ASan O0. They cover 49 operator
entries, 70 token names, aliases, mutation, misses and individual
lookups. The [raw results](real-cli/black-grammar.jsonl) record wheel
hashes, compiler and runtime digests, status and output. Our first
driver reused an int local for an optional result of get(). That valid
program still fails fixed-layout checking. The final driver uses a
separate local. The installed package is unchanged.

- `frontend/literals.rs` follows a single literal through splitlines()
  and fixed-width split() unpacking. It limits the input to 65,536
  bytes, 128 possible lines and 16 columns. Consecutive boundaries or
  a trailing boundary can add an empty string to the proof. Runtime
  iteration, Python whitespace and arity errors remain observable.
- `frontend/source_modules.rs` requires a static source module and up to
  128 known non-dunder names. All must resolve to unrebound scalar
  values of one layout defined by that module. Selection reads real
  globals and evaluates the receiver, name and optional default once
  in order, including a default that reassigns the selector.
- `frontend/inference.rs` and `types.rs` use a first indexed store to
  infer an empty module dictionary's layout when the key or value
  requires checking the loop body. Hints are keyed by module and
  operand range. Conflicts invalidate a hint. Every store is checked.
  Aliasing before insertion, function-local inference and arbitrary
  attribute hooks remain limited.

[Development comparisons](real-cli/finite-lookups.jsonl) include reruns
across revisions. Every match includes reachable O0/O3, full O3 and
reachable ASan O0. Only generated code was instrumented, with leak
detection off. Refusals include valid programs outside the subset.

| Stage | Matched all four | Refused by both checks |
| --- | ---: | ---: |
| Finite selection | 4 | 10 |
| First store and independent station readings | 13 | 15 |
| Selection after inference changes | 18 | 9 |
| Durable cases in `tests/unions.py` | 4 | 6 |

The separate Black tree gate ran 11 CPython references. Its O3 build
advanced from `blib2to3/pgen2/grammar.py:228:15` to the local relative
import at `blib2to3/pytree.py:29:9`. No native tree cases ran. The
complete CLI remains open. Preserve conditional import timing, address
inherited initialization and check callable ownership next.

## Function-owned lists of records

`frontend/typing.rs` gathers candidate list item layouts from explicitly
annotated parameters before return inference. `frontend.rs` discards this
first round and rebuilds it from settled signatures before final body
checking. A candidate does not authorize a write. Ambiguous appends
still fail, including an extra writer in a later definition.

The ownership proof visits optional and union members, lists, sets,
plain dictionary keys and values, and fixed tuple fields. It checks
every concrete subclass of a record item. A signature alone cannot
prove what a callback captures. Opaque owners and callbacks remain
outside this proof. The runtime must account for possible paths back
to the function before accepting those cases.

[Comparison records](real-cli/function-records.jsonl) contain 38 cases
at this revision. All ran on CPython 3.14.5. Both check modes accepted
24 that then matched in reachable O0/O3, full O3 and reachable ASan O0
(96 runs, uninstrumented Rust archive, leak checks off). Both refused
14, including valid code using weakref.ref or del on a record local.
Three weak-proxy probes independently observe the record through the
function list, removal, an alias or repeated calls. The committed
`tests/fixtures/callables/function_records.py` combines a weak observer,
an alias, a dictionary of lists and a reader with inferred return.
Its conflicting-writer control is in `tests/callables.py`.

Click's unchanged example ran nine CPython references. At O3 the
first failure at `click/decorators.py:225:32` moved from unknown list
layout to `click.core.Parameter.opts` and then to its optional
`callback` field. No native CLI case ran. The default and invocation
drivers also need argument forwarding at `click/core.py:911:20` as
observed with the first list inference change. Test actual back edges
and aliases before expanding callable ownership.

## Plain subclasses with inherited initialization

In `classes.rs`, adding an annotation without a value no longer requires
a custom initializer on an ordinary single-base subclass. The base
constructor still runs. Each additional supported scalar or optional
scalar has independent presence storage, even after the constructor
returns or exposes the instance. A later store evaluates its value
before publishing presence. The inherited fields retain their offsets.
A further subclass, a conflicting descriptor, a default value or an
unproved additional container layout still requires a different proof.

`frontend/unittest_setup.rs` shares presence checks with the existing
field, assignment and pattern paths. It also handles constant names for
getattr, setattr, delattr and direct deletion on these new fields. All
getattr arguments, including the default, run before testing presence.
Deletion drops the old owner and leaves a safe, inaccessible word.
`frontend/inspect.rs` prevents bypass through static reflection.

An early implementation returned the qualified name of the class in
missing-attribute errors from imported modules. CPython 3.14.5 uses
the short name for an ordinary instance and the qualified owner for
a missing slot descriptor. Both direct and proxy failures reproduced
in all four modes and were corrected. [Comparison records](real-cli/inherited-presence.jsonl)
include these two earlier failures at the end, with the two compiler
hashes separated by run headers. The following counts use the corrected revision.

| Group | Matched all four | Both checks refused |
| --- | ---: | ---: |
| Separate modules and weak observers | 7 | 5 |
| Plain inheritance and counterexamples | 13 | 11 |
| Stores, effects, early publication and deletion | 13 | 4 |
| Explicit None and independently present fields | 4 | 0 |

All 148 native comparisons matched CPython, using reachable O0/O3, full
O3 and reachable ASan O0. The Rust archive was uninstrumented and leak
detection was off. Valid rejected forms include checking an optional
integer against None with ==, dynamic names from a dictionary,
augmented assignment, AttributeError.name and .obj, and vars().
The committed cases use `tests/classes.py`.

The unchanged Black O3 gate ran all ten CPython references and advanced
from `blib2to3/pygram.py:26:1` to the custom iterator at
`blib2to3/pgen2/driver.py:80:5`. The declaration alone does not prove
that the loop in Symbols.__init__ works. No native Black CLI case ran.
Next check the actual iterator protocol, dynamic attribute storage and
conditional imports. Preserve the existing performance measurements.

## Function metadata and callback cycles

A function can own a private list through its attributes. An element
can in turn own the function through a callback, including through an
optional field, a second function, another container or an object box.
The previous static ownership restriction prevented this class of
programs. The implementation now accounts for those references.

* `frontend/typing.rs` checks consistent element layouts and the
  supported owning edges. `types.rs` and `llvm.rs` describe private
  list ownership and emit collection points before stores and after
  global cleanup.
* `objects/typing.rs` registers the distinct metadata descriptor on
  the first list assignment, keeping other attributes and defaults.
  `objects/records/cycles.rs` follows actual record, union, boxed value,
  list, dictionary value and callback context edges iteratively.
  Collection cuts designated links only after accounting for owners.
  External references to children and shared lists must keep them
  live. Opaque resources may conservatively retain a graph. Ownership
  through arbitrary set elements and dictionary keys remains restricted.
  The collector makes no promise about CPython's collection schedule.

[Function tests](real-cli/function-cycles.jsonl) contain 32 programs.
25 matched CPython 3.14.5 in reachable O0/O3, full O3 and reachable
ASan O0, for 100 native executions. Both checks refused seven. Among
the gaps is a valid program storing a bound method. Giving a bound
method its own arbitrary attributes is a different case and fails in
Python too. `tests/callables.py` now includes mutual ownership, bad
owners and incompatible callback results.

All 474 runtime library tests passed serially. Two added tests check
nested list aliases, callback records and an externally held child.
[Memcheck records](real-cli/function-memcheck.jsonl) include the
Rust tests and controls plus three native O3 programs covering
explicit deletion, cleanup and a mutual ring. Each native result
matched CPython before and under Valgrind 3.24.0. No definite or
indirect losses were reported. The nonempty runs also reported 64
bytes possibly lost in Rust thread creation, including an unrelated
float test. The empty harness did not. The unsuppressed runs with
that diagnostic exited 40. Native runs retained 132,101 reachable
bytes. ASan covered the generated code with leak checks off and an
uninstrumented Rust archive. These results cannot establish leak freedom.

All nine Click greeting references ran on CPython. Native O3 advanced
at `click/decorators.py:225:32` from the callback field to the
ownership check for Parameter.type. No native CLI case ran.
Check class values and the provenance of forwarded functions next.

## Forwarded function owners and class values

The remaining attribute ownership failure in Click crossed
`Parameter.type` and `Path.type`. The bare class value already uses
the string owner representation (word kind 11). The static traversal
in `frontend/typing.rs` now admits that representation, including
nested optional fields. This says nothing about whether a subscripted
type annotation has a supported runtime layout.

An identical callable signature need not mean identical ownership.
`callables.rs` accounts for direct inputs in each caller's argument
order. Taking the function as a value, constructing an instance or
exposing an underlying cached callable prevents the corresponding
direct input proof. `ir/callable_origins.rs` follows copies and all
possible local writes through scoped statements and across direct
callers. Its worklist needs a known source and every dependency
resolved. Unknown inputs and ungrounded cycles stay unproved.
Both metadata and wrapper owners use this analysis.

[Comparisons](real-cli/callable-origins.jsonl) use CPython 3.14.5,
reachable O0/O3, full O3 and reachable ASan O0. Leak checking was off
and the Rust archive was uninstrumented.

| Programs | Exact in all four | Both checks refused |
| --- | ---: | ---: |
| Forwarding, aliases, branches and reordered inputs | 9 | 12 |
| Bare and parameterized class values | 1 | 6 |
| Replayed callback ownership cases | 11 | 3 |
| Optional values, tuples and other class owners | 7 | 1 |

The 112 native executions include a chain of twelve helpers. Refusals
include mixed plain and bound inputs, overwritten aliases and an
incompatible string field. Valid indirect flows, storing a bound
method in a container and annotations such as `type[str]` remain
gaps. Six regression cases in `tests/callables.py` and its fixtures
match the compared programs byte for byte.

[Canary replay](real-cli/function-canary.json) ran the original
pre-collector tools and interpreter with the new compiler and
development runtime. All 24 application checks, six sanitizer runs
and three lifecycle densities passed. The manifest, reference, row
audit, sanitizer record, lifecycle table and 11,354,053-byte report
match the pinned baseline byte for byte. At 100% density, 92,466
periodic and 13,134 final drops left zero observed keys. This
correctness run supplies no new release-runtime timing measurements.

Nine CPython greeting cases completed. Click O3 advanced to
`click/decorators.py:235:12`, where the expression checker could
not read the typing module alias in a runtime guard. No native
greeting case executed. Check resolved imports and local shadows next.

## Runtime reads of typing.TYPE_CHECKING

`frontend.rs` supplies False for an already resolved TypeChecking
intrinsic with a static namespace root. The lookup goes through
`Checker::resolve`, so alias spelling, an unrelated attribute and
the binding of a comprehension variable stay separate. The change
leaves branch selection and import initialization checks in place.

[52 comparisons](real-cli/typing-guard.jsonl) cover 28 initial
programs, 14 import graphs and ten additional control-flow or
shadowing cases. 23 matched CPython 3.14.5 in reachable O0/O3,
full O3 and reachable ASan O0. One more matched in all three
reachable modes. Full checking rejected the unresolved reveal_type
in its unreachable body. The 95 native executions include nested
package paths, an alias re-export, effects on either side of a
boolean operator, a captured receiver and a same-named local
attribute. ASan used an uninstrumented runtime with leak checks off.

Both modes rejected 28 programs. Mutation through another module,
a late import and a read during partial initialization must never
silently produce a false value. Valid unsupported cases also include
local imports, a flag used as a default, several shadowing assignments,
and ordinary source modules defining their own TYPE_CHECKING = True.
The analyzer reserves that spelling even in unrelated modules.
Eight of these cases now run through `tests/declaration_imports.py`.

The unchanged Click greeting passed nine reference executions and
the O3 compiler reached `click/decorators.py:243:13`. Unpacking a
reverse string partition lacked a native triple. No native greeting
case ran. Check overlapping delimiters and pending-exception cleanup
before addressing the constructor's live keyword mapping.

## Reverse partition of strings

`frontend/text.rs` binds one positional-only string separator and
returns the same three-string tuple shape in either direction.
`TextOperation::Partition` carries the direction through the effect
contract and LLVM lowering. `objects/text.rs` shares delimiter
validation, Unicode splitting and owner transfer. The original
forward ABI is unchanged. The new reverse entry uses the last
occurrence, including overlapping matches, and retains an unmatched
source on the right. Failure leaves the zeroed tuple safe to drop.

[Four-mode results](real-cli/reverse-partition.jsonl) cover 14
programs. Eight produced CPython's exact results in reachable O0/O3,
full O3 and reachable ASan O0 for 32 native comparisons. They cover
90 source and separator combinations, combining marks, NUL bytes,
emoji, user-defined methods with the same name, JSON values,
destructuring, removal of the receiver's owner while evaluating the
separator, and repeated argument and empty-separator exceptions.
ASan checked generated code with leak detection off. Six programs
were refused in both checks, including calls with wrong arity,
keyword or type. Calling through the str descriptor and reverse
partition of bytes remain unsupported. Four fixtures and four
argument checks are in `tests/text.py` and its fixture directory.
The larger text and callable regression runs are tracked separately.

All nine Click greeting cases ran on CPython. The O3 compiler now
reaches `click/decorators.py:248:15` and reports unsupported argument
unpacking when a nested function calls a captured class with a live
keyword dictionary. Independent reductions work with a direct class
parameter and with an explicit non-None assertion inside the nested
function. Check the lifetime of the outer narrowing fact before
propagating it to a closure. No native greeting case ran.

### Stable optional captures after initialization

The text regression suite on `0623465f` passed all 276 checks,
including 102 expected rejections. The larger callables, classes and
unions runs are separate.

A nested factory call with a keyword dictionary lost the proof
that its captured class was present. In `analysis.rs`,
`stable_enclosing_binding` now permits several earlier assignments
when a presence fact holds at a direct nested definition. The check
excludes later bindings, deletions and nested nonlocal declarations.
`frontend/local_functions.rs` preserves the original optional slot
and grants only the proven scalar, class or callable payload to the
nested read. It does not implement general writable closure cells.
The check can conservatively lose a fact even for an unrelated
deletion, handler or some definitions inside branches.

[Capture results](real-cli/optional-captures.jsonl) cover 57
programs. All 32 accepted cases matched CPython 3.14.5 in reachable
O0/O3, full O3 and reachable ASan O0, for 128 native comparisons.
These include reordered, duplicate and unexpected keyword cases,
escaped callbacks, earlier stores, shadowing, and five weak-proxy
cases with scoped release, mutation and repeated construction. ASan
covered generated code with leak checks off. Both check modes
refused 25 programs, including later stores, a nonlocal writer,
deletion and missing proofs. Open gaps include generic factories,
some subclass signatures and callable captures with other escaping
state. Four fixtures and six refusal checks are in the callable suite.

All nine unchanged Click greeting cases ran on CPython. O3 now
passes the unpacking site at `click/decorators.py:248:15` and
reports `expected str, got str | Callable[..., Any]` at 248:24.
The branch that moves a callable into a different variable then
clears the name needs a join with the branch retaining an optional
string. No native greeting case ran.

### Optional union facts at normal exits

An initialized local containing a nullable tagged union can keep a
narrower nullable member when one normal exit sets it to None and
the other proves that member. `frontend/assignments.rs` merges two
explicit facts. A missing fact or an unassigned exit loses the
refinement. `types.rs` checks for an exact stored tag before allowing
this projection. `frontend/local_functions.rs` carries the same fact
through a stable capture without changing the frame layout. A read
still has to exclude None before using the member as present.

[Branch and capture results](real-cli/nullable-joins.jsonl) compare
43 programs. At `f0773110`, only the two boolean controls were
accepted. Now 29 matched CPython 3.14.5 at reachable O0/O3, full O3
and reachable ASan O0, for 116 native comparisons. These include
escaped callbacks, branch reversal, local aliases, a loop exit,
large integers, empty strings and bytes, and a surviving instance.
ASan covered generated code with leak detection disabled. Both
checks refused 14 programs. These include missing proofs, later
stores and exception paths where the callable can still reach the
read. There are conservative refusals too, including a valid
later string store, some compound conditions and float unions. Six
accepted programs and five counterexamples are in the union suite.

All nine unchanged Click greeting cases ran on CPython. The O3
build now accepts the name argument and stops at
`click/decorators.py:248:53` with
`expected list[click.core.Parameter], got object value`. The value
can come from a mutable keyword dictionary or the empty-list
fallback. Recovering a concrete list layout needs a proof of the
data source and its aliases. No native greeting case ran.

### Synchronous fixed-class iterators

The earlier callable suite on `0623465f` passed 583 checks,
including 255 rejections, at O0 and O3. The class and union runs
are separate.

`classes.rs` validates the receiver-only, typed, synchronous
`__next__` protocol. `modules/reachability.rs` retains implicit
pulls. `frontend/records.rs` resolves the declared return of an
ordinary `__iter__` as a class with that protocol, including
quoted declarations and Self. Its body is checked normally.
Acquisition can return the same object or another iterator.
`frontend/itertools.rs` calls the method directly for required
next, preserving the original StopIteration. A default is evaluated
before the pull. `frontend/pipelines.rs` catches StopIteration around
the pull alone, keeps readiness separate from a None item and ends
the temporary source's ownership after acquisition. A later call
can succeed even if an earlier one signaled exhaustion.

[Iterator results](real-cli/fixed-iterators.jsonl) include 50 programs.
All 38 accepted programs matched CPython 3.14.5 at reachable O0/O3,
full O3 and reachable ASan O0, for 152 comparisons. These cover
replacement iterators, nested loops, shared zip inputs, tuples,
defaults, exceptions from acquisition and consumers, and weak
observers with a temporary or externally owned source, break and
exception exits. ASan covered generated code with leak detection
off. Both checkers refused 12 cases including contradictory
annotations, extra parameters, a stored bound special method,
asynchronous or generator methods and an escaping generator
expression. Ten fixtures and four rejection checks are in
`tests/iterator_pipelines.py` and its fixture directory.

All ten Black reference cases ran on CPython. The unchanged O3
entry gets past the declaration at
`blib2to3/pgen2/driver.py:80:5` and stops at
`pytokens/__init__.py:38:1`, where an integer enum has explicit
values and methods. This establishes declaration progress only.
No native Black case ran.

### Integer enum members, methods and display

`classes/enums.rs` shares canonical integer rows across explicit
nonnegative literals, aliases and auto(). The next automatic value
uses the largest predecessor. The existing integer column restricts
this subset to 0 through 65535. Single leading underscores do not
make members private. `classes.rs` allows ordinary checked methods.
The compact representation flag requires an exact proof that repr
uses the declaring class name, a dot and the canonical member name,
with no extra evaluation or formatting. Other custom representations
are refused. No package name or member ordinal selects behavior.

`frontend/records.rs` uses the existing value lookup for integer
enums. `frontend/stdlib.rs` formats the integer for supported
non-repr fields. `llvm/truthiness.rs` recognizes the canonical zero
member, including in an optional slot. In
`crates/imre-runtime/src/objects/string_enums.rs` the nominal display bit
is separate from the repr bit, and the low-level integer comparator
uses tagged numeric values. The full runtime suite passed 475 tests,
including a check that 10 sorts after 2 and that overriding repr
does not change str. High-level sorted() on an integer enum list
remains unsupported.

[Enum evidence](real-cli/integer-members.jsonl) covers 66 programs.
All 33 accepted programs matched CPython 3.14.5 at reachable O0/O3,
full O3 and reachable ASan O0, for 132 comparisons. ASan checked
generated code with leak detection off. Both check modes refused
33 cases. These include four complete-module clients and controls
with a different display prefix, additional side effects, custom
conversion and unsupported values. Gaps include negative integers,
lookup by bool, indexing, arithmetic and some numeric padding.
Six fixtures and seven rejection cases were added to the class tests.

Of those programs, two clients import the original TokenType class
body extracted from the pinned pytokens 0.4.1 wheel through a new
package and re-export. They exercise all 28 members, operator tests,
token-name conversion and display. Four clients of the complete
unchanged module pass CPython but fail both checks at the reserved
builtin name guard. The module defines its own IndentationError.
These are distinct from whole-module native execution.

All ten Black CPython cases ran. The unchanged O3 entry passes the
integer enum declaration and stops at
`blib2to3/pgen2/pgen.py:321:9` with
`a field initializer must write fields directly`. The helper pulls
into a local, skips items in a loop and unpacks fields. Prove its
reads and writes on all normal exits before adjusting the layout.
No native Black CLI case ran.

### Initializer helpers with local work and fixed unpacking

`classes.rs` records the physical fields available at an unconditional
receiver-only call. `classes/init_hooks.rs` checks the right hand side
before adding any unpacking targets. Local stores and loops can prepare
values, but a loop alone establishes no fields. A normal override must
initialize the same fields and respect the base call's read boundary.
Generator bodies do not execute at method call time and cannot serve
as initializer hooks. Receiver-independent value hooks keep their
separate literal contract.

[Constructor evidence](real-cli/initializer-locals.jsonl) records 57
programs. The 22 accepted programs matched CPython 3.14.5 in 88 runs
across reachable O0, reachable O3, full O3 and reachable ASan O0.
These include input exhaustion, repeated calls, nested unpacking,
a renamed receiver and a subclass calling the parent helper. ASan
covered generated code with leak detection disabled. Both checkers
refused all 29 safety or unsupported-shape controls, including premature
reads in loops and overrides, receiver aliases, incomplete writes,
rebindings, and generator overrides. Six more valid programs are still
refused, including missing layout entries and an iterator field.
The class suite now contains nine positive and eleven negative fixtures
replayed against these inputs.

The unchanged Black O3 gate ran ten CPython cases. It got past the
local assignment and loop, then stopped at
`blib2to3/pgen2/pgen.py:31:9`, `initializer hook writes an undeclared field`.
No native Black case ran. Next reserve inferred unpacking targets at
their exact defining stores, preserve presence checks for annotation-only
slots, and prove the transitive reads of value-producing method calls.

### Exception identity under a shadowed builtin name

`frontend.rs::declared_exception_shadow` accepts only a resolved
source exception declaration or its explicit from-import, with no
earlier expression using that name. The prefix includes the defining
statement, so a same-name base, decorator or default cannot accidentally
resolve to the new class. This conservatively refuses some deferred
reads. Non-exception classes, functions, uncertain imports, and lexical
rebinding remain outside this allowance. Raises and handlers use the
ordinary nominal exception tables. Builtin errors from operations keep
their builtin identities.

[Exception evidence](real-cli/exception-bindings.jsonl) contains 67
cases and binary hashes. All 39 accepted cases matched CPython 3.14.5
at reachable O0/O3, full O3 and reachable ASan O0 (156 comparisons).
Both checkers refused 28 programs. Generated-code ASan had leak checking
disabled. The 16 scope, 35 standalone and 10 import cases include real
builtin conversion failures, a custom StopIteration, nested functions,
a re-export, independent modules declaring unrelated ValueError classes,
deleted names and dispatch through a base. Nine standalone tests, four
import trees and five refusals were added to the exception suite.

The remaining six programs use the pinned pytokens 0.4.1 wheel. Two
relocated enum clients still pass. Four complete-module clients now pass
the IndentationError declaration. Full checking stops at the generator
on line 1144 for all four. Reachable checking stops at line 1144 for
the scanner, and at the ordinary class factory on line 197 for the
other three. None of those four ran natively. Preserve construction at
each omitted argument, user-supplied object identity and container
freshness when extending nested default factories.

### Mixed declared and unpacked fields

`classes/inheritance.rs::unpacked_fields` reserves one field per
straight-line tuple or list target in an ordinary root constructor
or directly invoked receiver-only helper. The defining store range
is the attribute, not the whole tuple. The normal field inference,
unpacking, descriptor, and constructor checks still run. A star,
method or class binding, private name, conditional helper, slotted
record or inherited layout does not get this new inference path.

[Tuple layout evidence](real-cli/tuple-field-layouts.jsonl) covers 73
programs. All 21 accepted programs matched CPython 3.14.5 at reachable
O0/O3, full O3 and reachable ASan O0, for 84 comparisons. ASan covered
generated code with leak checking off. Both checkers refused 52 cases.
The preceding checkers accepted none of the 38 new cases. Seventeen
now match, including nested targets, a short unpack raising ValueError,
repeated calls, renamed receivers, a side-effecting RHS and mixed typed
targets. Four of the six earlier gaps also match. The iterator and
unwritten annotation still fail. Both checkers retained the 29 earlier
safety refusals and accepted the previous 22 positives. Those 22 were
rechecked without a new execution in this matrix. Class tests include
ten new fixtures and fourteen refusal cases.

Separately, the longer O0/O3 regression run on the earlier
`0623465f852c2b450a8e8a1f248da3e6deed13a6` build finished. Text passed
276 checks, callables 583, classes 853 and finite unions 516. Together
these include 1,208 expected rejections. These totals do not cover
later compiler changes.

Ten Black cases completed on CPython. Unchanged native O3 reached
`blib2to3/pgen2/pgen.py:32:39`, the call to `self.parse()`, and refused
a possible premature receiver exposure or field read. No native Black
case ran. Validate the whole reachable receiver call graph at the
original read boundary, including recursive dispatch and overrides.

### Value-producing initializer calls through recursive methods

`classes/init_hooks.rs::safe_calls` checks a work list of direct
receiver calls and argument counts. Recursion revisits a method with
the same field boundary. Reads and replacement stores require a field
available at the original call. No helper call establishes a new field
by this route. A bound method cannot escape and the receiver cannot
be passed, aliased, captured, rebound or returned. Defaults for omitted
arguments must be literal. Calls through super, starred or keyword
arguments, and generator bodies remain outside the graph proof.

`classes.rs` resolves the selected method back to its source range.
A derived layout must recheck dispatch, including overrides further
down the call chain. This preserves failure on an indirect early read.
Normal lowering still performs argument evaluation and method calls.

[Receiver graph evidence](real-cli/receiver-call-graph.jsonl) contains
42 programs refused by the previous checkers. Fifteen now match
CPython 3.14.5 across reachable O0/O3, full O3 and reachable ASan O0,
for 60 comparisons. These include recursive and mutually recursive
calls, nested local work, a default argument, a throwing leaf, ready
field updates and a safe override. Both modes refuse 27 counterexamples
or unsupported shapes. Ten positive fixtures and fifteen refusals are
part of the class suite. Generated-code ASan had leak checking off.

All ten Black CPython cases completed. The unchanged O3 build advanced
through the recursive parser call to `blib2to3/pgen2/pgen.py:126:9`,
`a field initializer must write fields directly`, on the local sort
in a later helper. The constructor has stored its working fields by
then. A class-scope stream annotation remains absent and needs presence
semantics. No native Black case ran.

### Absent attributes in ordinary constructors

`classes/inheritance.rs::unwritten_annotations` finds plain root-class
annotations without a default or an attribute target anywhere in the
class body. An assignment through an alias or inside a method, nested
body, loop or branch keeps the previous proof obligation. Constructors
must still establish every ordinary field. No new rule applies to
decorated layouts, slots, subclasses with their own constructor, ABCs,
exceptions or dynamic delegation.

`frontend/unittest_setup.rs` carries the separate presence bit for
scalar and stream attributes, including the existing inherited case.
An absent field can fail a pattern or raise AttributeError without
reading a zeroed pointer. None, empty strings and zero can all be
present. Scalar deletion clears presence. Stream deletion, arbitrary
aggregate fields and dynamic attribute names remain restricted.

[Presence checks](real-cli/absent-annotations.jsonl) cover 63 CPython
3.14.5 programs. Both checkers accept 43, each matching in reachable
O0/O3, full O3 and generated-code ASan O0 with leaks disabled. The
remaining 20 are refused. A separate check of 137 earlier constructor
programs changed three outcomes to acceptance. All three are among
these 43 executions. Fourteen positives and twelve refusals are in
`tests/classes.py` and its fixtures. Tests include stored stream
identity and output, binary handles, inherited fields, eager fallback
side effects and a direct exact-type pattern. They do not establish
general class-pattern handling through base-class references.

All ten Black CPython references completed. The unchanged O3 build
passed the parser helper and reached `blib2to3/pgen2/pgen.py:383:5`,
where the class-body check refuses `__hash__: Any = None`. No native
Black case ran.

### Plain record factories and a full tokenizer dependency

`frontend/records.rs::plain_factory` admits a non-decorated concrete
class with a direct zero-argument initializer, a plain receiver and
one store to each field. The allowed sources are scalar literals,
simple scalar values on that same class, and empty lists or dicts.
A direct default factory and a zero-argument lambda use the existing
constructor helper. It performs the actual call on omission, preserving
argument order, current class values and fresh container identities.
An explicitly supplied object retains its identity. Inheritance on the
factory class, shared mutable sources, calls in the initializer and
observable extra work remain outside this proof.

[Factory comparisons](real-cli/fresh-factories.jsonl) record 53 programs.
Of 43 focused examples, 22 match CPython 3.14.5 in reachable O0/O3,
full O3 and reachable ASan O0, and 21 are refused in both modes. Two
relocated TokenType clients also match all four builds. This makes
96 native comparisons, including generated-code ASan with leak checks
off. Thirteen positives and twelve refusals are in the class suite.

The other eight clients use complete unchanged pytokens 0.4.1. In
particular, line 197 of `pytokens/__init__.py` constructs FStringState
through `field(default_factory=FStringState)`. Full checking stops at
the generator at 1144:1. Reachable checking stops on seven clients at
258:48, where membership in a string is unsupported, and on the scanner
at 1144:1. No complete pytokens client executed natively. The two
relocated class-body probes do not count as package execution.

### Disabled hash slots

`classes/constants.rs::disabled_hash` recognizes a direct assignment
of None, with no annotation or a supported inert annotation. The
ordinary root class path in `classes.rs` also installs the disabled
slot for equality without a hash. The marker describes a class value
and allocates no per-instance field. Class and instance attribute
reads return None. Builtin `hash` in `frontend.rs` evaluates its argument
once and dispatches on the concrete layout for TypeError, including
the Python name through a base view. Slot replacement, hashable
overrides, class mutation and custom containers retain restrictions.

[Hash evidence](real-cli/disabled-hash.jsonl) includes 34 single-file
controls refused by both previous checkers, plus twelve import cases.
The current checkers agree. Fifteen single-file and nine module clients
match CPython 3.14.5, giving 96 comparisons across reachable O0/O3,
full O3 and generated-code ASan O0 with leak checks disabled. Both
checkers refuse 22. The class suite includes eleven positives and
fifteen refusals. Imports cover a moved class, a re-export, inherited
type names, slots and attempts to replace the hash function.

The unchanged Black O3 build passed the declaration at
`blib2to3/pgen2/pgen.py:383` and stopped in `packaging/specifiers.py:156:5`
on `__match_args__ = ("_str",)` with `duplicate or reserved static class
binding`. Ten CPython references completed. No native Black case ran.
A separate control exposed incorrect subclass matching even with
ordinary keyword patterns. Fix the nominal test before handling
positional patterns.

### Class patterns respect the runtime subclass

The old keyword-pattern path in `frontend/matching.rs` tested equality
of storage types. An Oak instance missed a Leaf pattern even though Oak
subclassed Leaf. A parameter annotated as Leaf skipped an Oak pattern
when it received an Oak. The simplest case printed `not leaf` instead
of `33`. The same mistake affected boxed values and tagged unions.
This issue is independent of positional pattern support.

`record_pattern_subject` now tests the subject's actual layout before
reading the common field prefix. Erased objects acquire an owned
projection only inside an exact descriptor check. A missing attribute
fails its pattern without touching the payload. Nested patterns keep
the saved subject and commit captures only after success. The enclosing
OR uses the original subject storage when alternatives project sibling
records. Branch-local `as` captures can use the tested subclass.

[Paired class-pattern results](real-cli/record-patterns.jsonl) cover
61 CPython 3.14.5 inputs. At `a90ecec1`, 41 reached O3. Of these, 33
exited successfully with wrong output and eight matched. The initial
thirteen programs also ran through O0 where eligible, with the same
nine disagreements as O3. The 48 extra inputs have an O3-only native
baseline. All 33 disagreements now match, with no lost acceptance and
four newly accepted cases. Of 45 accepted programs, 44 match reachable
O0/O3, full O3 and reachable ASan O0. The slotted subclass without new
storage matches all three reachable modes. Its existing full-check
refusal remains. Total 179 comparisons. Leak detection was off, and
the Rust runtime was outside ASan. Both checkers refuse 16 controls
including unsupported union layouts, dynamic pattern class names and
properties. Eighteen positives and six refusals are in the class suite.

Positional patterns and Black's explicit match-argument tuple remain
separate work at this checkpoint.

### Explicit positional record patterns

`classes.rs` admits an explicit literal tuple of unique simple field
names or an empty tuple as `__match_args__` on ordinary single-base
records. Class data remains available through the existing tuple
storage. A subclass may inherit the tuple or supply its own.
`frontend/matching.rs::class_pattern` resolves the tuple on the class
named in the pattern, checks argument counts and duplicate attributes,
and uses the same guarded field loads as keyword patterns. This avoids
guessing from constructor order or looking up the tuple on the runtime
subclass. A name can refer to a property in class metadata, but a
positional match through a property still fails checking.

[Positional evidence](real-cli/positional-patterns.jsonl) records 38
programs refused by both previous checkers. Eighteen now match
CPython 3.14.5 in reachable O0/O3, full O3 and reachable ASan O0
with leaks disabled for 72 comparisons. Twenty remain refused,
including malformed tuples, dynamically changed metadata, implicit
dataclass names, unsupported descriptor lookups and argument errors.
The class suite includes fifteen of the positives and fifteen refusals.

Unchanged Black O3 passed `packaging/specifiers.py:156` and now stops
at 194:5 with `a property setter needs its preceding getter`. The getter
is abstract. Ten CPython references completed and no native Black
case ran. The same failure occurs in five reachable clients importing
the complete packaging 26.4 specifier module. A version-only client
instead encounters the conditional methods at `version.py:137`.
Full checking of all six stops on `typing.SupportsInt` at
`version.py:19`. The package version-string client passes both checkers.
These are checking results.

### Fresh lists extended from records and callable metadata

`frontend/inference.rs` uses exact constructor references in list and
tuple displays, typed callable-list attributes and the single unshadowed
builtin `reversed(sequence)` as evidence for the item layout of a fresh
list. It still lowers the source expression at its original position.
`frontend.rs::absent_list_arm` accepts an empty fallback when the other
arm reads the same None-only local tested by identity. It evaluates the
test even in this case. This proof does not use a transient narrowing,
repeat an attribute lookup or generalize to a possibly supplied object.

[Extension and keyword evidence](real-cli/extension-layouts.jsonl) covers
87 CPython 3.14.5 programs. All 47 accepted cases match reachable O0 and
O3, full O3 and reachable ASan O0 with leak detection off, 188 comparisons
in total. Both checkers refuse the remaining 40. Earlier checks accepted
six of the 36 extension cases, seven of the 18 callable and keyword
variants and six of the 33 open keyword cases. The corresponding counts
are now 28, 13 and six. All previously accepted cases still pass. The
class suite keeps 17 positive and six negative examples. They include a
shadowing function that returns different elements, effects and errors,
aliasing, repeated extension and reading then removing function metadata.

The unchanged Click hello entry still fails O3 compilation after nine
CPython references. At `click/decorators.py:248:53`, an argument derived
from an open keyword dictionary is an object value where a list of
parameters is required. No native Click cases ran. Preserve supplied
lists, duplicate-key errors and the mutations of any captured mapping
before using more precise keyword information.

### Abstract getters with a local setter

`classes.rs` tracks declaration-only abstract properties in the current
class namespace. A single same-name setter with two positional parameters
can retain that abstract getter, including when the setter is itself
abstract. Check this before method reachability can discard the setter
or a same-name definition can clear the obligation. A subclass property
can supply a concrete getter without inheriting the base setter. Defaults,
extra decorators, different target names and executable setter bodies
outside this subset still require general descriptor support.

[Accessor and package evidence](real-cli/abstract-setters.jsonl) records
42 CPython 3.14.5 accessor cases and seven clients of the unmodified
`packaging` 26.4 sources from the CLI wheel pin. Both checkers accepted
two accessor controls on the preceding class implementation. Now 24
match in reachable O0/O3, full O3 and reachable ASan O0 with leak
detection off. Both checkers refuse 18. The class suite keeps 17
positives and ten refusals. The version-string client also matches all
four modes, for 100 native comparisons across these two groups.

All ten Black references ran. Its unchanged entry fails native O3 at
`packaging/specifiers.py:207:5` on the overload declarations before an
abstract implementation. Five independent specifier clients reach this
same barrier. The version parser client hits conditional method definitions
at `version.py:137`. Full checking of the six unsuccessful package clients
still stops on `typing.SupportsInt`. No native Black invocation ran.

### Overloads before abstract implementations

`modules/reachability.rs::abc_metaclass` checks both the sealed binding
and semantic class identity. Use this same predicate when validating
class keywords and deciding whether a namespace can expose overwritten
overloads. A qualifying ABCMeta sees the final namespace. In
`classes.rs::overwritten_overload` an adjacent declaration marked with
the standard abstractmethod can terminate a run of ordinary instance
overloads. The final definition still enters ABC validation. The rule
requires inert defaults, matching descriptors, an unobserved overload
registry and no custom ancestor construction hook. It does not support
an arbitrary decorator, intervening statement or user metaclass.

[Overload evidence](real-cli/abstract-overloads.jsonl) separates 55
method programs and seven unmodified packaging clients from 54 earlier
checker probes. Among the first 62 programs, 24 match CPython 3.14.5
in reachable O0/O3, full O3 and reachable ASan O0 with leaks disabled.
One more matches the three reachable modes, for 99 native comparisons.
Full checking correctly flags its incompatible unused override of
`other`. Both checkers refuse 37 programs. The class suite keeps
19 positive cases and ten refusals. Of the 13 inheritance variants
with adjusted call arguments, seven now pass both checkers, up from
one. The last two groups in the evidence are CPython and checker
records only. All 54 were refused, including 27 explicit invalid
overload diagnostics in full checking. CPython executes annotations
without enforcing these call contracts.

After ten CPython references the unchanged Black entry fails O3 at
`packaging/specifiers.py:236:1`. A fixed class with `__getstate__`
hits the blanket reducer refusal. Five package clients reach the same
barrier. The version string still matches four modes, while parsing
a version and full checking the six blocked clients have the earlier
conditional-method and SupportsInt limitations. No native Black cases
ran. Keep explicit state methods separate from implicit reconstruction
by copy or pickle.

### Keyword-rest parameters in lifted functions

`analysis/stores.rs` distinguishes an annotation on a parameter from
the tuple or dictionary that contains the annotated elements of
`*args` and `**kwargs`. For a rest binding, check individual values in
literal replacements and consume the pack index before checking deeper
stores. Keep ty's checks of the whole container, mutability and key
types. In particular a bool cannot silently pass an exact int store.

`modules/empty_keywords.rs` and `frontend/closed_calls/keywords.rs` now
exclude parameter bindings from fresh-display shortcuts. Replacing a
mapping on one branch leaves the incoming dictionary live on the other.
`frontend/closed_calls.rs::parameters` supplies the single parameter
order for lifted functions, captures and the ordinary binder. A local
keyword-rest parameter shadows an outer name. Six probes previously
hit invalid native call signatures during the incremental work.

Allow one live dictionary expansion into the rest binding of a direct
local helper when the normal binder proves it cannot fill any named
parameter. The callee gets a new dictionary, including for repeated
calls. A list inside it stays shared. Keep wrappers, indirect targets,
multiple unknown expansions and mappings into fixed parameters outside
this local path.

`real-cli/keyword-rest.jsonl` has 156 CPython 3.14.5 programs. Of these,
109 matched 436 native executions (reachable O0, O3 and ASan plus
full O3) and 47 were refused in both checker modes. The sets cover
32 live expansions, 44 local calls, 22 conditional resets, 24
rebindings and 34 element contracts. `tests/callables.py` keeps 36
positive files and 17 rejection controls. The ASan mode instruments
emitted code with the regular Rust runtime and leak checking off.

After nine CPython references, the unchanged Click hello example still
stops at `click/decorators.py:248:53` in O3. The possibly supplied
parameter list is an object value at the constructor. The new binder
does not authorize inferring the type or absence of a particular key.
No native Click cases executed.

### Explicit state methods on fixed records

`classes.rs::direct_state_method` admits ordinary undecorated
synchronous instance methods with the receiver and, for
`__setstate__`, one state argument. The accepted signature has no
defaults, variadics or keyword-only parameters. Direct calls and bound
references go through the selected layout's method table, including
its overrides. Local classes, reducers and implicit pickle protocols
stay outside this path.

`frontend/copying.rs` still inspects the source MRO before choosing a
raw copy. An explicit `__copy__` may handle the operation. An implicit
deep copy without a supported method now issues a source diagnostic
before attempting a missing method lookup. Serialization and the implicit
object state fallback remain unsupported.

The 44 method probes and seven clients of the pinned unmodified
packaging wheel in `real-cli/state-methods.jsonl` include 22 exact
CPython 3.14.5 matches in four modes (88 native runs) and 29
refusals in both checkers. The modes are reachable O0, O3, ASan and
full O3. Among the package clients only the version string ran.
`tests/classes.py` preserves 18 accepted programs and 12 refusals.
Coverage includes tuple state, effects, raised exceptions, inherited
and overridden methods, explicit copies and refusing unsafe copying
through a base hook.

Ten CPython Black reference cases ran. Native O3 now stops at
`packaging/specifiers.py:256:5`, the concrete slot tuple beneath an
abstract parent with empty slots. No native Black cases executed.

### Empty slotted bases and observable storage

A checked, empty slotted base contributes no fields. `classes.rs`
permits the first literal nonempty slot tuple on a simple single
subclass and still requires an exact match with its initialized fields.
The separate `slots_only` flag follows explicit or generated slots
through the ancestry. Reusing the shape of a parent does not imply the
absence of an instance dictionary. An unslotted intermediate can
restore both ordinary attribute and weak-reference storage.

`frontend/weakref.rs` checks the concrete target before making a
proxy. `frontend/class_data.rs` and the assignment and unpacking
paths keep the class cell shared. Without instance storage, a write
or deletion raises the read-only AttributeError after evaluating its
operands. An ordinary child can still shadow the same cell. This
does not admit arbitrary slot descriptors, dynamic slot lists or
multiple contributing layouts.

`real-cli/slot-storage.jsonl` pairs 46 formerly accepted programs
with CPython 3.14.5, using the compiler hashes in each group. Across
successive pre-fix builds, 27 exited successfully with wrong O3 output.
Four constructors incorrectly added storage to empty layouts and now
fail closed. Nine proxy and fourteen class-attribute cases now match,
including three wrong deletion messages and eleven successful writes
that should have raised. The 112 final controls include seven clients
of unmodified packaging. Of these 112, 61 matched in reachable O0,
O3, ASan and full O3. One further proxy control matched in three
reachable modes but full checking refused a subclass declaration.
Both checkers refused 50 programs. All 247 native comparisons matched.
ASan covers the generated code, without leak detection or an
instrumented Rust runtime. The class suite retains 36 positive
fixtures and 12 rejection cases.

The ten CPython Black cases ran. The native O3 build passed the
slot declaration and stopped on the class-level `Final` dictionary
in `packaging/specifiers.py:363:5`. No native Black cases executed.

### Shared class data under Final

`classes/constants.rs::final_data` resolves the qualifier through
the module and checks for a competing class-local binding. In the
ordinary class-data path `classes.rs` lowers a bare `typing.Final`
initializer through the same namespace as other runtime values.
An explicit payload needs a matching complete literal in the checked
subset. The qualifier does not freeze a list or dictionary. Calls
used as initializers execute once. Rebinding and unsupported
annotation or dataclass cases still face the normal semantic and
representation checks.

In `real-cli/class-final.jsonl` 30 of 40 synthetic programs and
one of seven unmodified packaging clients matched CPython 3.14.5
at reachable O0, O3, ASan and full O3. All 124 comparisons matched.
Both checkers refused the other 16. Cases include shared mutation,
ordered effects, qualified imports, aliases, empty slots, abstract
parents, shadowed qualifiers and conflicting explicit payloads.
The class suite retains 22 fixtures and seven refusal tests. The
sanitizer covers generated code with leak checks disabled.

All ten Black CPython references ran. Native O3 reached
`packaging/specifiers.py:412:5` and rejected the explicit
`__replace__` method. No native Black cases executed.

### Fresh keyword dictionaries and checked forwarding

`modules/keyword_bounds.rs` considers directly called, nonescaping
source functions with a typed keyword rest parameter. It records
missing literal keys only when every visible call binds no extra
keywords. Positional-only names remain eligible rest keys. The scan
keeps defaults and decorators, visits nested stores and loop back
edges, and gives up on aliases, rebinding, unknown writes and
unrestricted access to the mapping. `frontend/calls.rs` rechecks
the bound inputs after transformations. Neither `pop` nor `get`
is erased. A missing lookup can supply None only when that is its
Python result. The keyword binder still checks duplicate, unexpected
and missing arguments before an excluded defaulted key uses its
default.

For a forwarded, initially empty object dictionary, `analysis.rs`
can propose the common exact scalar layout of its writes, with a
separate None arm. Every actual store must type check. Mixed layouts
and unknown values do not justify conversion. Direct open rest
targets keep the generic dictionary. This does not yet solve mixed
incoming options or arbitrary mapping expansions.

`real-cli/keyword-bounds.jsonl` preserves 154 programs including
16 import graphs. Both checkers accepted 65 on the preceding compiler,
and 103 here, retaining all 65. The prior figures count checks only.
All 103 matched CPython 3.14.5 at reachable O0, O3, ASan and full O3
(412 exact comparisons). Both checkers refused 51. The cases include
renamed re-exports, competing callers, nested writes, escaping or
repeated closures, side-effectful defaults, mixed types and exact
binding errors. ASan covers generated code with leak checks disabled.
The callable suite retains 45 positive fixtures and 12 refusals.

All nine unchanged Click hello CPython references completed. Native
O3 progressed from the parameter list on `click/decorators.py:248:53`
through the forwarded mapping at column 63 to the instance
documentation assignment at `249:9`. No native hello cases executed.

### Class and instance documentation

For plain fixed classes, `classes.rs` starts each class with its own
documentation. A missing docstring gives None even on a subclass.
`frontend/class_data.rs` reads the normalized literal unless Python
strips it. A supported explicit string assignment survives `-OO`.
Resolved class rebinding updates shared state. An instance shadow
stores presence separately so that assigning None and deleting the
override have different effects. Slotted instances with no dictionary
retain the read-only behavior for these class attributes.

`real-cli/record-docs.jsonl` records 77 programs, including six import
graphs. Both checkers accepted 61 and refused 16. All 244 reachable
O0, O3, generated-code ASan and full O3 comparisons matched CPython
3.14.5. Six additional O0/O3 launches matched with no flag, `-O` and
`-OO`. The class suite adds 36 ordinary fixtures, a flag control and
eight refusals. Some read-only error probes suppress static missing
slot diagnostics so the runtime error and evaluation order can be
observed. ASan leak detection was disabled. Dynamic attribute access,
general computed class values, dataclass docstring synthesis and
constructor-defined doc fields remain outside this subset.

The nine unchanged Click reference runs completed. Native O3 passes
the assignment at `click/decorators.py:249:9` and stops at `374:21`,
where a Command or callable reaches a callable parameter. No native
hello case ran.

### Callable records guarded by isinstance

A plain source function can declare a parameter as
`Callable[..., Any]` and handle instances and functions differently.
`frontend/typing.rs::guarded_callable` considers a resolved builtin
`isinstance` test on that parameter and a single concrete record
with a synchronous, undecorated instance call method. The resulting
union still checks every argument. A test in the body supplies no
proof of the actual incoming type. Ambiguous record targets, precise
call signatures and default arguments do not use this rule.

In `frontend/inference.rs`, a list hint from function metadata may
use an already narrowed function arm at the empty display. The actual
read, reversed iteration and extension still have to type check. No
narrowing is propagated backwards from the later operation.

`real-cli/guarded-callables.jsonl` includes 44 paired checks. Three
passed both checks on 16330990. All three and 17 more passed here.
Across those 44 and 19 extension cases, both checkers accepted 36
and refused 27. The 144 reachable O0, O3, ASan and full O3 comparisons
matched CPython 3.14.5. One additional program matched at full O0,
O3 and ASan. Reachable checking lacks its only element hint after
omitting a cold writer. Two more controls raise AttributeError in
Python and are statically refused in both modes. Generated-code ASan
ran with leak checks disabled. The callable suite retains 26 accepted
fixtures and nine refusals.

The nine unchanged Click reference cases completed. Native O3 first
reached `click/decorators.py:230:13` at list extension, then passed
that operation and reached `374:43` at the constructor keyword mapping
(expected str or bool, got object). Native hello execution is pending.

### Preserve bound receivers during keyword collection

Passing a receiver has already occupied an ordinary first parameter.
`frontend/calls.rs::bind_eager_arguments` now checks extra keywords
after expanding displays. A live rest mapping is copied once. If the
receiver spelling may occur, the check inspects that same bound copy.
Arguments run in source order before a duplicate raises TypeError.
The diagnostic uses the class which defined the method. Positional-only
receiver names remain valid keys. `frontend/records.rs::initializer_arguments`
keeps the initializer declaration in the final binding pass as well as
in discovery, including calls to a base initializer.

In `real-cli/bound-receivers.jsonl`, the prior 16330990 compiler
accepted 25 of 36 methods and constructors. Thirteen O3 runs silently
disagreed with CPython 3.14.5. For example,
`a.observe(**{"self": 2})` returned 2 instead of raising a duplicate
argument error. The method fix alone left the constructor discrepancy
in all four modes. All 25 now agree, including every prior mismatch.
With another 20 constructor cases, the two checkers accepted 33 of 56
and refused 23. All 132 reachable O0, O3, ASan and full O3 comparisons
matched. The callable suite retains 30 fixtures and six refusals.
Some explicit collisions still receive a static error rather than a
catchable runtime exception. Arbitrary mappings and class-valued
factories remain limited.

`real-cli/receiver-cli.jsonl` records the 31 tokenizer cases and eleven
Black grammar cases. All 168 comparisons matched, including ordinary
O0, plain-native O0, O3 and ASan. `real-cli/receiver-canary.json`
records a replay of the pinned 102,400-row workload. All 24 checks,
six sanitizer runs and three lifecycle densities passed with identical
reference, input manifest, row audit, sanitizer and lifecycle records.
At full density 92,466 periodic and 13,134 final drops left no observed
keys. The replay uses the development runtime and the original pre-collector
tools. Generated-code ASan ran with leak detection disabled. The
original performance sample and release-tool baseline remain unchanged.

### Explicit replacement methods

`classes.rs::direct_replacement` accepts plain synchronous instance
methods on ordinary fixed records. `frontend/copying.rs::copy_replace`
resolves the stdlib operation through its import binding, evaluates
the record once and selects the method from its actual class. The
normal source binder receives that record and the original keyword
expressions. The body decides what to construct or return. The
reachable checker requests a missing implicit method through the
existing protocol mechanism. Calls to a shadowing function remain
ordinary calls. A generated dataclass or named tuple replacement,
decorated methods and arbitrary argument expansions still need their
own semantics.

`real-cli/record-replacement.jsonl` covers 41 programs and seven
clients of unmodified packaging 26.4. Both checkers accepted 27 of
the programs and the package version query. All 112 comparisons with
CPython 3.14.5 matched at reachable O0, O3, ASan and full O3. Both
checkers refused 20 cases. Generated-code ASan used no leak detection.
The class suite retains 25 fixtures and eight refusals.

`tests/real_cli.py` now accepts `packaging-specifiers` with the same
verified wheel set. Thirteen CPython cases cover version and operator
changes, identity, prerelease resets, invalid arguments, cached
hashes, reflected equality, filtering and sets. The unchanged Black
entry ran ten CPython references. Both native O3 builds stop at
`packaging/specifiers.py:636:5` on the hash implementation beneath an
abstract base. This advances Black from the special method at line
412. Neither entry executed natively. Full checking of the separate
package clients also encounters `typing.SupportsInt`.

### Nonempty keyword dictionaries

`modules/keyword_bounds.rs::KeywordEntry` records possible names in
a fresh rest dictionary at every visible call. A text fact requires
a string literal at every site providing that key. Absence remains
possible. A store invalidates that fact for the entire body, including
captured writes. Escaped functions, indirect inputs and mappings
without closed bounds retain their general representation.

`frontend/calls.rs` checks each named rest input after binding and
rejects an unexamined expansion at a constrained entry. In the
present arm for a proven text key it can project the original erased
value before normal type checking. The dictionary still holds its
other values, and binding still handles omissions, required arguments,
conflicts, positional-only names, and defaults.

[Input evidence](real-cli/keyword-inputs.jsonl) covers 106 CPython
3.14.5 programs including 15 module graphs. Fifty matched reachable
O0/O3, full O3 and generated-code ASan O0. One additional program
matched the three reachable builds, with a competing caller visible
only to full checking. This gives 203 exact comparisons. Both modes
refused 55 including 24 constructors with a repeated union field
read. ASan leak detection was disabled. Eight positives and seven
refusals are retained in the callable suite.

The 154 earlier keyword programs kept their checker results (103
accepted and 51 refused). These are checking results only. For module
clients use the original package beside each entry. An initial check
outside those trees could not resolve imports and was discarded.
All entry and dependency file digests match the earlier run.

The nine pinned Click hello CPython references completed. Reachable
native O3 advanced from `click/decorators.py:374:43` to
`click/core.py:911:20` on starred arguments to an indirect callback,
the same site as the default and invocation clients. No native hello
execution yet. Arbitrary incoming values, mapping mutations and
callback forwarding still require separate proofs.

### Hash disabling across ordinary inheritance

A subclass overriding equality without defining a hash gets its own
`__hash__ = None`. A parent with a compiled hash used to supply its
method even in that case. Two of five previous O3 executions silently
returned `12` for an unhashable child, including a call through a
base-typed parameter.

`classes.rs` records whether the class body defines these names even
when reachable checking omits a method body. An explicit or implicit
disabled slot shadows an inherited source hash in both descriptor
tables. `frontend.rs` and `frontend/weakref.rs::slot_hash` now dispatch
on the held record once. A disabled slot raises TypeError naming its
actual class. A callable slot checks the integer result and keeps the
existing conversion of a hash of -1 to -2. Explicit copies of base
methods, new hashes on concrete subclasses and several identity-only
base cases still require support.

[Paired evidence](real-cli/disabled-inherited.jsonl) covers 84 programs.
28 matched CPython 3.14.5 at reachable O0/O3, full O3 and ASan O0.
Two others matched the three reachable builds. Both checkers refused
54 including the still unsupported abstract pairs. Both silent errors
are fixed in all four modes. No discrepancy occurred across 118
comparisons. The earlier 46 hash controls were replayed separately
with the original entry and dependency digests, yielding 24 more O3
matches and 22 refusals. Sanitizer coverage applies to generated code
without leak detection. The class suite retains eleven positives and
three refusals from this change.

### Conditional field reads

A conditional such as `p.label if isinstance(p.label, str) else "-"`
can recover the text member of a tagged field. In
`frontend/unions.rs::guard_union_field` the lowered condition must be
a static instance test on a fixed field of a local record. The selected
arm itself must be a direct attribute read. A negation reverses the
test. Unknown matches stay possible and the projection requires one
remaining member. The read must agree on the source range, local,
record layout, slot and declared union. This proof does not flow to
later statements or into intervening expressions. Properties, calls,
aliases and compound guards provide no such guarantee.

[Paired controls](real-cli/conditional-fields.jsonl) include 28 field
cases and 24 forwarded constructors, with the same source digests and
CPython 3.14.5 output as their earlier checks. Field acceptance rose
from 1 to 18 and constructor acceptance from 0 to 16. All 34 accepted
programs matched reachable O0/O3, full O3 and ASan O0, giving 136
comparisons. Both modes refused 18 cases. A getter returning a different
type on its second call, a callback mutating the record and a shadowed
builtin remain explicit refusals. The sanitizer covers generated code
with leak checks off. The union suite keeps eleven positive programs
and seven refusals.

### Concrete keys under an abstract interface

`classes.rs` accepts an implementation of both hash and equality
beneath one ordinary ABC with both slots still abstract. Neither slot
can displace a concrete method or class value there. Synchronous
instance signatures, resolved builtin annotations, arity and defaults
are checked. Dispatch on an abstract base uses the concrete record.
Overriding a concrete hash and arbitrary equality arguments still have
different obligations.

An equality method can decline foreign classes by testing its two
exact classes and returning the builtin NotImplemented immediately.
The same guard proof now applies to paired slots. `frontend.rs` includes
these classes and their bases in the normal custom equality checks.
`frontend/dispatch.rs::guarded_record_equality` holds both operands
and requires checked guards on every possible slot before replacing
unequal headers with false. Unproved reflected calls, explicit calls
that could expose the sentinel, and comparisons through unsupported
containers remain outside this path.

[Key and dispatch evidence](real-cli/abstract-keys.jsonl) covers 120
programs. Paired-slot acceptance rose from 6 to 26 out of 54 and
additional guard cases from 0 to 11 out of 36. All 30 inheritance
controls retained their outcomes. In total 59 matched CPython 3.14.5
in reachable O0/O3, full O3 and ASan O0. Two more matched the three
reachable modes and 59 were refused by both checkers. That gives 242
native comparisons. ASan covers generated code without leak checking.
The class suite retains 13 positives and 12 refusals.

The ten Black and thirteen packaging CPython references completed.
Both unchanged native O3 builds advanced from the hash declaration
at `packaging/specifiers.py:636:5` to the method overload at `752:5`.
This establishes declaration progress only. Neither client executed
and the hash body and mixed-type comparisons remain unverified.

### Overloaded methods on descendants with literal metadata

`modules/reachability.rs::plain_lineage` checks whether class
construction can reveal overload dummies that an adjacent implementation
overwrites. In this check only, `classes.rs::literal_class_metadata`
recognizes fixed tuples of public slot names, literal match names and
a disabled hash. These assignments cannot install custom construction
hooks. Parent construction still validates the declaration itself.
The separate test for class effects has not been broadened. Default
evaluation, decorators, registry reads, inheritance order and
metaclass checks retain their earlier rules.

[Lineage evidence](real-cli/overload-lineage.jsonl) compares 82 programs
using identical source hashes and CPython 3.14.5 output. Among the
original 36 cases only the matching parent and child overloads were
accepted, up from zero. Several independent override diagnostics
remained after the descriptor check. A second group of 46 varied
signatures, ancestors and unrelated methods. Acceptance rose from
one to fifteen. All 16 accepted cases matched reachable O0/O3, full
O3 and generated-code ASan O0 with leak detection off. Both checkers
refused 66 including observers, custom hooks and effectful defaults.
The 55 earlier single-file overload programs retained their checker
results. The class suite keeps ten positives and ten refusals.

Both unchanged entry points completed their CPython references
(ten Black and thirteen packaging). Native O3 progressed from
`packaging/specifiers.py:752:5` to `1084:5` at the unsupported
intersection method `SpecifierSet.__and__`. Neither executed natively.
The method declaration and its uses still need checked operator
dispatch, including failure and reflected paths.

### Forwarding argument packs through source callbacks

`frontend/packed_callbacks.rs` accepts an erased function receiving
the original local positional pack and one local dictionary with
string keys. After module initializers and function bodies have
contributed their stores, the checker considers the union of all
possible erased source targets. It validates the original signatures
and adds edges before call graph validation. A native helper selects
the held function by identity and binds against that declaration,
including positional count, defaults, keyword names, required arguments
and fresh keyword rest. It adds no Python frame. Two different functions
may have identical native signatures and different keyword names.

A slot needs a compatible argument from every possible channel.
Boxing into an object slot is allowed. An arbitrary object cannot
silently enter a typed slot. Mixed fixed and variadic positional
parameters, opaque or decorated targets, explicit keyword overrides
and signatures needing unsupported defaults stay outside this path.
The closed target set can conservatively reject an unrelated store.
Validation requires checking the rest of the program.

[Expansion evidence](real-cli/forwarded-callbacks.jsonl) covers 26
original relay cases, 38 signature and argument variants and 15
module graphs. The original 26 had all been refused. Now 12, 28 and
10 respectively matched CPython 3.14.5 in reachable O0 and O3, full
O3 and native ASan, 200 comparisons in all. Both checkers refused
the other 29. Seven executable cases and five refusal cases remain
in the callables suite.

All 29 CPython references across the three Click clients completed.
The first O3 build diagnostic moved from `click/core.py:911:20`
to `1092:20` on `self.__class__.__name__`. No native Click cases ran.
The new diagnostic precedes final callback validation, so these
clients still need verification of their complete target sets.

### Instance class identity and metadata

`frontend/records.rs::instance_class` resolves the built-in
`__class__` descriptor of an ordinary Python source record. It
dispatches once on the evaluated receiver and returns the concrete
class object with the defining module's identity. For example an
inherited method can now read its subclass's name. Value layouts,
custom descriptor and lookup hooks, overriding fields and conflicting
metadata do not qualify. Provider objects continue through their own
paths. The class name, qualified name and module readers share the
same projection used for class-valued arguments.

[Class lookup evidence](real-cli/instance-class.jsonl) includes
side effects, exceptions, identity, same-named definitions in different
modules, renamed imports and counterexamples with lookup hooks. Of
the first 39 cases, two previously checked and 23 now check. In
another 12 module graphs seven check. The 30 accepted results all
match CPython 3.14.5 under reachable O0 and O3, full O3 and native
ASan, 120 comparisons. Both checkers refused the other 21. Six
executable fixtures and four refusal controls remain in the class suite.

All three unchanged Click clients completed 29 CPython references and
stopped in O3 builds at `click/core.py:1111:13`, the local
`import warnings` guarded by `__debug__`. None ran natively. The
guard must keep Python's ordinary debug behavior independent of the
native optimization level.

### Guarded standard imports and earlier providers

A local `import re`, a guarded alias and a local symbol import exposed
a wrong-code bug. With a project `re.py` or `re/__init__.py`,
CPython printed the initializer's `provider` followed by `a.b!`.
Reachable native O3 silently skipped initialization and printed
`a\.b` in each case. The loader had asked about the intrinsic
provider and discarded the negative answer. In `modules.rs::scan`
a negative lookup now leaves that import to ordinary lowering. Both
checkers reject these three unsupported initializers.

`modules.rs::function_imports` also admits a single sealed
`warnings` module or supported symbol, including an alias at the
start of a guarded branch. The existing source range and sole
reaching binding checks still apply. This permits local access to
filters, scopes and formatting. It does not implement the separate
`warn` call. Prior reads, escaping conditional bindings and
unknown providers remain unsupported.

[Local import comparisons](real-cli/local-warning-imports.jsonl)
include source and module digests for the three wrong outputs. Of
32 single-file cases previously refused, 20 now check. Another five
of 12 module graphs check. All 25 match CPython 3.14.5 in reachable
O0 and O3, full O3 and native ASan, 100 comparisons. Both checkers
rejected the other 19. The 28 local examples in
`tests/declaration_imports.py` separately passed 22 executable
comparisons and 17 refusals, including an unbound branch read.

All 29 CPython Click references completed. All three native O3
builds stopped at `click/core.py:1115:30` on the generator assigned
inside the debug branch. No native Click execution was possible.

### Adjacent generator consumers inside a conditional

`frontend/named_generators.rs::Uses` now searches each conditional
suite independently. The generator assignment and the next consumer
must remain adjacent in the same suite. An import with a verified,
inert local binding disqualifies just its actual bound name. Unknown
initializers still disqualify all candidates. The whole-function
visitor continues to reject additional uses, rebinding, possible
capture and frame inspection. Loop suites are not newly traversed.
Acquisition, suspension, short circuit, failure cleanup and resumption
use the existing native iterator pipeline.

[Paired evidence](real-cli/branch-generators.jsonl) compares 47
programs on the same source and CPython 3.14.5 output. Acceptance
rose from three to 32. The 128 native executions matched in reachable
O0 and O3, full O3 and native ASan. Cases include changes to a
captured scalar during consumption, append during iteration, a
mutated dictionary, early return, two separate branches and
`Counter.items()` over Unicode inputs. Both checkers declined
the other 15. The iterator suite keeps eight executable examples and
six refusal controls.

After the 29 CPython references all three Click O3 builds stopped at
`click/core.py:1137:20`, list membership of an optional option among
parameters. This is a build diagnostic only. A separate guarded
duplicate-reporting probe still rejects `warnings.warn`. No native
Click case ran.

### Membership of ordinary source records

`frontend/pipelines.rs::list_search` now shares the index loop with
a checked `in` and `not in` path. A list search by identity requires
the existing object-equality proof for the element and the needle,
including possible concrete descendants and their ancestors. This
includes optional ordinary records and the absent word for None.
The proof excludes custom equality on either side, including a
reflected subclass comparison, and generated dataclass equality.
Membership roots the needle before evaluating the list. The index
method retains receiver-first evaluation. Both read the length after
operand effects because a search in this subset cannot call Python.

[Search evidence](real-cli/identity-membership.jsonl) includes
mutation before the scan, a field replaced during operand evaluation,
raising operands, distinct records with equal fields, optionals,
inherited equality and list index controls. The three previously
accepted controls still matched. In all, 25 of 42 cases matched
CPython 3.14.5 in reachable O0 and O3, full O3 and native ASan.
One additional slotted case matched all three reachable builds.
Full checking still requires an explicit slot tuple on the derived
class. This makes 103 comparisons, with 16 refusals by both checkers.
The class suite retains nine executable examples and five counterexamples.

The three Click clients again completed all 29 CPython references.
O3 builds next stopped at `click/core.py:1176:16` where the return
from `collect_usage_pieces` inferred `list[str | None]` instead of
`list[str]`. No native Click case ran.

### Conditional displays of optional fields

`frontend/unions.rs::guard_projected_field` records a proof for a
direct attribute or the first element evaluated in a selected list
or tuple. The receiver must be a local record. The read must agree
on the local, concrete receiver type, field index, original storage
type and source range. A true optional text, bytes, bool, integer
or float is present. A false value could instead be empty or zero.
The proof can also come from an explicit check against None or a
single surviving tagged union member. `loaded_field` uses the
appropriate optional unwrap or union projection. No proof crosses a
preceding display element, user truth method, property, receiver call
or compound condition.

[Paired field evidence](real-cli/display-fields.jsonl) includes empty
and nonempty values, zero and False, aliases, a property that clears
its value, mutations and intervening calls. Acceptance rose from one
to 22 of 46 cases. All 88 native executions matched CPython 3.14.5
in reachable O0 and O3, full O3 and native ASan. Both checkers refused
the other 24. The previous 52 field and constructor cases retained
their exact check outcomes after source hash verification. The union
suite now keeps ten additional executable examples and eight refusal
controls.

After 29 CPython references all three native Click builds advanced
to the guarded relative import at `click/core.py:1217:13`. No
native Click case ran.

### Warning emission and source positions

`frontend/warnings.rs` binds `warnings.warn` for strings, known warning
classes, integer stack levels and a null source. Evaluate operands in
source order. Use the ordinary filters, warning hierarchy, line cache
and display routine in `objects/warnings.rs`. The error action raises
the selected category. For calls that can request a caller, LLVM saves
the suspended source position after evaluating arguments, including on
indirect calls. `sys/recursion.rs` retains the filename with the named
frame. Requests above the stack use the sys registry and `<sys>:0`.
A frame without a usable position raises an explicit runtime error.
Synthetic frames, overridden display hooks and arbitrary source
objects remain outside the verified subset.

[Warning evidence](real-cli/native-warnings.jsonl) pairs all 40 source
hashes and CPython 3.14.5 outputs with the previous checker results.
The previous compiler refused all 40. Thirty-two now match in reachable
O0 and O3, full O3 and generated-code ASan O0 (128 comparisons).
Both checkers reject eight including shadowed categories, recorded
warnings and prefix skipping. Six preliminary O3 runs are recorded
separately. The permanent `tests/native_warnings.py` runner repeated
all 40 successfully with `--compiler`, `--runtime` and `--clang`.
It pins the interpreter diagnostic and compares real stderr bytes
including call locations. Only saved evidence normalizes the paths.
ASan excludes the Rust runtime and leak detection.

The three unmodified Click clients still stop at the conditional
relative import in `click/core.py:1217:13` after all 29 CPython
references. No native Click invocation ran.

### Local imports and initialization order

`modules/local_imports.rs` examines guarded suites and limits a new
alias to the remainder of its own branch. A newly discovered provider
still needs inert declarations. For an already scheduled source
module, allow a direct plain function with a stable binding. Providers
with dynamic lookup, rebinding or an unknown origin do not qualify.
Keep all module effects at their original points.

`modules.rs::local_static_import` records a read of the provider's
completion index even for an unused alias. The existing initializer
analysis checks this transitively. A callback or constructor can run
before the provider imports, even when the entry itself appears safe.
Some Python programs that could initialize the provider on demand
are conservatively refused.

[Import evidence](real-cli/sibling-publish.jsonl) contains 59 successful
CPython 3.14.5 programs and one circular import with an actual
`ImportError`. In the latter the initializer printed `partial` twice
before an unused local import tried to read the missing function.
Both checkers diagnosed use before module completion. Thirty-one of
the other programs matched in reachable O0/O3, full O3 and generated
ASan O0 (124 comparisons). Both checkers refused the other 28.
The 37 original graphs all failed both checks previously. The local
portion of `tests/declaration_imports.py`, with twelve new examples,
repeated 34 native comparisons and 23 refusals. The ASan runs exclude
the Rust runtime and leak detection.

All 29 CPython reference cases completed across the three Click
clients. Native O3 reached `click/decorators.py:617:9` in all three,
where the function replaces an empty variadic tuple. No native
Click case ran.

### Replacing variadic tuples

`frontend/sequences.rs::Reads` allows a single plain assignment to
a homogeneous variadic tuple from a tuple display. It disables the
borrowed-pack shortcut for the whole function. Evaluate the display
before replacing the local and keep normal assignment conversion and
element validation. The private list used for erased object packs
does not qualify. This does not enable arbitrary rebinding, including
chained targets, mutable replacements, or changing element types.

[Tuple evidence](real-cli/tuple-replacement.jsonl) pairs 46 successful
CPython 3.14.5 programs with identical inputs on both compilers. The
old checker refused all 46. Thirty now match in reachable O0 and O3,
full O3 and generated-code ASan O0 (120 comparisons). Both checkers
refuse the remaining sixteen. Cases include iteration over the previous
pack, a retained original, identity after a spread, nested functions,
failing RHS evaluation, mutable elements, and forwarding both packs.
The callable suite retains eleven matches and seven refusals. The
Rust runtime was uninstrumented and leak detection disabled.

All three Click clients reached the constructor expansion at
`click/decorators.py:374:43`. The compiler expected `str | bool` and
received an erased object. All 29 CPython references completed,
with no native Click execution.

### Keyword forwarding through closures and constructors

`modules/keyword_bounds.rs` propagates possible keyword names and
scalar types across statically resolved forwarding edges. Each
successful call binds its declared keyword parameters before copying
the remaining entries into a fresh dictionary. An untracked caller,
an escape or a cycle cuts off the proof. Conditional writes and later
writes count. A missing key is distinct from an unknown value.
`frontend.rs` checks the actual lowered operand before trusting a
`setdefault` default. `frontend/calls.rs` checks the expansion and
accepts a single positional pack before the mapping when all fixed
parameters are keyword-only.

[Keyword relay evidence](real-cli/keyword-relay.jsonl) contains 62
standalone CPython 3.14.5 programs with checked input hashes, expected
output bytes, and paired diagnostics against `2c7bd34f`. Both
checkers previously refused every case. Thirty-six now match in
reachable O0, reachable O3, full O3 and generated-code ASan O0
(144 comparisons). Both checkers still refuse 26, including escapes,
conflicting writes, and false casts. Some refusals are valid Python
outside the proven subset. The 71 earlier checker controls retained
64 acceptances and seven refusals. Rust code was uninstrumented and
leak detection was disabled.

Run the suite with the matching compiler and runtime, using the pinned
interpreter and the same Clang as the real-package harness.

```sh
python3.14 -IBu tests/real_cli_replay.py keyword-relay \
  --compiler "$IMRE" --runtime "$RUNTIME" --clang clang-18
```

Use `--case star` to select one program or `--check-only` to rerun
the interpreter and both checks without linking. A recorded refusal
requires both checkers to refuse. It does not establish which forms
must remain unsupported.

All three Click clients passed their 29 CPython references and
reached `click/core.py:1222:25` at O3, where a list is spread
before a positional string. No native Click case ran.

### Mixed positional tails

When all ordinary positional parameters are bound,
`frontend/calls.rs::bind_eager_arguments` assembles a mixed,
runtime-width tail using tuple display lowering. The variadic
parameter must have a concrete homogeneous element type. In
particular, this does not reinterpret an erased object pack.
For a mixed positional tail CPython consumes each expansion before
the next positional operand and before the keywords. A lone spread
followed by keywords has different timing and stays on its own path.

[Positional tails](real-cli/variadic-tail.jsonl) and
[iterator failures](real-cli/variadic-errors.jsonl) embed 79 CPython
3.14.5 programs. Four previously passed both checks. Sixty-eight now
match all four modes of `tests/real_cli_replay.py` (272 comparisons).
These include two expansions around a list mutation, reusing an
iterator, a generator failing while being consumed, keyword arguments
written before starred arguments, module boundaries, and fixed
positional prefixes. Both checkers refuse four mixed-element packs,
six generator bodies outside the supported loop form, and one lone
generator spread with a following keyword. ASan covers the generated
code with leak detection off.

The 29 Click reference cases completed. All three O3 builds reached
`click/core.py:1223:33` where an optional subclass field receives the
result of popping a list typed with its base class. No native Click
case ran.

### Optional record stores

Python can store a base instance in an attribute annotated with a
subclass. In `frontend/inference/fields.rs` an observed base store can
widen the optional slot to a physical storage ancestor. This preserves
the offset of inherited fields, propagates to layouts sharing the slot
and rechecks uses. Direct methods returning only that field or absence
follow the storage change. A later read requiring a subclass member
still needs a type test. The check excludes weak proxies and designated
parent and child links. Sibling guesses and matching field names are
insufficient. `frontend/unpacking.rs` requires the final checked native
operand and a matching widened field declaration. There is no special
case for an assignment suppression comment.

[Record stores](real-cli/record-stores.jsonl) pairs 40 CPython programs.
The previous compiler refused them all. Twenty-seven now match in
reachable O0/O3, full O3 and generated-code ASan O0 (108 comparisons).
Both checkers refuse 13, including unsafe subclass access, incompatible
siblings and an unrelated invalid scalar store. Coverage includes
inherited fields, two slots of the same declared type, methods, aliases,
renaming, module boundaries, and repeated reads after replacement.
The ASan comparison does not instrument Rust or check leaks.

All 29 Click CPython references completed. The three O3 builds reached
`click/core.py:1282:37` where a checked nullable field is the first
argument inside a chained expression. No native Click case ran.

### The first field read after a guard

The proof in `frontend/records.rs::first_field_read` follows the
first eager operand through a call, method receiver, subscript, tuple,
list or binary expression. A static imported function can use the
same rule. The proof names one source read on the guarded local and
field. It does not travel into a later argument, delayed generator,
callback or subsequent statement. Conditional expressions in
`frontend/unions.rs` use the same operand order.

[First-read cases](real-cli/first-reads.jsonl) pair 58 CPython programs.
Nine passed both previous checks. Thirty-two match all four native
configurations (128 comparisons) including a read followed by a
mutation, a changed subscript, nested calls, module boundaries,
and late reads whose exceptions the program handles. Both checkers
refuse the remaining 26. These include harmless later reads as well
as mutations that invalidate a presence proof. A refusal is not a
lifecycle result. ASan covers generated code with leaks disabled.

All 29 Click reference cases completed. The three O3 builds reached
`click/core.py:1324:39` where an optional string is guarded by its
truth value. No native Click case ran.

### Truth of a nullable scalar field

`frontend/records.rs::true_scalar` is shared by statement guards,
fallthrough after an early exit, conditional expressions and eager
comprehension filters. A positive truth test on an optional built-in
string, bytes, integer, float or boolean establishes presence for
the first eligible field read. A false test alone cannot distinguish
absence from an empty or zero value. User-defined truth hooks can
change the receiver and do not establish this fact.

[Scalar truth cases](real-cli/scalar-truth.jsonl) pair 74 programs.
Ten passed both prior checks. Thirty-nine match in reachable O0 and
O3, full O3 and generated-code ASan O0 (156 comparisons). Both checks
refuse the remaining 35, including an intervening dictionary-key callback.
The first custom hook was refused earlier for its cyclic layout. Empty strings and absent
values are separate inputs. [Acyclic observers](real-cli/truth-hooks.jsonl) isolate that hook.
Each of those 27 programs uses a separate global observer and tests
a read, clear or replacement, including hooks on which the field
need not retain its value. All 12 unchecked reads after a user hook
remain nullable and refused. Fifteen controls saving, rechecking
or explicitly testing a value matched in all four modes (60 more
comparisons). Rust was uninstrumented and leak detection was off.

All three O3 Click clients reached the context constructor at
`click/core.py:1361:15`. All 29 interpreter references completed
and no native client ran.

### Source-defined intersection operators

A fixed-layout record with an annotated instance slot can implement
`&` and name-target `&=`. `classes.rs` validates the declaration.
`frontend/dispatch.rs::binary_slot` selects the source implementation
and checks that an inherited or pruned implementation is available.
A missing in-place slot falls back to ordinary binary dispatch.
The exact-receiver check remains in force. Reflected dispatch and
runtime decline via `NotImplemented` are unsupported.

[Operator cases](real-cli/intersection-slots.jsonl) include 50
programs and four prior controls for addition, integers, sets and
dictionary views. Thirty-one programs match CPython 3.14.5 across all
four modes (124 comparisons). Both checkers refuse 19. The cases cover
left and right evaluation order, mutation, retained identities,
replacing an in-place result, exceptions, inherited slots, shadowing
in an assignment expression and a separate module. Direct special
method calls, augmented field targets and a union receiver conversion
are among the remaining gaps. The ASan run checks generated code
without leak detection.

The unchanged Black entry and the independent packaging specifier
client completed 10 and 13 CPython references respectively. Both
O3 builds reached the slot check on `SpecifierSet` at
`packaging/specifiers.py:845:1`. This advances declaration checking
only. Neither native client ran or demonstrated that the union
parameter and decline branch of `SpecifierSet.__and__` are usable.

### Constructor keyword mappings in local and installed source

`frontend/records.rs::mapped_class` admits a directly resolved, instantiable
Python source class with a checked initializer and a supported named mapping.
`frontend/inference.rs` verifies that the resolved signature belongs to that
initializer. `frontend/calls.rs` shares the saved-constructor argument binder,
including the occupied receiver and qualified name for duplicate arguments.
Generated initializers, providers, exception classes and unchecked erased
payloads retain their existing checks. No element is cast on a key-name guess.

The [local mapping](real-cli/constructor-mappings.jsonl),
[installed mapping](real-cli/installed-mappings.jsonl) and
[dispatch](real-cli/constructor-binding.jsonl) groups contain 48, 31 and 35
programs. Both checking modes now accept 33, 19 and 5 respectively, up from
7, 0 and 4 on the intersection checkpoint. All 228 native results match
CPython 3.14.5. Both modes reject the remaining 57 programs. They include
unsupported valid calls as well as negative tests. ASan covers generated
code with leak detection disabled. The replay tool isolates each installed
module tree from the entry directory. It can also record cases where full
source checking refuses a body outside the reachable program.

All 29 Click interpreter cases completed. Each O3 build stopped at
`click/core.py:1361:78` with `expected str, got object value` on the
mapping passed to the context constructor. The method combines caller
keywords and settings from an instance. A proof for direct top-level
forwarders does not establish the allowed values after that merge.
No native client executed.

### Branch-initialized literal slots

`classes/inheritance.rs::branch_slots` reserves an annotated layout or
an initial-store constraint for a declared literal slot assigned under
`if`. Reservation supplies no presence fact. `classes.rs::initializer_branch`
still checks reads in source order and requires each continuing path to
establish the fields. Simple synchronous comprehensions may bind one
local iteration variable. Deferred generator expressions cannot close
over the partially initialized receiver through this rule.

[Conditional stores](real-cli/conditional-slots.jsonl) records 46
programs. One passed both checkers before the change and 26 pass now.
The 104 native comparisons match CPython 3.14.5, including generated-code
ASan runs without leak checking. Twenty programs are still refused in
both modes. Cases include nested control flow, renamed receivers,
comprehensions, incompatible writes, missing initialization, early reads
and receiver escape. This check does not establish safety for arbitrary
user callbacks or deferred bodies.

The O3 builds of the unmodified Black entry and packaging client reached
`@functools.total_ordering` at `packaging/_ranges.py:71:1`. The 10 and
13 interpreter references completed. Neither native client ran.

### Observe the call slot separately from invoking it

`modules/reachability.rs` leaves an ordinary synchronous Python
`__call__` implementation outside the initial reachable set when it
has no decorators, type parameters or default effects. Definition-time
work and provider handling are retained. Class metadata records the
slot independently. `frontend/dispatch.rs::require_call_slots` requests
implementations for the concrete layouts at actual uses. This includes
calls through a weak proxy, a saved method and a default factory.
`callable(value)` evaluates the receiver once and looks at its actual
class. Direct and saved `value.__call__` uses still check the body.

[Demand](real-cli/callable-demand.jsonl) and
[layout](real-cli/callable-layouts.jsonl) cover 80 programs. Both
checkers accept 49 and reject 15. Sixteen more pass reachable checking
only because an unsupported body is outside the reachable graph.
The ledger keeps these cases separate. Every accepted path matches
CPython 3.14.5 (244 comparisons including ASan with leak detection
disabled). The cases include a constructed subclass with an invalid
operation behind an input-dependent branch. Its reachable call is
rejected even when the interpreter input skips that branch.

The two Click greeting clients reached `click/core.py:2357:13` on a
sequence fallback. The independent invocation client reached dynamic
named formatting at `click/core.py:1408:17`. All 29 interpreter cases
completed. No native client ran. Excluding an unused call path does
not solve the context-keyword merge when that path is invoked.

### Rich ordering and observable comparison order

`functools.total_ordering` on a checked source class records the
highest-priority implemented root (`__lt__`, `__le__`, `__gt__`, `__ge__`).
Explicit comparisons retain precedence. For an exact pair of receivers
`frontend/records.rs::total_order` evaluates both operands once and
branches before invoking equality. False results, identity fallback,
method side effects and exceptions remain observable. Unsupported
mixed layouts, direct generated-method calls and dynamic decline through
`NotImplemented` remain gaps. This does not implement general reflected
rich comparison.

The first build sorted the four values 17, 5, 1, 5 correctly but called
`__lt__` five times. CPython called it seven times. All four roots exposed
a [trace difference](real-cli/comparison-failures.json) in all four modes.
A callback that raises at the sixth comparison makes this a control-flow
error. A change confined to the runtime corrected these cases with the
same compiler binary. `objects/stdlib/comparator/runs.rs` handles
equal plateaus, stable binary insertion, power-based scheduling,
directional galloping and restoration of the unconsumed values on a
failed comparison. The target for this observable order is
[CPython 3.14.5](https://github.com/python/cpython/blob/v3.14.5/Objects/listobject.c).
Python does not guarantee identical schedules across releases.

[Ordering roots](real-cli/ordering-roots.jsonl) has 44 programs, of which
34 now pass both checkers and match at O0, O3, full O3 and generated-code
ASan. Ten are still rejected. [Callback sorting](real-cli/callback-sort.jsonl)
adds 11 matches, including three existing callables fixtures, imported
handlers, exceptions, ties and a changing comparator. That gives 180
successful native comparisons. Leak detection was disabled.

The [standalone differential](real-cli/comparator-schedule.json) compares
the entire list of operand-index pairs and final permutation, including
after an exception. Two runs gave the same digest over 74,478 schedules,
67,078 injected exceptions and 6,503,126 comparisons with inputs up to
4,096 items. This test invokes the actual Rust sort in isolation. Only
the native programs above exercise compiler lowering and the callback ABI.
Run after the locked runtime build with CPython 3.14.5 on PATH.

```sh
out=$(mktemp -d)
dep=$(find "${CARGO_TARGET_DIR:-target}/debug" -name 'libsmallvec-*.rlib' -print -quit)
rustc +1.100.1 --edition=2024 --extern "smallvec=$dep" -C opt-level=1 \
  -C debug-assertions=yes -C overflow-checks=yes -o "$out/trace" tests/comparator_trace.rs
python3.14 -IBu tests/comparator_trace.py "$out/trace" > "$out/summary.json"
cmp "$out/summary.json" docs/real-cli/comparator-schedule.json
```

Black and the packaging client completed 10 and 13 interpreter cases.
The O3 builds reached the annotated class default in
`packaging/_ranges.py:88:5`. That records declaration progress. Neither
entry ran natively or demonstrated end-to-end range comparison.

### Read-only sequence fallback and shared methods

`frontend/truthiness.rs` keeps the selected owner of a read-only
sequence in `xs or (...)`. Only the reached fallback is converted,
with the existing element and truth tests. In `frontend.rs` an eligible
shared instance method uses one tagged list/tuple signature for
`Sequence[str]` across layouts. The method body must still pass the
read-only proof in `frontend/sequences.rs` and overrides must agree.

* [Fallbacks](real-cli/sequence-fallbacks.jsonl) grew from 4 to 29
  accepted out of 38, including empty and nonempty sources, alias
  mutations, and imported definitions.
* [Shared methods](real-cli/sequence-methods.jsonl) grew from 0 to 19
  accepted out of 36. All 48 accepted programs matched CPython in the
  four native modes, 192 comparisons.
* [Additional boundaries](real-cli/sequence-limits.jsonl) record 51
  programs still rejected by both snapshots. Across all three files 77
  rejections describe the current boundary, including valid programs
  with more general returns, mutation and unsupported parameter layouts.
  No native execution is counted for these. The generator case consumes
  its output to avoid comparing address-dependent reprs.

Click and the default client completed 20 interpreter cases. Both O3
builds now reach `click/core.py:2359:64`, passing an erased argument to
a selector expecting a type or a parameter instance. Neither ran natively.

### Runtime formatting of selected named fields

`types.rs::named_format_field` admits supported scalar, homogeneous
sequence and nullable layouts. `objects/stdlib.rs::format_named`
projects each requested tagged value and uses the scalar formatting
rules for widths, precision, numeric flags and conversion. Conversion
precedes expansion of a nested specification. Unselected fields do not
trigger conversions. Attribute chains, indexed fields, arbitrary objects
and arbitrary nested specifications remain outside this change.

The [formatting replay](real-cli/named-formats.jsonl) includes UTF-8
and ASCII conversion, alignment, dynamic width, repeated fields, missing
names, braces and exception order. Both checkers accepted 48 of 51
programs, up from 5. All 192 native runs matched CPython. The three
remaining rejections include record, erased-value and heterogeneous
sequence fields. The earlier snapshot is a checking baseline only.
The invocation client completed 9 interpreter cases. Its O3 build
advanced to unpacking the call at `click/core.py:1414:20` and ran no
native cases.

### Annotated class data on slotted and ordered roots

`classes/constants.rs` accepts the exact `None` literal for an explicit
`None` annotation. A slots declaration can coexist with class data of
other names. The final layout and class namespace checks still decide
the allowed writes. `classes.rs::ordering_decorator` recognizes the
resolved standard decorator for the same data initialization rules.
Shared owners remain in the class namespace in declaration order.

[Class data](real-cli/annotated-class-data.jsonl) covers plain, slotted,
ordered and imported declarations. Both checkers advanced from 7 to 36
of 51. There were 144 native comparisons with CPython and no differences.
Fifteen rejections include missing slots, unsupported mapping operations
and incompatible declarations. A conflict inside a try statement stops
at unsupported syntax, so that case alone does not prove slot conflict
handling. Separately moving each of three decorator imports after the
class gave CPython NameError and a use-before-import diagnostic in both
checking modes on the subsequent class-guard build.

Black and the packaging client completed 23 CPython cases. Both native
builds stopped at `packaging/_ranges.py:263:5` on a user-defined hash
in a subclass. No native cases ran.

### One keyword-rest mapping on a bound call

`frontend.rs` resolves the receiver once. `frontend/records.rs`
recognizes a single spread on a bound source method with only
positional-only or variadic slots after binding the receiver and
before `**rest`. Normal binding in `frontend/calls.rs` checks the
receiver's name if it can be supplied by keyword, then supplies a
separate mapping to the callee. A positional-only receiver's name
remains a legal entry in that mapping.

All 36 [method cases](real-cli/method-rest.jsonl) previously stopped.
Both checkers now accept 22, including imported, overridden and
inherited methods, side-effecting receivers and operands, mapping
exceptions, mutations and duplicate receiver names. All 88 native
comparisons matched CPython. The other 14 include additional named
parameters, multiple spreads, explicit plus spread, saved and unbound
methods, and incompatible or unresolved element layouts.

The invocation client completed 9 CPython cases. Its O3 build now
stops at `click/core.py:1414:31` on the optional callback. No native
case ran.

### A first concrete equality and hash pair on a derived class

`classes.rs` now permits a fixed record to provide the first checked
equality and hash implementations over a single plain storage parent.
Neither descriptor may already be bound by that parent. The existing
exact-layout comparison, hash validation and implicit disabling of
inherited hash on an equality-only subclass still apply. A concrete
parent override needs separate proof.

Of 39 [key programs](real-cli/inherited-keys.jsonl), 25 passed both
checkers, up from 2. All 100 native comparisons matched CPython.
Fourteen rejections remain, including an isinstance-based decline,
heterogeneous calls, attempted replacement of a parent protocol and
unsupported key operations. These tests do not establish general
cross-layout comparison or tuple hashing.

The Black and packaging clients completed 10 and 13 interpreter cases.
Both O3 builds stopped at `packaging/version.py:137:5` on a type-only
property in the class body. Neither produced a native executable.

### Bound-method lookup before a guarded field read

`frontend/records.rs::inert_local_method` checks every concrete layout
of a local receiver. Only a synchronous undecorated instance method,
with no field or static binding intercepting the name, can precede a
guarded first argument without invalidating its presence proof.
No assumption about the entered method's effects is needed.

[Guarded reads](real-cli/guarded-method-reads.jsonl) advanced from 2 to
20 accepted out of 31, with all 80 native results matching CPython.
Both checkers rejected the seven counterexamples with possible mutation
through aliases, getters, callbacks, computed receivers and earlier
arguments. Four valid cases including keyword-only reads still stop.
Another 58 prior field-read cases retained their checking outcomes
(32 accepted, 26 rejected). These 58 were checked only.

The invocation client completed all 9 interpreter cases. Its O3 build
now reaches the same class-selector mismatch as the other two clients
at `click/core.py:2359:64`. No native case ran.

### Class methods under typing guards

`modules/reachability.rs::class_typing_guard` checks the resolved
`typing.TYPE_CHECKING` binding, the scope of the root and a preceding
eager import. A bare or qualified alias can guard type-only methods,
uninitialized annotations and pass, a single live else method, or a
single live method under negation. `classes.rs` preserves the positions
of later class data. No runtime attribute is created for a property
declared only for a type checker.

The [42 class guards](real-cli/typing-guard-methods.jsonl) advanced
from 1 to 32 accepted in both modes. All 128 native results matched
CPython. Class shadowing, global rebinding, lookalike names and calls
with effects remain rejected, along with some valid cases. Two aliased
ellipsis declarations still trigger empty-body diagnostics. Both
checkers separately rejected six late imports with and without an
else arm. CPython raised NameError for each.

Black and packaging completed their 23 reference cases. Both O3 builds
reached `packaging/version.py:148:5` on the explicit ordering method.
No native cases ran.

### Source initializers and class selectors

`frontend/inference/selectors.rs::forward_selectors` follows an
unconditionally bound parameter into a resolved class constructor.
The signature and the method table must agree on the representation
of a class selector or its nullable form. Every actual call is checked.
Rebinding, unproved values and unrelated class arms cannot justify
converting an erased object to a class selector.

The [55 constructor selector cases](real-cli/constructor-selectors.jsonl)
went from 3 to 34 accepted by both checkers. The other 21 still reject.
All 136 native runs matched CPython, including the full check and
sanitizer variants. The four unchanged Click clients completed their
42 reference cases. O3 stopped at `click/core.py:2465:23` on a read of
an interface attribute. No native client cases ran.

### Explicit ordering methods

An exact pair of fixed-layout operands may use a declared Boolean
`__lt__`, `__le__`, `__gt__` or `__ge__`. The opposite comparison is
available as a reflected method when the direct slot is absent. A
single ordering operation gives no license to synthesize the others.
Sorting can use the checked strict-order callback. Mixed operands,
unproved base dispatch and unsupported returns still require more work.

The [68 ordering cases](real-cli/explicit-order.jsonl) include
side effects, missing operators, reflection, imports and sorting.
Both modes went from 0 to 43 accepted and retained 25 rejections.
The 172 executions matched CPython. The two real Black and packaging
drivers ran 23 reference cases. O3 stopped at
`packaging/version.py:178:5` on `__ne__` before native execution.

### Data declared by abstract base classes

A bare annotation does not create a Python class attribute. For a
closed source ABC, `frontend/records.rs::interface_data_type` reads
a scalar hint only when it does not replace a binding. The concrete
layout supplies the actual field, class value or property at runtime.
A missing value raises AttributeError. Custom attribute delegation
and incompatible results do not qualify for the dispatch.

Both checkers now accept 31 of the [53 interface data cases](real-cli/interface-data.jsonl)
and reject 22. Previously all 53 rejected. The 124 native comparisons
matched CPython. In addition, tokenize passed 31/31 and Black grammar
passed 11/11 at O0, O3, O3 plain native and O3 with address sanitizing
(leak detection disabled). These are separate from Black's full CLI.

The four pinned Click clients completed 42 reference cases. Three O3
builds stopped on the unpacked base call at `click/core.py:3004:9`.
The invocation client stopped on the conditional local definitions
at `click/core.py:2591:13`. No native client cases ran.

### Exact inequality and guarded comparisons

An explicit `__ne__` has its own dispatch. Equality, including the comparison
used by containers, keeps its own implementation. A leading unshadowed
`if not isinstance(other, Owner): return NotImplemented` can be eliminated
only for a verified input type satisfying that exact nominal check. The
dormant return checker reuses the same source ranges as body checking.
Other return errors remain visible, including unrelated dormant functions
under full checking. Mixed or optional operands without a proof stay blocked.

* [Explicit inequality](real-cli/explicit-inequality.jsonl) increased from 1 to 31 of 51 under both checkers, with 124 matching executions.
* [Guarded order](real-cli/guarded-order.jsonl) increased from 43 to 52 of 68, with 208 matching executions.
* [Guarded returns](real-cli/guarded-returns.jsonl) rose from zero to 11 of 38 in both modes and seven more in reachable mode. All 65 applicable executions matched.

Black and packaging completed 10 and 13 CPython cases. Both O3 builds
stopped at `packaging/version.py:612:5` on a hash declaration. Neither
native entry point ran.

### Unpacked arguments to bound initializers

A resolved ordinary parent initializer accepts a trailing mapping after
positional and explicit keyword arguments. Binding skips the receiver,
uses the defining parent's signature, evaluates each argument once and
preserves qualified duplicate-key errors. No general callable
or dynamic base lookup is assumed.

Both checkers accepted 47 of [59 base calls](real-cli/super-keywords.jsonl),
up from zero. Twelve rejected. All 188 native comparisons matched.
Click, default and guess completed 9, 11 and 13 CPython cases. The three
O3 builds next stopped on the erased `type` argument at
`click/core.py:3006:18`. No native client ran.

### Resolve dictionary aliases before choosing a fallback

A writable parameter or field may still become an alias of a parsed
document. Defer the ordinary dictionary fallback until field propagation
has stopped changing the inferred layouts. This preserves shared writes
in either caller order. Unproved mutable defaults still reject.

* [Document aliases](real-cli/document-aliases.jsonl) rose from 2 to 8 of 16, with 32 matching native executions.
* [Mapping controls](real-cli/map-controls.jsonl) rose from 6 to 14 of 45, with 56 matching native executions.

A separate 49-program contract run found an independent correctness issue.
Both checkers accepted 39 programs. Of 156 native executions, 152 matched.
All four modes printed `builtins Marker` for a user-defined exception
where CPython printed `__main__ Marker`. This needs a correction to
nominal class metadata and a fresh replay. No full-contract pass is claimed.

### Library checks and independent execution

The original compiler library run produced 700 passes, eight failures
and one ignored test. The shared parsed-map alias issue was fixed in the
previous change. The remaining expectations now exercise the supported
contracts and preserve wrong-value and unsupported-operation controls.
They cover local provider imports, guarded imports, iterable annotations,
open modes and encodings, type metadata and dynamic formatting.
In particular, accepting an exception class attribute during checking
does not establish that its native value is correct.

All eight affected test filters passed. The full compiler library rerun
completed with 708 passes, no failures and one ignored test in 1,443.48 s.
The earlier runtime suite had 475 passes. These are library unit results.
The independent exception metadata mismatch recorded above remains open
at this revision.

### Forward class selectors to the resolved base

Initializer inference follows a verified zero-argument `super().__init__`
to the lexical storage base. The receiver is already bound. A named
parameter can carry the class selector through the explicit arguments.
An arbitrary unpacked dictionary never proves the selector's type.

Both checkers moved from zero to 28 accepts among
[46 base-selector cases](real-cli/base-selectors.jsonl). The remaining
18 rejected. All 112 applicable native executions matched CPython.
The 55 earlier initializer controls went from 34 to 35 accepts and kept
every previous acceptance. The newly accepted `inherit` also matched
in all four native modes.

The pinned Click, default and guess clients completed 33 CPython cases
and all stopped during O3 compilation at `click/decorators.py:371:15`.
The selected class now needs a compatible factory signature.
No native client cases ran.

## Replacing a complete equality and hash pair

In `classes.rs`, `plain_key_parent` and `replaces_key_pair` check a single
plain source parent and both explicit declarations before enabling the
ordinary checked pair on a subclass. The existing signature and method
checks still apply. A partial override cannot borrow this permission,
including when reachability omits the unused method body.

Full and reachable checking agreed. The [replacement cases](real-cli/replace-key-pair.jsonl)
went from 1 to 38 accepted out of 58. The [earlier key controls](real-cli/key-controls.jsonl)
went from 27 to 28 accepted out of 39. All 264 applicable native comparisons
matched CPython 3.14.5. The other 31 programs were rejected.

The unchanged packaging specifier and Black entry points completed 13 and
10 CPython cases respectively. Both O3 builds stopped before execution at
`packaging/version.py:859:5` on stacked method decorators.

## Typed options in a direct base initializer

`frontend/keyword_forwarding.rs::source_options` splits a single,
nonescaping `**options: Any` forwarded in a first lexical
`super().__init__` call. Remaining checked parent parameters become
keyword-only slots with scalar or resolved enum defaults from the defining
module. The residual dictionary reaches the real base binder for unknown
keys. Shadowing, possible duplicate positional bindings and a second use
of the dictionary prevent this transformation.

Both checkers moved from 0 to 39 accepts in the
[68 option cases](real-cli/base-options.jsonl) and from 47 to 54 accepts
in the [59 earlier base-call cases](real-cli/super-options.jsonl).
All 372 applicable native comparisons matched CPython. Both checks
rejected the remaining 34 programs. The same three Click clients completed
33 CPython cases and still stopped at `click/decorators.py:371:15` in
O3 compilation. They need a compatible constructor signature.

## Normalized class factory calls

`types.rs::set_constructor_signature` records the checked callable
shape for a class after initializer normalization. The nominal class
identity is unchanged. Both inferred selectors and forwarded keyword
slots now update the callable shape. Subclass binding still checks the
initializer's names, argument layouts and defaults.

The [52 factory cases](real-cli/factory-selectors.jsonl) went from
1 to 39 accepts in both checking modes. All 156 native runs agreed with
CPython and both checks rejected 13 cases. The same 33 Click CPython
cases completed. All three O3 builds reached `click/decorators.py:374:43`
and rejected an erased value in place of a three-argument callback.
No native CLI cases executed.

## Deprecated property access and guarded imports

`classes.rs::property_deprecation` accepts a resolved
`warnings.deprecated` with a literal message and default category and
stack level, inside a property or its setter. The call builder in
`frontend/warnings.rs` evaluates the operands first, emits the warning
for the selected accessor at the access site, then calls its body.
`modules.rs::version_declaration` resolves a single sealed declaration
import under a proven true version test. Other effects and unknown
bindings retain their ordinary initialization requirements.

The [62 accessor cases](real-cli/deprecated-properties.jsonl) had no
full accepts and four reachable-only accepts before this change. Now
48 pass both checks. The [36 version cases](real-cli/version-imports.jsonl)
went from zero to 14 accepts in both modes. The other 36 programs
were rejected in both modes. All 248 native comparisons matched CPython.
Another [10 warning programs](real-cli/accessor-warnings.jsonl) matched
in all four modes including stderr, source location, filtering and
evaluation order. Those runs compare the actual temporary path before
normalizing it for storage. In [9 negative controls](real-cli/decorator-origins.jsonl)
CPython raised NameError or TypeError in the class or import path. Both
checkers rejected each program. That is a diagnostic gate, not native
execution of the error.

```sh
"$CP" -B tests/accessor_warnings.py --compiler "$IMRE" --runtime "$RUNTIME" --clang "$CLANG"
"$CP" -B tests/deprecation_origins.py --compiler "$IMRE"
```

The 13 packaging and 10 Black CPython cases completed. Both unchanged
O3 builds advanced to `packaging/version.py:433:9`, where the initializer
uses a `try` with an aborting exception handler. No native cases ran.

## Protected stores and aborting initializer handlers

`classes.rs::initializer_paths` now accepts a protected suite when only
the successful path can reach the next statement. Every handler must
raise and may rely only on fields established before the suite. Reject
receiver rebinding, publication of a partial receiver, `except*`, `else`
and `finally` in this form. A bare early return requires every declared
field and the necessary base initialization on that path.

Of [50 initializer programs](real-cli/initializer-abort.jsonl), both
checkers went from zero to 22 accepts. All 88 native comparisons matched
CPython 3.14.5 and 28 programs remained rejected.

The 13 packaging and 10 Black reference cases completed. Both O3 native
builds stopped before execution, now for different reasons. Packaging
reported `352:12: Imre: unsupported exact type annotation` on
`local: LocalType | None`. The file name was absent from the diagnostic.
The pinned source identifies `packaging/version.py`, which assigns
`LocalType = tuple[int | str, ...]`. Black reached
`black/handle_ipynb_magics.py:402:23`, where the base `ast.NodeVisitor`
lacks a checked native implementation. Exercise both clients independently.

## Rust 1.101.0 and exception class metadata

See the [toolchain and allocation checks](iteration/rust-1.101.md),
[raw gate matrix](iteration/pin-matrix.jsonl) and
[bounded allocation policy](allocation-policy.md). The runtime now uses
stable allocator-aware Box and keeps a fallible allocation helper. A
shared runtime owner still occupies one word. This migration leaves the
measured [performance baseline](../benchmarks/diagnostic_report/README.md)
unchanged.

The native exception descriptor now distinguishes an entry module
from an imported module. The qualified diagnostic spelling remains
available when propagating an error. Direct class attribute reads and
boxed exception paths expose the short class name, including for
qualified library exceptions. The [original mismatches](iteration/exception-before.jsonl)
include a CSV exception whose direct class name was `_csv.Error`
instead of `Error`. The corrected direct and erased observations agree.

| Replay family | Pass both checks | Rejected by both | Native comparisons | Phase receipts |
|---|---:|---:|---:|---|
| [Exception class origins](real-cli/exception-class-modules.jsonl) | 34 | 9 | 136 | [447](iteration/pin-exmeta-stages.jsonl) |
| [Qualified names](real-cli/qualified-exceptions.jsonl) | 4 | 0 | 16 | [51](iteration/pin-qual-stages.jsonl) |
| [Language contracts](real-cli/language-contracts.jsonl) | 39 | 10 | 156 | [511](iteration/pin-contracts-stages.jsonl) |

All 308 native comparisons matched CPython 3.14.5. Each accepted
program ran at O0, O3, all-definitions O3 and O0 with AddressSanitizer.
Each rejected program ran on CPython and both checkers. The receipts
include the original executable and input identities, stage outputs and
times, selection and completion. No case was deferred. Rerun each
family by its file stem with `tests/real_cli_replay.py`. Request
`--mode O0 --mode O3 --mode allO3` for the complete semantic replay,
then run `--mode asan` separately. The historical sanitizer runs here
instrument generated code and use the normal Rust archive. Current
selection and deferrals follow [the iteration policy](iteration.md).

The pinned toolchain reproduced 31 tokenize and 11 Black grammar cases
in each of four configurations. At this checkpoint the four Click
drivers still stopped at `click/decorators.py:374:43` on the forwarded
callback. Packaging stopped on `LocalType` at line 352 and Black on
`ast.NodeVisitor` at `black/handle_ipynb_magics.py:402:23`. All six
CPython client suites ran, with 42 Click, 13 packaging and 10 Black
cases. No complete native client executed. See the [iteration policy](iteration.md)
for the separate edit-to-verdict experiment.

## Forwarding a callable through an options dictionary

A closed set of keyword names can include a callable without converting
that callable to an arbitrary Python object. The
[frontend](../crates/imre-compiler/src/frontend/keyword_forwarding/callbacks.rs)
gives the proven callback a typed slot. The remaining keys use the usual
pack. It checks direct use, rebinding, capture and mutation before moving
the slot. For a local default callback, the original producer still runs
and a supplied value, including explicit None, still wins.

The adapter accepts an erased argument only for proven truth tests, with
ordinary evaluation of side effects, exceptions and cleanup. Passing that
argument on, returning it, or depending on a more specific type needs a
separate proof. The generated call and return use the same ownership and
exception rules as other typed helpers.

| Replay file | Both checkers accept | Reachable only | Both reject | Native comparisons |
|---|---:|---:|---:|---:|
| [Callback forwarding](real-cli/forward-callback.jsonl) | 27 | 0 | 27 | 108 |
| [Truth and effects](real-cli/callback-values.jsonl) | 27 | 0 | 17 | 108 |
| [Closure lifetime](real-cli/callback-closures.jsonl) | 9 | 2 | 27 | 42 |

The original compiler at `cd8809df` rejected all 136 programs. All
258 comparisons on the new pair matched CPython 3.14.5. Full acceptance
includes O0, O3, all-definitions O3 and address checking at O0. In
`kw_forward` and `mapped_factory` the complete checker still rejects
an object passed to a boolean parameter. Both ran in the three reachable
modes. A checker refusal alone says nothing about execution.

Two rejected controls printed the CPython address of a flag instance and
failed the original byte comparison. Both comparisons now ask whether
the returned object is None. [Original observations](real-cli/callback-addresses.jsonl)
retain the programs, address-normalized differences, raw hashes,
diagnostics and selection. All 42 unaffected cases are included unchanged.
The original two result records have digest-only entries in the
[truth receipts](iteration/callback-values-stages.jsonl). The
[fresh rechecks](iteration/callback-recheck-stages.jsonl),
[forwarding receipts](iteration/forward-callback-stages.jsonl) and
[closure receipts](iteration/callback-closures-stages.jsonl) keep their
full results. The first two refusals remain refusals on the deterministic
observations.

The unchanged Click diagnostic moved from `decorators.py:374:43`
to `core.py:3023:27`. The latter requires reasoning about both boolean
singletons. This is a checker observation. Complete Click and Black
execution remains open.

## Narrowing a union after checking both boolean singletons

The [type checker](../crates/imre-compiler/src/frontend/unions.rs)
tracks True, False and other values separately for a single assigned local.
It combines identity comparisons, negation and short-circuit expressions.
This includes the false edge of an earlier clause. A definite projection
requires an exact two-member union containing bool. Excluding both
singletons preserves a possible None. Excluding one cannot prove that a
value belongs to the other member. Calls, comparisons by value, writes,
attributes and tests of different locals cannot supply this proof.

The [49 programs](real-cli/singleton-guards.jsonl) include equal integers,
nullable values, multiple clauses, mutation and a changed module path.
Both checkers accepted 27 and rejected 22. The accepted programs gave
108 CPython matches in reachable O0 and O3, all-definitions O3 and
generated-code ASan O0 with leak detection off.
[Stage receipts](iteration/singleton-guards-stages.jsonl) retain the
individual tool, input and result hashes. The comparison starts from
the pinned Rust checkpoint. The Click diagnostic advanced from
`core.py:3023:27` to `core.py:3171:12`, which compares an erased
value with a boolean singleton.

## Compatibility checkpoint with separately instrumented Rust

The [entry matrix](iteration/compatibility-matrix.jsonl) was collected
with Rust and Cargo 1.101.0, CPython 3.14.5 and the same pinned wheels.
All 31 tokenize cases, including the original 19, and all 11 Black
grammar cases matched at O0, O3, plain-native O3 and O0 with both
generated code and the Rust runtime under ASan. The 168 comparisons
cover these two clients only.

CPython completed another 42 Click, 13 packaging and 10 Black cases.
All six of those native builds still stopped before execution.

| Unchanged client | First blocking location | Construct |
| --- | --- | --- |
| Click, default and guess | `click/core.py:3471:44` | `isinstance` against the Enum base |
| Click invoke | `click/core.py:2591:13` | local definitions within conditional branches |
| Packaging specifiers | `packaging/specifiers.py:407:23` | nullable union of an interval tuple and index |
| Black | `black/handle_ipynb_magics.py:402:23` | subclassing `ast.NodeVisitor` |

### Source changes and limits

* [Boxed booleans](real-cli/boxed-bool.jsonl) compare the original
  erased value with True or False by singleton identity. An integer of
  the same value is distinct. See `frontend/enums.rs` and the runtime
  `objects/exceptions/imports.rs`.
* [Nullable aliases](real-cli/nullable-alias.jsonl) use
  `modules/type_aliases.rs::builtin_union` only for eager alias
  arguments. Each operation must be safe before flattening.
  Shadowed names, overloaded operators and `None | None` cannot use
  the rule. [CPython errors](iteration/alias-failures.jsonl) include
  19 separate negative cases. Both checkers refused all 19.
* [Sequence forwarding](real-cli/sequence-forwarding.jsonl) relies on
  `frontend/sequences.rs::iteration_only`. A synchronous iterable
  parameter used solely as a loop or comprehension input can take
  an existing read-only list or tuple view. Captures, mutations and
  escapes cannot establish that proof.
* [Scalar captures](real-cli/captured-scalars.jsonl),
  [docstrings](real-cli/documented-captures.jsonl) and
  [inference](real-cli/inferred-captures.jsonl) exercise
  `frontend/nonlocal_cells.rs`. Direct synchronous local functions
  can share a dominated scalar binding. The private one-element list
  preserves writes across siblings and failed calls. The owner cannot
  be named by Python. The whole lexical scope is checked, including
  dormant writes. Both checkers refused 18 further
  [negative cases](iteration/nonlocal-failures.jsonl).
* [Guarded reads](real-cli/immediate-read.jsonl) reuse a field proof
  for a single immediate read with the same owner, slot and storage
  type. See `frontend/records.rs::guard_immediate_field` and
  `frontend/unions.rs`. Intervening effects cannot preserve the proof.
* [Interpolation](real-cli/scalar-interpolation.jsonl) reuses the
  runtime scalar conversion for default f-string formatting of
  supported tagged values, including nullable payloads. Explicit
  conversions and format specifications retain their own checks.

### Integration evidence

Both checkers accepted 227 of 355 programs and refused 128. The
accepted programs produced 681 exact CPython comparisons at reachable
O0, reachable O3 and all-definitions O3. A refusal can be a valid
Python program outside the supported subset. The manifests include
the source, prior diagnostics, final results and reference bytes.
Use `tests/real_cli_replay.py` with a suite stem, the pinned tools and
`--mode O0 --mode O3 --mode allO3`. The corresponding
per-stage hashes and durations are in `iteration/*-stages.jsonl`.

One previous refusal, `nonlocal_write`, became supported after shared
cells landed. The original [sequence run](iteration/sequence-forwarding-stages.jsonl)
records the stale contract. A [fresh run](iteration/sequence-expanded-stages.jsonl)
confirmed both checks, CPython and all three native modes. It also
passed the separate instrumented run. The program counts once.

The [library evidence](iteration/compatibility-library.json) covers
478 runtime and 708 compiler tests. The separately selected slice
oracle agreed on all 1,512 inputs in both implementations. Its two
mutants diverged on 35 and 1,115 inputs, including 721 cleanup-only
differences in the latter. Workspace formatting and all-target
Clippy with warnings denied passed. The source includes the associated
mechanical Rust 1.101 lint corrections.

The [instrumentation notes](iteration/checked-runtime.md) report the
positive and negative controls, separate stage costs and 311 deferred
sanitizer cases. The [canary replay](iteration/compatibility-canary.json)
reproduced all 24 arms, the independent row audit, lifecycle evidence
and six generated-code sanitizer results. Follow the
[reproduction steps](iteration/rust-1.101.md) with the matrix above.
The canary used the ordinary Rust archive, leak detection was disabled,
and no performance estimate is updated by this correctness run.

Next, address the shared Enum check and the distinct invoke call graph,
then run the complete clients again. The tuple/index union and AST
visitor remain independent gates. Keep the [allocation design](allocation-policy.md)
behind these compatibility and measurement gates.

## Enum tests, guarded record fields and numeric equality

This checkpoint follows `aa1465ba`. The unchanged Click diagnostic
moved from `click/core.py:3471:44` through the guarded name and field
reads to a boxed comparison at `core.py:3725:28`. This is a
[checker observation](iteration/numeric-edits.jsonl). No Click or Black
native execution is credited here. Rebuild all pinned clients at the
next integration gate, including the distinct invoke path.

| Replay file | Accepted by both checkers | Rejected by both | Phase receipts |
| --- | ---: | ---: | --- |
| [Enum bases](real-cli/enum-roots.jsonl) | 39 | 33 | [stages](iteration/enum-roots-stages.jsonl) |
| [Guarded names](real-cli/enum-names.jsonl) | 8 | 46 | [stages](iteration/enum-names-stages.jsonl) |
| [Text enum providers](real-cli/enum-providers.jsonl) | 35 | 11 | [stages](iteration/enum-providers-stages.jsonl) |
| [Conditional functions](real-cli/conditional-locals.jsonl) | 32 | 25 | [stages](iteration/conditional-locals-stages.jsonl) |
| [Record fields](real-cli/record-fields.jsonl) | 27 | 20 | [stages](iteration/record-fields-stages.jsonl) |
| [Numeric equality](real-cli/numeric-equality.jsonl) | 43 | 14 | [stages](iteration/numeric-equality-stages.jsonl) |
| [Numeric bounds](real-cli/numeric-bounds.jsonl) | 5 | 7 | [stages](iteration/numeric-bounds-stages.jsonl) |

All 345 CPython 3.14.5 programs ran. Each of the 189 accepted programs
matched output, status and file effects in reachable O0, reachable O3
and full-check O3, for 567 comparisons. The 156 rejections include
valid Python outside these subsets. Each file retains its own before
build. The earlier builds accepted 17 across the seven groups, with
[two demonstrated wrong answers](iteration/enum-type-regression.jsonl)
for boxed text enum membership. The third printed boolean in each was
false on the original build and true on CPython and the corrected builds.
Use `tests/real_cli_replay.py` with the files above.

* `frontend/unions.rs` and `llvm/unions.rs` use the Enum provider and
  the actual tag of the value. A name read needs a guard on that same
  stable local. Repeated calls and attribute reads provide no such
  guarantee. `objects/string_enums.rs` returns an owned canonical name,
  including for aliases, after checking the live member table.
* `frontend/conditional_functions.rs` captures the branch decision once
  at definition time. The direct local calls share a checked signature.
  Escaping function objects and incompatible alternatives remain outside
  this transformation.
* A record field guard applies only to a matching immediate read on
  the proven edge. User code, possible writes and skipped tests invalidate
  the proof. Numeric equality keeps exact integers until the selected
  operation and evaluates operands in source order. This does not
  establish arbitrary object ordering or overloaded comparisons.

The [bounded ASan stage](iteration/numeric-address.jsonl) selected 37
programs, with 26 native matches, 11 rejections and 308 sanitizer
deferrals. Summed compilation and execution time was 277.288 seconds
on one lane, excluding oracle and checker work. A separate
[guard run](iteration/enum-address.jsonl) on the earlier name change
had nine native matches and seven rejections in 106.075 seconds of
compilation and execution. The [earlier](iteration/control2.jsonl) and
[current controls](iteration/numeric-control.jsonl) include the clean
and marked clients. Only the instrumented archive detected the marked
access. The [archive inspection](iteration/numeric-control-coverage.jsonl)
found eight-byte load and store instrumentation in 16 Rust runtime
objects each. These runs include generated code and the project runtime.
They exclude leak checking, the Rust standard library and uninstrumented
dependencies. The edit timings came from different changes under load.
Use the paired experiment in [iteration guidance](iteration.md) for
comparisons of iteration latency.

## Boxed ordering, observable keywords and class constants

After `3723a891`, the [unchanged O3 builds](iteration/layouts-matrix.jsonl)
for the Click example, default and guess clients stop on a dynamic
format field at `click/types.py:493:46`. Invoke still takes another path,
at `click/types.py:166:33` with an erased value passed to a UUID parser.
The independent failures remain `packaging/specifiers.py:407:23`
(interval tuple or index) and `black/handle_ipynb_magics.py:402:23`
(AST visitor). All 42 Click, 13 packaging and 10 Black CPython cases
ran. **No native executions of those six clients** are credited here.
The 31 tokenize cases, including the original 19, and 11 standalone
Black grammar cases matched at O0, O3, plain native O3 and ASan, giving
168 matches. Only the first gate attempted the six blocked builds.

| Replay file | Both accept | Both reject | Receipts |
| --- | ---: | ---: | --- |
| [Numeric ordering](real-cli/number-order.jsonl) | 53 | 10 | [stages](iteration/number-order-stages.jsonl) |
| [Observing keyword packs](real-cli/forwarded-keywords.jsonl) | 60 | 25 | [stages](iteration/forwarded-keywords-stages.jsonl) |
| [Selector forwarding](real-cli/forwarded-selectors.jsonl) | 23 | 2 | [stages](iteration/forwarded-selectors-stages.jsonl) |
| [Resolved defaults](real-cli/forwarded-defaults.jsonl) | 27 | 13 | [stages](iteration/forwarded-defaults-stages.jsonl) |
| [Constant guards](real-cli/class-constants.jsonl) | 31 | 30 | [stages](iteration/class-constants-stages.jsonl) |

CPython 3.14.5 ran 274 programs. Of these, 194 compiled under both
policies and matched status, output and file effects on reachable O0,
reachable O3 and full O3 (582 comparisons). The remaining 80 are
rejections, including valid programs beyond the supported subset.
The five matching pre-change runs accepted 22 in total.
Replay with `tests/real_cli_replay.py`. These programs use renamed
providers and clients, altered default values and independent branches.

* `frontend.rs` and `objects/boxed_values.rs` compare one boxed operand
  against an exact bool, int or float. A numeric default tells us nothing
  about a present key. Preserve operand order in errors, exact integer
  comparisons and unordered float behavior. User rich comparisons
  require separate dispatch.
* `frontend/keyword_forwarding/observations.rs` counts reads on a fresh
  pack. A private presence parameter distinguishes a missing keyword
  from an explicitly supplied default. It cannot be named by Python.
  Mutations, escaping packs, dynamic keys and extra reads cancel the
  split. `frontend/inference/selectors.rs` follows only the recorded
  copied keyword interval at the resolved base initializer.
* `frontend/unions.rs` checks the lookup on every possible receiver.
  All matching concrete layouts remain possible. Unsupported dynamic
  data, properties and writes prevent narrowing by the class constant.

The [Rust runs](iteration/layouts-libraries.jsonl) passed 480 runtime
and 708 ordinary compiler tests plus the separate ignored slice oracle.
Both implementations agreed with the oracle on all 1,512 rows. The two deliberately
wrong implementations differed on 35 and 1,115 rows, including 721
cleanup-only differences in the latter. Formatting and Clippy passed.
The ordering change checked 1,517 ABI symbols.

An earlier runtime command reused a newer test executable with an
additional formatter test. Its 481-pass result is **excluded**. In a
shared Cargo target, touch the frozen crate root only after checking
its content hash, recheck the hash, require Cargo's compilation line
for this exact source directory and verify the test list. Reuse across
the two compiler selections here was confined to that fresh executable.
Never use an unchanged target path alone as build evidence.

The [separate ASan suite](iteration/layouts-address.jsonl) selected 44,
with 31 native matches, 13 rejected and 230 deferred. Its one lane took
447.929 seconds compiling and 2.480 executing, excluding checker and
oracle work. [Initial](iteration/control3.jsonl) and
[final](iteration/tags-control.jsonl) clean and poisoned controls check
instrumentation. Archive inspections [before](iteration/control3-coverage.jsonl)
and [after](iteration/tags-control-coverage.jsonl) distinguish ordinary
archives from the instrumented runtime. Generated code and project Rust
objects were covered. Leak detection was disabled and the Rust standard
library and dependencies were outside this instrumentation.
[Edit timings](iteration/layouts-edits.jsonl) cover different edits
under load. Use the [paired experiment](iteration.md) for comparative
latency. No new performance estimate follows from these checks.

Next, preserve owner lifetimes and failure order during dynamic indexed
formatting, pursue the distinct inherited method path, and repeat the
unchanged clients at the next integration gate.

## Indexed formatting, conditional bindings and stored stream values

The [six unchanged O3 builds](iteration/display-matrix.jsonl) after
`f4abd666` ran 42 Click, 13 packaging and 10 Black CPython cases.
All six builds stopped before native execution. Click, default and
guess stopped at the statement in `click/utils.py:165:13`. Invoke
still passed an erased value to the UUID parser at
`click/types.py:166:33`. Packaging stopped at the union in
`packaging/specifiers.py:407:23` and Black at the visitor base in
`black/handle_ipynb_magics.py:402:23`. Separately, all 31 tokenize
cases (including the original 19) and 11 Black grammar cases matched
at O0, O3, plain O3 and instrumented O0 for 168 native comparisons.

| Replay programs | Both accept | Both reject | Checked stages |
| --- | ---: | ---: | --- |
| [Indexed formatting](real-cli/indexed-format.jsonl) | 79 | 11 | [receipts](iteration/indexed-format-stages.jsonl) |
| [Named fields](real-cli/format-members.jsonl) | 7 | 18 | [receipts](iteration/display-fields-stages.jsonl) |
| [Erased inputs](real-cli/display-inputs.jsonl) | 17 | 2 | [receipts](iteration/display-inputs-stages.jsonl) |
| [Branch assignments](real-cli/branch-values.jsonl) | 39 | 21 | [receipts](iteration/branch-values-stages.jsonl) |
| [Branch reads](real-cli/branch-reads.jsonl) | 31 | 16 | [receipts](iteration/branch-reads-stages.jsonl) |
| [Mutable stream fields](real-cli/stream-storage.jsonl) | 31 | 8 | [receipts](iteration/stream-storage-stages.jsonl) |
| [Presence after a join](real-cli/present-fields.jsonl) | 22 | 13 | [receipts](iteration/present-fields-stages.jsonl) |

Run these inputs through `tests/real_cli_replay.py`. CPython 3.14.5
ran all 315 programs. The source-matched pre-change checks accepted
31 under both policies. The integrated build accepted 226 under both,
with 678 matches on status, stdout, stderr and file effects across
reachable O0, reachable O3 and full O3. Both policies rejected 89,
including valid Python outside the supported layouts.

* The runtime in `objects/stdlib.rs` accepts a single sequence index
  on a named dynamic field. It acquires the selected value before a
  nested spec can change the list. The contract preserves heap effects.
  [Four old wrong results](iteration/indexed-regression.jsonl) raised
  ValueError instead of displaying the member or reporting IndexError.
  Arbitrary attribute chains and custom formatting remain outside this path.
* `frontend/inference.rs` proposes a common storage type when every
  arm assigns the local exactly once. Normal type and definite-assignment
  checks still apply. `modules.rs` limits a conditional import to its
  own suite and keeps the local shadow in the surrounding function.
* `frontend/inference/fields.rs` grows an eligible IO[Any] field's
  set of stream tags using concrete writes. Absence needs independent
  permission. Binary-only, text-only, weak and recursive fields keep
  their restrictions. A tag may differ at a join while both paths
  still prove the field is present. Argument effects run before display.

[Library verification](iteration/display-libraries.jsonl) includes
481 runtime tests, 708 compiler tests and the separate ignored slice
test. The running and final compiler test binary hashes agreed.
Materialized and fused implementations matched all 1,512 independent
oracle rows. Two incorrect variants differed on 35 and 1,115 rows,
721 of the latter on cleanup alone. Initial formatting reported one
indentation difference in `modules.rs`. The staged source removed four
leading spaces from that continuation. Only formatting and Clippy ran
on the corrected copy. The recorded build and tests used the original,
with the release delta and source hashes checked independently.

The [bounded ASan run](iteration/display-address.jsonl) selected 47
programs, with 36 native matches, 11 rejections and 268 deferred.
Compilation took 528.202 cumulative seconds and execution 1.829.
[Initial](iteration/control4.jsonl) and [final](iteration/edge-control.jsonl)
controls exercise clean and poisoned memory. [Before](iteration/control4-coverage.jsonl)
and [after](iteration/edge-control-coverage.jsonl) archive inspections
differentiate the ordinary runtime from instrumented project Rust
objects. Generated code was instrumented as well. Leak detection was
off. No coverage is claimed for Rust's standard library or dependencies.

One full O3 build of `stream` exceeded 300 seconds during overlapping
work under memory pressure. The failed log SHA-256 was
`67d0bbc2046c5e2a97e96d7be1436df1d578b7d1ed36ac1f268bde35bd96c21f`.
A fresh two-lane run of all 35 cases in that family, starting with
`stream`, finished in 460.428 seconds with zero failures. Only the
complete rerun contributes to the table. Keep resource admission
shared across concurrent suites, especially during Rust compilation.
[Formatting edits](iteration/display-edits.jsonl) and
[branch edits](iteration/branch-edits.jsonl) include time to the
first focused result and the unchanged client. These different edits
under load do not support a speedup estimate.

Next, check definitions inside handlers and the lifetimes of stream
iterators, then verify inherited dispatch against the independent
invoke path. Retain both unchanged package entry points as gates.
