# Tests

`tests/native.py` compiles programs with Imre and compares them with CPython.

```sh
cargo build --release --features imre-compiler/verify-ir
python3 tests/native.py                      # everything
python3 tests/native.py containers           # one topic
python3 tests/native.py containers/dict_pop  # one case, or any prefix
python3 tests/native.py --changed            # skip cases whose generated code already passed
python3 tests/native.py --shard 1/4          # a quarter of everything, for one of four machines
python3 tests/native.py --list
```

While you change the compiler, build with `--profile quick`. It is optimized, but rebuilds only what changed:

```sh
cargo build --profile quick --features imre-compiler/verify-ir
python3 tests/native.py --changed --compiler target/quick/imre --runtime target/quick/libimre_runtime.a
```

## Add a case

Put a small program in `tests/cases/TOPIC.py`, below a `#---` line that names it.

```py
#--- walrus_in_condition
if (count := len("four")) > 3:
    print(count)
```

It must print, write and exit exactly as CPython does, at every optimization level.

End in an exception, with CPython's message:

```py
#--- walrus_division
#: raises ZeroDivisionError
print((saved := 1 // 0))
```

Refuse a program, on this line and for this reason:

```py
#--- walrus_wrong_type
value: int = 1
print((value := "wrong"))  # error: expected int, got str
```

Write `# error: ?` and run `python3 tests/native.py --bless TOPIC/NAME` to fill in the message.
Annotations are removed before the compiler reads the program.

Put a longer program in `tests/fixtures/TOPIC/NAME.py`, or `NAME/main.py` if it has modules.

| Marker | Meaning |
| --- | --- |
| `#+++ helper.py` | Another file of the same case |
| `#: why TEXT` | What the case protects, when its name cannot say it |
| `#: error FILE: TEXT` | A diagnostic that has no line in the case |
| `#: also FLAG` | Repeat the case with a compiler flag |
| `#: compiles` | Check the program without running it |
| `#: cpython-raises NAME` | CPython refuses the program too |
| `#: last-exception-only` | Known gap: Imre omits the exceptions that led to this one |

## When to add a case

Add one when no existing case would fail without your change. Break the code on purpose to find out.
Prefer a line in an existing program to a new program, and a new program to a new script.
Another type, value or spelling that takes the same path through the compiler is not a new case.

## Update diagnostics

After an intended change to a message, run `python3 tests/native.py --bless` and review `git diff tests/cases`.

## Tests with their own setup

Programs that need special processes, descriptors, permissions or directories keep a script, such as
`tests/processes.py`. `DIVIDED` in `tests/native.py` lists the scripts that hold many programs. Each
program is a case of its own, so `processes/timeouts` runs alone. To add one, put it in the script's
fixture directory. `SCRIPTS` lists the scripts that run whole.
`tests/run_suites.py` runs the socket, clock and terminal suites.

On Linux the runtime is linked once, as a shared library, because linking the archive into every
program took about half of the build. Programs with a memory limit, the whole scripts and the wheel, cache and
platform suites still link the archive.

## CI

`.github/workflows/ci.yml` builds Imre once and hands it to the jobs that need it, which run at the same
time. `native`, `asan` and `upstream-python` are split with `--shard`; raise the number in `matrix` and in
the command to split them further. Pull requests reuse the dependencies that `main` compiled. A change to
prose alone runs only the Rust tests, which also check the documentation. `check` fails if any job failed.
