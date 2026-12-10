import contextlib
from collections.abc import Generator, Iterator
from contextlib import contextmanager


@contextmanager
def plain(name: str):
    print("enter", name)
    try:
        yield
    finally:
        print("exit", name)


@contextmanager
def catcher(name: str) -> Iterator[None]:
    print("enter", name)
    try:
        yield
    except ValueError as error:
        print("caught", name, error)
    finally:
        print("exit", name)


@contextlib.contextmanager
def translate() -> Generator[None, None, None]:
    clean = False
    try:
        try:
            yield
        except KeyError as error:
            raise ValueError("translated") from error
        except (IndexError, ZeroDivisionError):
            print("reraising")
            raise
        clean = True
    finally:
        print("clean" if clean else "dirty")


@contextmanager
def opened(name: str) -> Iterator[str]:
    print("open", name)
    try:
        yield name.upper()
    finally:
        print("close", name)


@contextmanager
def counted(start: int) -> Generator[list[int]]:
    values = [start]
    yield values
    print("collected", values)


@contextmanager
def conditional(flag: bool) -> Iterator[int]:
    if flag:
        yield 1
        return
    try:
        yield 2
    except RuntimeError:
        print("suppressed")


class Pool:
    def __init__(self) -> None:
        self.released: int = 0
        self.log: list[str] = []

    @contextmanager
    def error_catcher(self) -> Generator[None]:
        clean_exit = False
        try:
            try:
                yield
            except TimeoutError as error:
                raise ConnectionError("read timed out") from error
            except OSError as error:
                self.log.append("os error")
                raise ConnectionError("connection broken: " + str(error)) from error
            clean_exit = True
        finally:
            if not clean_exit:
                self.log.append("closed")
            self.released += 1

    @contextmanager
    def lease(self, name: str) -> Iterator[str]:
        self.log.append("lease " + name)
        try:
            yield name + "!"
        except LookupError:
            self.log.append("lookup " + name)
        finally:
            self.log.append("return " + name)

    def read(self, fail: int) -> bytes:
        with self.error_catcher():
            if fail == 1:
                raise TimeoutError("slow")
            if fail == 2:
                raise OSError("reset")
            if fail == 3:
                raise ValueError("unrelated")
            return b"data"


def first(values: list[int], index: int) -> int:
    with catcher("first"):
        if index < 0:
            raise ValueError("negative")
        return values[index]
    return -1


def assigned(fail: bool) -> str:
    result = "initial"
    with catcher("assigned"):
        result = "started"
        if fail:
            raise ValueError("stop")
        result = "finished"
    return result


@contextmanager
def selective(skip: bool) -> Iterator[None]:
    try:
        yield
    except ValueError:
        if skip:
            return
        raise


def guarded(skip: bool) -> str:
    with selective(skip):
        raise ValueError("selective")
    return "skipped"


def main() -> None:
    with plain("a"):
        print("body")
    try:
        with plain("b"):
            raise KeyError("k")
    except KeyError as error:
        print("propagated", error)
    with catcher("c"):
        print("body")
    with catcher("d"):
        raise ValueError("boom")
    print("after d")
    try:
        with catcher("e"):
            raise TypeError("other")
    except TypeError as error:
        print("propagated", error)
    with translate():
        print("fine")
    try:
        with translate():
            raise KeyError("missing")
    except ValueError as error:
        print("got", error, isinstance(error.__cause__, KeyError))
    try:
        with translate():
            print(1 // 0)
    except ZeroDivisionError:
        print("same error")
    with opened("file") as handle:
        print(handle)
    try:
        with opened("bad") as handle:
            raise RuntimeError(handle)
    except RuntimeError as error:
        print("failed", error)
    with counted(1) as values:
        values.append(2)
    with conditional(True) as number, conditional(False) as other:
        print(number, other)
    with conditional(False) as number:
        raise RuntimeError("quiet")
    print("after conditional", number)
    with plain("outer"), catcher("inner"):
        raise ValueError("nested")
    print("after nested")
    print(first([4, 5], 1), first([4, 5], -1))
    print(assigned(False), assigned(True))

    pool = Pool()
    print(pool.read(0))
    for fail in (1, 2):
        try:
            pool.read(fail)
        except ConnectionError as error:
            print("connection", error, isinstance(error.__cause__, KeyError))
    try:
        pool.read(3)
    except ValueError as error:
        print("value", error)
    print(pool.released, pool.log)
    with pool.lease("x") as name:
        print(name)
    with pool.lease("y") as name:
        raise KeyError(name)
    print(pool.log)
    print(guarded(True))
    try:
        guarded(False)
    except ValueError as error:
        print("raised", error)


main()
