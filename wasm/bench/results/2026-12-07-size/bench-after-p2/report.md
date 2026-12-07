| program | toolchain | raw | gzip -9 | brotli 11 | cold start median (min–max) |
| --- | --- | ---: | ---: | ---: | --- |
| hello | Imre wasmfx, -Oz | 1.2 MiB | 441 KiB | 330 KiB | 197 ms (191–204) |
| hello | Imre asyncify, -Oz | 1.6 MiB | 593 KiB | 434 KiB | 626 ms (592–643) |
| hello | Pyodide 314.0.8 | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1583 ms (1536–1614) |
| fibers | Imre wasmfx, -Oz | 1.3 MiB | 509 KiB | 382 KiB | 205 ms (194–227) |
| fibers | Imre asyncify, -Oz | 1.8 MiB | 666 KiB | 495 KiB | 659 ms (628–694) |
| fibers | Pyodide 314.0.8 | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1543 ms (1509–1559) |
| records | Imre wasmfx, -Oz | 2.4 MiB | 870 KiB | 612 KiB | 373 ms (364–406) |
| records | Imre asyncify, -Oz | 3.3 MiB | 1.1 MiB | 812 KiB | 1420 ms (1381–1438) |
| records | Pyodide 314.0.8 | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1584 ms (1560–1612) |
| any | CPython 3.15.2 WASI (python.wasm + lib, size only) | 42.5 MiB | 14.6 MiB | 9.1 MiB | not run |

Pyodide files: pyodide.asm.wasm 9.2 MiB, pyodide.asm.mjs 1.2 MiB, pyodide.mjs 17 KiB, pyodide-lock.json 116 KiB, python_stdlib.zip 2.4 MiB

Outputs: imre-wasmfx-hello (-Oz) same-as-CPython; imre-asyncify-hello (-Oz) same-as-CPython; imre-wasmfx-fibers (-Oz) same-as-CPython; imre-asyncify-fibers (-Oz) same-as-CPython; imre-wasmfx-records (-Oz) same-as-CPython; imre-asyncify-records (-Oz) same-as-CPython; pyodide-hello same-as-CPython; pyodide-fibers same-as-CPython; pyodide-records same-as-CPython
