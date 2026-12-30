values = ("x", 1, False, 1.0, None)
print(tuple(map(type, values)))
print(tuple(map(type, (1, "x", b"abc"))))
