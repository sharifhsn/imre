"""Module-level imports of an imported module that run after its executable
statements, inside `if`/`else`, a loop and a `try`, start what they name where
they run, once. A test Imre settles at compile time keeps its untaken branch out
of the program: the import there is never resolved."""

import body

print("body done", body.TOTAL, body.later())
print(body.second.VALUE, body.shown())
