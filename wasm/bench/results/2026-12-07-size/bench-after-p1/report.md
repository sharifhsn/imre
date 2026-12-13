| program | toolchain | raw | gzip -9 | brotli 11 | cold start median (min–max) |
| --- | --- | ---: | ---: | ---: | --- |
| hello | Imre wasmfx, -Oz | 1.2 MiB | 437 KiB | 328 KiB | 162 ms (145–172) |
| hello | Imre asyncify, -Oz | 1.6 MiB | 586 KiB | 428 KiB | 546 ms (532–579) |
| hello | Pyodide 314.0.8 | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1586 ms (1560–1598) |
| fibers | Imre wasmfx, -Oz | 1.3 MiB | 505 KiB | 379 KiB | 173 ms (170–176) |
| fibers | Imre asyncify, -Oz | 1.7 MiB | 658 KiB | 490 KiB | 555 ms (522–584) |
| fibers | Pyodide 314.0.8 | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1597 ms (1570–1617) |
| records | Imre wasmfx, -Oz | 2.3 MiB | 879 KiB | 611 KiB | 343 ms (331–348) |
| records | Imre asyncify, -Oz | 3.3 MiB | 1.1 MiB | 804 KiB | 1436 ms (1400–1587) |
| records | Pyodide 314.0.8 | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1613 ms (1545–1708) |
| any | CPython 3.15.2 WASI (python.wasm + lib, size only) | 42.5 MiB | 14.6 MiB | 9.1 MiB | not run |

Pyodide files: pyodide.asm.wasm 9.2 MiB, pyodide.asm.mjs 1.2 MiB, pyodide.mjs 17 KiB, pyodide-lock.json 116 KiB, python_stdlib.zip 2.4 MiB

Outputs: imre-wasmfx-hello (-Oz) same-as-CPython; imre-asyncify-hello (-Oz) same-as-CPython; imre-wasmfx-fibers (-Oz) same-as-CPython; imre-asyncify-fibers (-Oz) same-as-CPython; imre-wasmfx-records (-Oz) same-as-CPython; imre-asyncify-records (-Oz) same-as-CPython; pyodide-hello same-as-CPython; pyodide-fibers same-as-CPython; pyodide-records same-as-CPython
