# Generalization findings and limits

[Summary](README.md) · [Results](results.md) · [Reproduction](reproduce.md)

## Scope and method

I compared `ab39bb1093f2ff96ecbe21c2735812fdb8c917c6` (the parent of
BLACK32) with `f676baf9fe1a2e7ca3d0637a1569d6a2313b2040` (the last
performance checkpoint). The [manifest](coverage.tsv) covers all 188
changed files under `crates/`, including tests and data. There were 149
edits and 39 additions. I verified all 337 old and new Git blob IDs. The compiler accounts for 117 files, the runtime
66, the AST three and regex two. All changes outside `crates/` were
tests, benchmarks or documentation.

The [source screen](scan.json) found 23,198 nonblank lines whose trimmed
text was absent from the same earlier file. None matched the package and
module markers in `tests/generalization_scan.py`. Of 423 distinct quoted
identifiers, 103 also occur in the AST of the 53 Click, Black and
blib2to3 wheel sources (449 sites in the screen). For example,
`binary_reader` names a compiler-generated layout, while `exit_code`
actually constrained user declarations. `Details` and `fast` occur in
tests in `modules/reachability.rs:2642,3423`. `callback`, `color` and
`prompt` implement `ExitStack.callback`, the `argparse` color option and
the `getpass` parameter. See `frontend/contexts.rs:337`,
`frontend/argparse.rs:1111` and `frontend/stdlib.rs:1176`.
I traced selected paths in 15 language and runtime families. The two
holdout groups bring the total to 17 tested families. I found no
dispatch by Click or Black package path.
The screen misses removed code, moved identical lines and structural
assumptions. This was a targeted audit, with no claim of a line-by-line review of every file.

## Findings and changes

Source paths below are under `crates/imre-compiler/src` unless marked
runtime (`crates/imre-runtime/src`). Line references identify the
pre-audit revision. Function names identify the fixes.

* **Callbacks and readers.** `frontend.rs:12279` recognized every
  `Callable[[], bytes]` with that attribute chain. A descriptor check in
  runtime `objects/files.rs:1281` prevented a foreign context load, but
  assigned the wrong Python meaning. Thirteen programs with source methods
  treated an owner such as `Meter("München")` as a function lacking
  `__self__`. In three more, a bytes path or fd 0 appeared to have no
  name. All 16 cases exited successfully in O0, O3 and ASan with
  different stdout. The checker now keeps known source methods on the
  ordinary attribute path, including live mutations and property calls.
  `frontend/reader_names.rs::validate` follows assignments, formal argument
  permutations and private generator frames for an observed operand.
  `types.rs::binary_reader_layout` is shared with LLVM. Plain functions
  and `BytesIO` preserve their different errors. Opaque methods, mixed
  owners and non-text or unproved file names fail closed. The same
  signature elsewhere can still run. A callable passed through arbitrary
  containers or a function return can be refused even when safe.
* **Exceptions and receivers.** `classes/exceptions.rs:53–119`,
  `classes/constants.rs:259–282` and `classes.rs:1216` required
  `exit_code` and a particular initializer spelling in two exception paths.
  `positional_payload` proves a single annotated integer slot and one
  bound-parameter store on a direct RuntimeError, ValueError or Exception
  subclass. Omitted and keyword arguments stay out of `args`. Class
  integers remain separate and cannot replace an inherited descriptor.
  `classes/inheritance.rs:393`, `modules/type_aliases.rs:854` and
  `classes.rs:1755` imposed receiver names. Binding now uses the actual
  first positional parameter, also for explicit base initialization.
* **Dataclasses and regex.** `frontend/record_inputs.rs:16,118`
  recognizes very narrow post-init wrapping and scalar copies. It now
  checks lexical builtin reads. A receiver keyword collision is refused.
  `frontend/regex.rs::asserted_literal` accepts fixed spellings of the
  escaped substitution with the same boundary masks as `re.escape`.
  Escaped punctuation, empty needles and Unicode were tested. Groups,
  repetition, flags and formatted changes cannot take that shortcut.
  The mask is in `crates/imre-regex/src/replacement.rs:11–42`.
  Runtime `objects/regexes.rs:1095–1127` uses the Unicode 16 tables
  generated in `crates/imre-runtime/build.rs:42–69`.
* **Streams and unions.** `classes/text_streams.rs:8–79` recognizes one
  detach-finalizer shape. `attribute_delegate` reevaluates the lookup on
  each missing access. `frontend/inference/stream_{inputs,tuples}.rs`
  supplies candidates. `frontend/stream_guards.rs:41–174` checks boolean
  outcomes. Flipped guards, shadowing, effectful hooks and a different
  fallback were refused. An unannotated read and last-alias deletion
  still encounter type or lifetime restrictions.
* **Paths, tuples and generators.** Runtime
  `objects/paths/glob_names.rs` and `objects/posixpath/expansion.rs`
  model path spelling and expansion. The two path-only cases cover a small subset.
  Runtime `objects/records/tuples.rs:215–277` handles repeat and empty
  concatenation. The generator tests exercise tuple rows, mutation,
  resumption and early exit. A moving captured cell is still refused.
  `frontend/native_generators.rs:28–154` recognizes a particular guarded
  header and delegated row layout. The exact `_tokenize.TokenizerIter`
  binding in `frontend/itertools.rs:1–79` implements the CPython API.
  Arbitrary yield shapes are still unsupported.
* **Constructor inputs.** `frontend/records.rs::immediate_constructor_input`
  predates the review interval. When the first action was
  `self.rows = list(chunks)` the checker could pass a reusable list in
  place of a generator expression or `difflib.ndiff`. A second traversal
  returned the same rows again. A call to `len(chunks)` succeeded
  instead of raising TypeError. All six errors were visible at O0, O3
  and under ASan. The conversion now requires one read
  of the original iterator, a known binding of `list` in the declaring
  module and fixed arguments. Reusing the resulting list after
  `chunks = list(chunks)` remains valid. Unproven cases
  keep the original source expression. The current checker refuses an
  unmaterialized generator expression or ndiff iterator there. General iterator-parameter storage
  and suspended argument evaluation remain open.
  The first [intermediate build](intermediate.jsonl) allowed the
  renamed `ctor_reused` receiver and reproduced the double traversal
  in four modes. That case was originally rejected. It is outside the
  22 baseline failures. The final guard also covers it. Six of 15
  constructor tests ran in all four modes. A cross-module subclass now
  resolves the builtin in the module that declared the inherited method.
* **Imports and reachability.** `modules/local_imports.rs:41–285`,
  `modules/reachability/declarations.rs:25–135,312–490` and
  `modules/platform.rs:30–130` depend on binding and shape checks.
  Moved sibling providers, reassignment and shadowing were exercised.
  Observable decorators, marker loops and mutating branches were refused.
  `modules.rs:4497,4646` ties typing-only declarations and fnmatch to
  particular providers. The `parent` spelling in `modules.rs:2553`
  refers to `__spec__.parent`. The `TextWrapper` check at
  `modules/local_imports.rs:229` limits an eager import to an expected
  stdlib base. Neither checks an application class name. Runtime
  `objects/stdio/getpass.rs:239–245`
  embeds warning locations 66 and 99 for the pinned stdlib. Keep that
  version-specific assumption under review when changing Python pins.
  Missing optional imports also rely on a fixed Linux x86-64 glibc
  suffix list including `cpython-314-x86_64-linux-gnu.so` and `pyi`
  (`modules.rs:5279–5325`). The check is platform-gated.
  `classes/exceptions.rs` also maps bundled `unittest.SkipTest` to
  its standard qualified name. This depends on the bundled module tag.
* **Weak caches, cycles and initialization.** Runtime
  `objects/weak_dict.rs:98–128` releases replaced values outside the
  borrow. `frontend/recursive_fields.rs:10–88` checks the entire strongly connected
  component and restricts the traced storage kinds. Runtime
  `objects/records/cycles.rs:108–279` accounts for externally held
  containers before clearing internal links. `classes/init_hooks.rs:257`
  retains the assertions and child stores. `frontend/unittest_setup.rs:120`
  tracks presence separately from an assigned None for optional slots
  after partial publication. Duplicate children and failed initialization
  were observed through surviving references. Arbitrary finalizers,
  strong-value weak-cache cycles and general Python graphs remain open.
