from inspect import _sentinel as fallback

class Reader:
    fallback = 37

    @classmethod
    def extract(cls, value=fallback):
        return value

print(Reader.extract())
print(Reader.extract(2))


def timeout() -> int:
    return 30


__module__ = "script"
__qualname__ = "outside"
__firstlineno__ = 0


class Retry:
    module = __module__
    name = __qualname__
    line = __firstlineno__
    initial = timeout()
    system_timeout = staticmethod(timeout)

    @staticmethod
    def timeout() -> int:
        return 1

    delay = timeout()
    system_delay = system_timeout()

    @staticmethod
    def default() -> int:
        return timeout()


print(Retry.module, Retry.name, Retry.line)
print(Retry.initial, Retry.delay, Retry.system_delay, Retry.default())
