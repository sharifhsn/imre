# Rebuilding extension modules

Imre compiles suitable C extensions against its own `Python.h`. Applications import the resulting modules with ordinary Python syntax. Each installed module supplies a typed stub and a trusted static archive. Imre links the archive into the application when it builds.

The [Weblate workload](../benchmarks/oss/README.md#weblate-and-siphashc)
builds Weblate’s hash function and the siphashc extension from unchanged
upstream source using a [one-line stub](../benchmarks/oss/siphashc/siphashc.pyi).

The [Biopython driver](../benchmarks/oss/biopython-pwm.py) passes a matrix
to Biopython’s unchanged C scorer and reads back scores from the same
output array. It exercises the scoring extension directly. Biopython’s
higher-level Python wrapper still requires NumPy.

## Try Biopython's motif scorer

With this revision of `imre` on your path, run these commands from the
repository root on Linux or macOS. They build Biopython’s C file directly
and link it into the [example](../examples/biopython_motifs/score.py).

```sh
set -e
work=$(mktemp -d)
rev=7a9c76cce8c6a58db791be2b12a135af210cedf2
curl -fsSL "https://raw.githubusercontent.com/biopython/biopython/$rev/Bio/motifs/_pwm.c" -o "$work/_pwm.c"
test "$(git hash-object "$work/_pwm.c")" = 5ef5c0bdcb42bea0c960225d971eacfe3a5c7c73
imre extension-header > "$work/Python.h"
cc -O3 -fPIC -I "$work" -c "$work/_pwm.c" -o "$work/_pwm.o"
ar rcs "$work/_pwm.imre.a" "$work/_pwm.o"
cp benchmarks/oss/pwm/_pwm.pyi "$work/"
imre build examples/biopython_motifs/score.py --extension-path "$work" -o "$work/score"
"$work/score"
```

The result `[1, 4]` gives the zero-based positions of `AC` in `TACGACCA`.
For a real motif and all 9,598 scores from a bacterial plasmid, run the
[OSS comparison](../benchmarks/oss/README.md#biopython-dna-motif-scoring).

## Build with uv

`imre build-target` prints the native target as JSON. Add `--output-dir`
to export the header and build adapters embedded in the compiler. Run this
on the Linux or Apple Silicon macOS machine that will build the wheel.

```sh
work=$(mktemp -d)
imre build-target --output-dir "$work/sdk"
export IMRE_BUILD_TARGET="$work/sdk/target.json"
```

The descriptor's `wheel_tag` identifies the Python implementation and language
version, native ABI, and platform. For example, an x86-64 Linux compiler emits
`imre314-imre1-linux_x86_64`. The descriptor also gives the archive suffix,
link mode, and absolute paths to the exported files. Re-export it after moving
the SDK or updating the compiler.

**Setuptools.** For an upstream package called `my-package`, load the exported
`imre-setuptools` plugin in uv's isolated build environment. The following
configuration lives outside the project.

```sh
cat > "$work/uv.toml" <<EOF
[extra-build-dependencies]
my-package = ["imre-setuptools @ file://$work/sdk/setuptools"]
EOF
uv build --wheel --config-file "$work/uv.toml" ./my-package
```

The plugin activates when `IMRE_BUILD_TARGET` is set. It uses the project's
extension declarations. Packages can ship their own `.pyi` declarations or
supply them through `IMRE_WHEEL_OVERLAY`. `IMRE_SYSTEM_LIBRARIES` lists
system libraries to link, separated by commas.
[Build google-crc32c from its upstream checkout or sdist](../examples/google_crc32c/README.md)

**scikit-build-core.** For a CMake project using `find_package(Python
COMPONENTS Development.Module)` and `Python_add_library`, pass the compiler's
CMake include and wheel tag to scikit-build-core. From the Imre repository,
this builds the same `bitcount` project that produces a CPython wheel with
`uv build --wheel tests/fixtures/scikit_build`. The Imre build requires
scikit-build-core 1.0 or newer and CMake 3.24 or newer.

```sh
uv build --wheel --out-dir "$work/dist" \
  -Cwheel.tags="$(jq -r .wheel_tag "$IMRE_BUILD_TARGET")" \
  -Ccmake.define.CMAKE_PROJECT_TOP_LEVEL_INCLUDES="$(jq -r .cmake_project_include "$IMRE_BUILD_TARGET")" \
  tests/fixtures/scikit_build
```

The host interpreter can still run build tools. Imre supplies the extension's
`Python.h` and links the resulting static archive into the application. This
CMake integration covers the module declaration used by the example. A backend
that generates additional Python C API calls also needs those operations in
the Imre runtime.

## Build with `imre wheel`

`imre wheel` builds a native wheel from an existing directory containing a
`pyproject.toml` that uses `setuptools.build_meta`. Run it on the target platform
with a host Python 3.11 or newer and the PyPA `build` package installed.

```sh
python3 -m pip install build
imre wheel ./my-package --out-dir dist
```

Imre runs the project's PEP 517 hooks in a temporary source tree and installs
its declared build requirements in an isolated environment. Setuptools reads
the project's own extension declarations, compiler flags, package data, and
metadata. Imre supplies its `Python.h` and collects the compiled objects in a
`.imre.a` archive. Use `--python /path/to/python` to select the host Python,
or `--no-build-isolation` when that environment already has the build requirements.

Each native module needs a sibling `.pyi` describing the calls that Imre can
compile. Ship it in the project or pass `--overlay DIR` with stubs and Python
wrappers arranged as they should appear in the installed package. An extension
declared as `mypackage._native` uses `mypackage/_native.pyi`. The overlay can
also carry license files for bundled native dependencies.

Provide external static dependencies through the upstream build's library
directories. Imre bundles those archives in the wheel. For a system library
available to the application's linker, use the repeatable `--system-library`
option. For instance, the CRC32C wheel includes Google's C++ checksum code and
records the platform C++ runtime as a system library.
[Build google-crc32c from its upstream project](../examples/google_crc32c/README.md)

## Pack an existing static archive

The retainer fixture is a complete extension that keeps a list and calls a Python function. From the root of an Imre checkout, build it with the same compiler version that will build the application. The packing script uses the Python packages `wheel` and `packaging`.

```sh
mkdir -p build/include build/stage
imre extension-header > build/include/Python.h
cc -O2 -fPIC -Ibuild/include -c tests/fixtures/extensions/retainer.c -o build/retainer.o
ar rcs build/stage/retainer.imre.a build/retainer.o
cp tests/fixtures/extensions/retainer.pyi build/stage/
python scripts/pack_extension_wheel.py build/stage --name retainer --version 1.0 --output dist
```

For a package module such as `checksums._native`, put `_native.pyi` and `_native.imre.a` in `checksums/` alongside a supported `__init__.py`. The archive exports `PyInit__native`. An optional `_native.imre.libs` file lists one system link library per line, such as `stdc++` on Linux. Native modules in one executable must have distinct initialization symbols.

A build using `sysconfig.get_config_var("EXT_SUFFIX")` names the same archive
`_native.imre1.a`, with a matching `_native.imre1.libs` for system libraries.
Imre searches this ABI-tagged name first. Both filenames use the same
`_native.pyi` and wheel tag.

Current Imre can link archives built with earlier `imre1` headers. If your
linker reports a missing `imre_py_module_create_v2` or `imre_py_parse_items`,
the archive was built with a newer SDK. Update the runtime to match it.

## Install and use it

The wheel tag is `imre314-imre1-<platform>`. Its interpreter tag identifies Imre’s Python 3.14 language target, so pip can enforce the package's original `Requires-Python`. The ABI tag identifies Imre's first native extension interface. With the wheel above, these commands install it in an isolated directory and run an application that imports it.

```sh
python -m pip install --no-index --no-deps --no-compile --only-binary=:all: \
  --implementation imre --python-version 3.14 --abi imre1 --target build/site dist/retainer-*.whl
imre run tests/fixtures/extensions/retained.py --extension-path build/site
```

For statically resolved imports in a script or `-c` command, the Python launcher also finds paired archives and stubs in its active site-packages directories. Supply `--extension-path` again for additional installed directories. CPython wheels have a different ABI. Builds using an extension path reuse cached module objects and relink the executable, so replacing an installed archive or its link libraries takes effect on the next build. A finished Imre executable can run after the installation directory is removed.

## The C boundary

Initialize a module with `PyModule_Create`. Each entry in its method table
can use `METH_VARARGS`, `METH_VARARGS | METH_KEYWORDS` or `METH_FASTCALL`. A fastcall method receives a
borrowed array of positional arguments, valid until the method returns.
Keep the method table unchanged for the module's lifetime. Imre checks
the method's C calling convention on the first call and reuses that
binding on the calling thread. Unsupported flags raise `SystemError`
before the C function runs.

Declare required positional parameters and a return type for each function in
the `.pyi`. Supported types are `None`, `int`, `str`, `bytes`, `str | bytes`,
`list[int]`, `array[float]`, `memoryview[float]`, `memoryview[int]`, and `Callable[[int], int]`. Run `imre extension-header` for the
full list of C operations.

Use `/` in the stub for positional-only parameters. For functions that
accept keywords, the stub’s parameter names and order must match the C
declaration. Imre binds arguments at compile time and passes them in
declaration order. A C method with `METH_KEYWORDS` receives a null keyword
dictionary, as it would for an all-positional call from CPython.
Only declare a parameter this way if the extension treats a keyword call
and its positional equivalent identically.

- `PyArg_ParseTuple` and `PyArg_ParseTupleAndKeywords` handle required `O`, `k`, `y#` and `O&` conversions, including a `:function` suffix. If a later conversion fails, the parser calls each converter that returned `Py_CLEANUP_SUPPORTED` again with a null object so it can release its resources.
- `PyUnicode_AsUTF8AndSize` and `PyBytes_AsStringAndSize` return NUL-terminated data. The reported length counts bytes, including embedded NULs and excluding the terminator. Passing a null length pointer to the bytes accessor rejects embedded NULs.
- `PyBytes_FromStringAndSize` copies the specified number of bytes from a C buffer. To fill a new result in place, pass a null source and get its writable buffer with `PyBytes_AsStringAndSize`. Finish writing before sharing the object.
- `PyLong_FromUnsignedLongLong` preserves the full unsigned 64-bit range, including hash values with the top bit set.
- `PyObject_GetBuffer` exports [contiguous numeric arrays and views](subset.md#passing-numeric-data-to-c) and read-only bytes. Call `PyBuffer_Release` when finished. Until then, `view.obj` keeps the exporter, data and shape alive. Unsupported flags or a request to write to bytes raises `BufferError`.
- `PyErr_Format` accepts ASCII formats with `%d`, `%c` (non-NUL ASCII), `%zd`, `%%`, and UTF-8 strings for `%s`. Unsupported formats or encodings raise `SystemError`.
- `Py_INCREF` and `Py_DECREF` let an extension retain arguments beyond the call. A retained list shares the original storage. Foreign writes preserve `list[int]` and a rejected write raises `TypeError`.
- `PyObject_CallOneArg` invokes a retained integer callback, including a bound method. The callback can call the extension again. Its exceptions propagate to the Python caller.
- A returned object transfers an owned reference. Imre validates it against the declared return type. A module can release retained references in its `m_free` hook.

Pointers from the bytes and Unicode accessors remain valid for the lifetime of their objects.
Use `Py_INCREF` if your extension needs to keep that object alive.
For example, in `[f(x) for x in data.split(b"\n")]`, a field’s
lifetime can end at its last use. A later field may occupy the same
address. To compare buffer addresses across calls, keep both objects
alive until the comparison.

Passing a string to C or retaining it does not copy its contents. The first
`PyUnicode_AsUTF8AndSize` call prepares a terminated copy. A single
allocation holds the data and a 24-byte header on supported 64-bit targets.
Later calls reuse it for the string’s lifetime. The calling thread can
keep one empty view with a data capacity of up to 256 bytes.

When a native bytes buffer has spare capacity, Imre writes a trailing NUL
there. For a full, nonempty buffer, the first `PyBytes_AsStringAndSize` call
allocates a terminated copy shared until the last Python or C reference is released.
This leaves the native bytes header size unchanged.
The `y#` parser and bytes created by C need no copy.

Extensions run on the calling thread with opaque handles.
`Py_BEGIN_ALLOW_THREADS` and `Py_END_ALLOW_THREADS` delimit a C scope.
Imre has no GIL to release. This ABI has no public object layout, thread
attachment, custom Python type creation, or cyclic collector.
