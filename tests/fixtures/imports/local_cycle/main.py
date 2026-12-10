"""An import cycle closed by a function-local import, the usual reason to write one."""

import shapes

print("main: start")
print(shapes.DEFAULT)
print(shapes.show(shapes.Shape("box")))
print(shapes.show(shapes.Shape("disc")))
