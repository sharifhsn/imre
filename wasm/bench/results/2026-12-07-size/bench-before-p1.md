| program | toolchain | raw | gzip -9 | brotli 11 | cold start median (min–max) |
| --- | --- | ---: | ---: | ---: | --- |
| hello | Imre wasmfx, -Oz | 3.1 MiB | 1.3 MiB | 897 KiB | 239 ms (232–244) |
| hello | Imre asyncify, -Oz | 3.9 MiB | 1.6 MiB | 1.1 MiB | 768 ms (727–819) |
| hello | Pyodide 314.0.8 | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1622 ms (1547–1646) |
| fibers | Imre wasmfx, -Oz | 3.1 MiB | 1.3 MiB | 901 KiB | 281 ms (262–287) |
| fibers | Imre asyncify, -Oz | 3.9 MiB | 1.6 MiB | 1.1 MiB | 816 ms (763–906) |
| fibers | Pyodide 314.0.8 | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1592 ms (1571–1624) |
| records | Imre wasmfx, -Oz | 3.7 MiB | 1.5 MiB | 1.1 MiB | 416 ms (395–436) |
| records | Imre asyncify, -Oz | 5.2 MiB | 2.0 MiB | 1.4 MiB | 1396 ms (1366–1530) |
| records | Pyodide 314.0.8 | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1576 ms (1542–1644) |
| any | CPython 3.15.2 WASI (python.wasm + lib, size only) | 42.5 MiB | 14.6 MiB | 9.1 MiB | not run |

Pyodide files: pyodide.asm.wasm 9.2 MiB, pyodide.asm.mjs 1.2 MiB, pyodide.mjs 17 KiB, pyodide-lock.json 116 KiB, python_stdlib.zip 2.4 MiB

Outputs: imre-wasmfx-hello (-Oz) same-as-CPython; imre-asyncify-hello (-Oz) same-as-CPython; imre-wasmfx-fibers (-Oz) same-as-CPython; imre-asyncify-fibers (-Oz) same-as-CPython; imre-wasmfx-records (-Oz) same-as-CPython; imre-asyncify-records (-Oz) same-as-CPython; pyodide-hello same-as-CPython; pyodide-fibers same-as-CPython; pyodide-records same-as-CPython
