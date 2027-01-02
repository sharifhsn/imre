"""Native parser boundary through the unmodified standard library."""

import ast

root = ast.parse("x = 1")
print(root.__class__.__name__, len(root.body))
