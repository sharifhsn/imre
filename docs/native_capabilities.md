# Native representation and reflection

The compiler needs two answers about an expression. Which Python results and
effects can a caller observe? Which storage and calling convention preserve
those observations for every reachable value? A successful type check informs
the first answer. Imre owns the second. In particular, a type annotation alone
cannot prove that an alias stays alive, that a field was initialized or that a
future callback cannot replace it.

## Choosing an implementation

1. Collect the possible values at a program point from the linked module graph,
   calls, defaults, function captures, constructors and successful guards. Keep
   the declared contract separate from the concrete inputs. An `Any` annotation
   can have a single concrete caller. A base-class annotation can have several
   concrete layouts.
2. Record what can be seen or changed. Keep **reads, writes, deletes, identity,
   escape, suspension and exceptional exits** separate. Propagate facts through
   direct calls and bounded indirect targets. Joining control flow takes the
   union of possible effects and the intersection of guarantees. A missing
   summary cannot establish purity, initialization or a borrow.
3. Resolve a single target directly. For a finite set use a tagged value or a
   descriptor check on the existing owner. Each branch must prove its input,
   result, lifetime and failure behavior. Evaluate the receiver, key and operands
   once in Python order, even when the lookup can be folded. A default argument
   to `getattr` is evaluated even on a hit.
4. If lookup really is observable, emit the smallest applicable metadata and
   use the ordinary native operation. Guard failure can select that operation
   when it implements all remaining possibilities. If no supported operation
   covers a reachable case, diagnose it. Do not silently omit candidates.
5. Optimize the checked operation only after its ordinary implementation works.
   Preserve the current incremental dependency graph, invalidate affected
   summaries on a changed definition and key reusable objects by every option
   that alters the emitted IR.

Current implementations cover subsets of these rules. The tables below are a
design and review checklist. The last column describes behavior that needs an
additional proof or a more general representation. It does not promise support.

## Reflection by observable operation

| Python observation | Direct proof | Bounded implementation | Additional semantics to establish |
| --- | --- | --- | --- |
| `obj.x`, `getattr(obj, "x")` | Fixed owner, field and successful initialization | Slot and readiness check per concrete descriptor | Hooks, inherited defaults and a missing field after deletion |
| `getattr(obj, key, default)` | Known key, proven lookup | Finite names dispatch into typed results, or a homogeneous lookup | Preserve the identity and effects of the default. Only `AttributeError` selects it |
| `hasattr` | Constant answer only if lookup is inert | Presence flag, or perform the actual lookup | Descriptor effects and errors other than `AttributeError` |
| `setattr`, direct stores | Direct field offset, acquire replacement before releasing old owner | Finite name dispatch or lazy typed storage for new names | Data descriptors, class assignment, slots, frozen fields, custom hooks |
| `delattr`, `del` | Proved present slot | Clear value and readiness, then release. Remove extra key or raise on absence | Descriptor deletion, class fallback, a live alias of the namespace |
| `vars(obj)`, `obj.__dict__` | Fold a proven nonescaping read | Ordered live view sharing slots and extras | Identity, replacement, mutation through the view, deleted and reinserted keys |
| `dir`, `inspect.getmembers` | Fixed names for a closed namespace | Merge descriptors and present extras, then sort as required | Custom `__dir__`, acquired attributes, mutation during traversal |
| `inspect.getattr_static` | Direct dictionary or class row | Read the raw descriptor, without binding it | Shadowed dictionaries, proxies, metaclass rules |
| Properties, methods, descriptors | Known getter, setter, deleter or direct receiver call | Bind per concrete owner, retain a receiver for an escaping method | Data descriptor before instance storage before non-data descriptor. User `__getattribute__` and `__getattr__` change the lookup |
| `type`, `isinstance`, `issubclass` | Exact concrete descriptor | Identity and closed MRO tables, short-circuit tuple tests | Metaclass checks, ABC registration and an observable `__class__` |
| `super`, inherited class attributes | Known MRO and defining class | Start lookup after the defining class, bind the actual receiver | Class mutation, custom class creation, dynamic base lists |
| Dataclasses, enums and slots | Generated constructor and fixed metadata | Declaration-ordered fields, class members, defaults and factories | Inheritance, aliases, metadata and method overrides |
| Callable reflection | Known target and signature | Parameter kinds, captured defaults, `__wrapped__`, annotations and target identity | Mutable function dictionaries, signature overrides and deferred annotation evaluation |
| Protocols and operators | One exact slot | Ordered forward and reflected targets, with explicit `NotImplemented` | Subclass priority, identity fallback, exception order and alternate iteration protocols |
| Modules, `globals`, re-exports | Initialized fixed binding | Checked publication, rebinding and deletion state per module | Cyclic partial initialization, module hooks, namespace escape or external imports |
| Frames, `locals`, tracebacks | Static function, source and line metadata | Live bindings only at observable sites | Tracing, frame mutation, suspended state, dynamic execution |
| Python `ast` | Known field ID and node kind | Shared node schema, ranges and lightweight arena handles | Aliased child lists, replacement, cycles and source-level mutation |

### Current enforcement points

- [Built-in attribute presence](../tools/builtin_attributes.py) uses CPython
  3.14.5's instance surface for a small set of closed layouts. Regenerate
  with `python3.14 -IB tools/builtin_attributes.py` and verify with
  `--check`. For a literal name, evaluate the receiver once. If all its
  tags agree, the answer is a constant. Otherwise reuse the existing
  type test only if it selects exactly the tags that have the attribute.
  The compiler owns the table. A positive answer does not imply native
  support for calling the attribute. Instance dictionaries, user-defined
  descriptors and dynamic names do not use this proof.
- [Control-flow joins](../crates/imre-compiler/src/frontend/assignments.rs)
  keep a narrowed local across two exits only if both paths establish it.
  Merge subsets of the declared tags in the original storage order.
  Explicit absence can survive the join. Unassigned locals and related
  classes with different layout tags cannot supply a missing proof.
- [Type aliases](../crates/imre-compiler/src/frontend/typing.rs) separate
  scalar storage from a checked literal domain. A reachable `typing.cast`
  to an evaluated literal alias is an unchecked promise. Its actual scalar
  can lie outside the domain. Widen that alias in closed builds while
  keeping unrelated aliases distinct and preserving storage checks.
- [Format fields](../crates/imre-compiler/src/frontend/fstrings/template.rs)
  follow parsed attribute and item selectors from a saved argument. An
  expression used in two fields is evaluated once, but property getters
  and item lookups still execute for each occurrence in formatting order.
- [Class method inputs](../crates/imre-compiler/src/frontend/default_inputs.rs)
  keep the declared optional parameter in the signature. In a closed build,
  a use index can prove that all direct calls omit a guarded parameter. Only
  the body gets this fact. Assignment kills it and an escape, argument unpack
  or unresolved reflection keeps the general path.
- [Class method dispatch](../crates/imre-compiler/src/frontend/class_super.rs)
  uses the lexical class to start a `super()` lookup, the receiver's MRO to
  choose a descriptor and the actual receiver to specialize a factory.
  See [inherited factories](https://github.com/astral-experiments/imre/pull/4400).
  A base implementation can still construct a derived instance.
- A suspended generator with pending cleanup must unwind its protected
  suites on an implicit close. Ordinary sequence iterators need no Python
  close hook. See [iterator delegates](https://github.com/astral-experiments/imre/pull/5922)
  and [prepared exception handlers](https://github.com/astral-experiments/imre/pull/6597).
  General `send`, `throw`, suspension inside cleanup and arbitrary user
  close hooks still need their own lifetime and exception handling.
- [Checked local publication](../crates/imre-compiler/src/modules/local_imports.rs)
  can reuse a package child that the ordinary import order has already
  published. A local import must not run an initializer early.
- [Protocol branches](../crates/imre-compiler/src/frontend/unions.rs) root a
  receiver and project the selected member. A record/list choice uses the
  list tag and the concrete class descriptor. Two different mutable list
  layouts have the same tag and can both be empty. Inspecting a sample item
  cannot establish a safe storage type.
- [Typed instance attributes](../crates/imre-compiler/src/frontend/unittest_setup/typed_attributes.rs)
  currently require compatible homogeneous scalars, ordinary classes and
  checked uses. A fixed record needs no dynamic slot. A reflective read or
  deletion alone does not require a dictionary. An extra write reachable
  through a base can reserve one nullable slot on each affected layout.
  The dictionary itself is allocated on the first extra write.
  [IR verification](../crates/imre-compiler/src/verify.rs) checks the payload,
  presence slots and optional trailing owner against all possible receivers.
  [Runtime lookup](../crates/imre-runtime/src/objects/records/typed_attributes.rs)
  distinguishes absence from false, zero and an empty string. General mutable
  instance dictionaries and arbitrary user-defined descriptors remain open.
- [Allocation policy](allocation-policy.md) lists proof obligations for
  removing ownership and reusing storage. Shared node lists, parent links
  and callbacks are escape paths. A graph-local arena needs a proven owner
  and a stable handle on every surviving path. A retained child can keep its
  parent alive. Replacing children cannot silently change an old list alias.
  Use the ordinary traced representation when the graph boundary is unknown.
- [Parser work](python_ast.md) uses Micha Reiser's flat AST design. Separate
  kind, range and payload data are good candidates for dense storage in other
  compiler passes. Measure cache behavior, extra indirection, peak memory and
  conversion cost before changing any other layout.

## Upstream decisions to preserve

- The [ty discussion on recursive unions](https://github.com/astral-sh/ruff/pull/28473)
  shows that retaining additional alternatives can make unrelated inference
  regress. Preserve branch evidence locally. Avoid changing the public type
  relation to get a desired runtime layout.
- [Protocol and descriptor lookup](https://github.com/astral-sh/ruff/pull/31062),
  [literal getattr](https://github.com/astral-sh/ruff/pull/32339) and
  [runtime type aliases](https://github.com/astral-sh/ruff/pull/29840) illustrate
  why an inferred annotation, a descriptor lookup and a runtime value must
  remain distinct. The first check for a special method belongs on the class.
- [Self and protocol bounds](https://github.com/astral-sh/ruff/pull/30472)
  and [enum class calls](https://github.com/astral-sh/ruff/pull/30632) distinguish
  a bound from its concrete receiver and a class argument from a class call.
  Standard enum classes can be passed as inert type arguments. Subscribing or
  calling one can execute metaclass behavior.
- [Local package children](https://github.com/astral-experiments/imre/pull/6663)
  and [scope and execution order](https://github.com/astral-experiments/imre/pull/9257)
  inform the separate checks for lexical availability and module publication.
  [LRU key equality](https://github.com/astral-experiments/imre/pull/2392)
  motivates keeping exact Boolean fields out of a mixed numeric key domain.
- [Codon escape analysis](https://github.com/exaloop/codon/pull/33) motivates
  carrying capture and return effects through calls. Apply those facts to
  Imre's own ownership contract and exception paths. [The flat AST
  discussion](https://github.com/astral-sh/ruff/pull/29817) covers parser recovery,
  representation costs and tradeoffs for downstream users.

These links include proposals and historical alternatives. Review the discussion,
tests and actual pinned code when adopting a change. Broadening ty's public
semantics is justified only by a demonstrated inference defect with independent
upstream examples. Imre can implement storage and effect proofs without that fork.

## Runtime regex compilation

A pattern whose text or bytes become known at runtime can use the same
parser and native matcher as a literal. Preserve argument evaluation order
when reordering keywords. The representation tracks pattern kind and flags.
Supported syntax errors use pattern diagnostics. Unsupported constructs
still raise `NotImplementedError` or are rejected statically. A dynamic
pattern does not establish a fixed layout for every possible capture or
a replacement callable with nullable captures.
