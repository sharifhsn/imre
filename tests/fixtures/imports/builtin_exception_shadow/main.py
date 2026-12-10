from shadowpkg import errors, pool

# The entry module re-exports builtins too; they stay the builtins.
str = str
ConnectionError = ConnectionError

for step in range(8):
    print(step, pool.classify(step))
    print(step, pool.grouped(step))
    print(step, pool.kinds(step))
print(pool.text())
try:
    errors.lost("again")
except errors.ProtocolError as error:
    print("alias raised the protocol error", repr(error))
try:
    raise errors.TimeoutError("module class")
except TimeoutError:
    print("wrong")
except errors.HTTPError as error:
    print("module class is an HTTPError", repr(error), isinstance(error, OSError))
try:
    raise TimeoutError("main builtin")
except errors.TimeoutError:
    print("wrong")
except TimeoutError as error:
    print("main builtin caught", repr(error), isinstance(error, OSError))
try:
    raise ConnectionError("entry builtin")
except OSError as error:
    print("entry re-export is the builtin", repr(error), str(3))
