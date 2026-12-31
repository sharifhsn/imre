# Native-only compilation

Imre must be able to compile the application and its imports into native
operations. It rejects code that needs a general Python object dispatcher,
interpreter frames or a runtime import loader. There is no switch to restore
the old execution model. Executables run without a Python installation.

## What gets checked

`imre build`, `imre run` and `imre -c` check the definitions your executable can
reach. Importing one helper from a module doesn't require every unused
function in that module to compile. Module initialization still counts.
For example, Python evaluates a decorator's arguments when the function
is defined, even if the program never calls it.

To check those same definitions without linking, use
`imre check main.py --reachable-only`. To check **all** definitions in
the import graph, use `imre check main.py`. You can also pass
`--all-definitions` to `build` or `run`, or set `IMREFLAGS=--all-definitions`
for a direct script launch. The compiler library checks all definitions by default.

Reachability is determined at compile time. A branch that none of your
test inputs take can still prevent compilation. With an
[entry profile](subset.md#closed-entry-profiles), you can explicitly
exclude a branch. Entering an excluded branch raises an error.

## Migrating a program

| If your code relies on… | Try this |
| --- | --- |
| Calls to one unannotated function with conflicting types | Use one concrete type across calls or split the function into typed functions. |
| A list of unrelated values | Use a fixed tuple or a dataclass with typed fields. |
| A handler chosen at runtime | Give the handlers one signature and pass a typed callable. |
| An import selected by a string, `--include-module` or a ZIP loader | Import the supported modules explicitly from source directories. |
| Module-level `try` / `except ImportError` | Import the dependency you intend to ship directly. |
| Executable `.pth` lines or `sitecustomize` hooks | Import required setup explicitly. Use `-S` with a script or `-c` to skip site initialization. |
| Bytecode (`.pyc`) | Compile the source file. |
| `imre -m package` | Pass the path to `package/__main__.py` and use `--module-root` if needed. |
| Runtime execution of Python text | Compile the operations as functions and select one based on the input. |

For example, the choice of function below depends on input, but Imre knows
both functions accept and return an integer.

```python
from typing import Callable


def inc(x: int) -> int:
    return x + 1


def square(x: int) -> int:
    return x * x


def apply(fn: Callable[[int], int], x: int) -> int:
    return fn(x)


print(apply(inc if input() == "inc" else square, 5))
```

Use `imre check --watch main.py` to recheck the graph as you edit. Once the
program passes, rebuild it with a compiler and runtime archive from the
same revision. A dependency written in Python must itself fit the
[supported subset](subset.md). [Native extensions](extensions.md) use
Imre's C interface and a statically linked archive. The compiler does not
audit arbitrary native code in those archives.

## Runtime costs

Native programs use Imre's Rust library for operations such as string
processing, arbitrary-precision arithmetic and exception handling. Even a
program with known types may allocate, retain and release values or check
bounds at runtime. Compilation makes no performance guarantee. Measure
your workload with representative inputs and sizes.
