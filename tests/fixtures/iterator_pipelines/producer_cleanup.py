from collections.abc import Iterator


def source(fail: bool) -> Iterator[int]:
    try:
        for i in range(2):
            try:
                yield i
                if fail:
                    raise ValueError("input")
            finally:
                print("item", i)
    finally:
        print("source closed")


def chain(fail: bool) -> Iterator[int]:
    try:
        yield from source(fail)
    finally:
        print("chain closed")


print(list(chain(False)))
for x in chain(False):
    print("break", x)
    break
print("after")
try:
    for x in chain(True):
        print("value", x)
except ValueError as error:
    print("caught", str(error))
try:
    for x in chain(False):
        raise KeyError("outer")
except KeyError as error:
    print("consumer", str(error))


class Rows:
    def entries(self) -> Iterator[int]:
        try:
            yield 4
        finally:
            print("closed")


print(list(Rows().entries()))


def observe_close() -> Iterator[int]:
    try:
        yield 1
    finally:
        try:
            raise
        except GeneratorExit:
            print("saw close")


for x in observe_close():
    break

try:
    raise ValueError("caller")
except ValueError:
    for x in chain(False):
        break
    try:
        raise
    except ValueError as saved:
        print("restored", str(saved))
