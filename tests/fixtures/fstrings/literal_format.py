def record(log: list[int], i: int) -> int:
    log.append(i)
    return i


def main() -> None:
    log: list[int] = []
    print("{{{1}}} {name} {0}:{1:x}".format(record(log, 9), record(log, 14), name="é"))
    print("{{only}}".format(record(log, 7), unused=record(log, 8)))
    print("{} {tag!a} {!r}".format(10, "猫", tag="ç"))
    print("{٠١:>6s}{0:<8s}".format("tail", "é猫"))
    print(r"\x{:02x}".format(ord("ç")))
    print("{0:#x} {0}".format(-(2**96)))
    print(log)
    try:
        print("{1}".format(record(log, 1)))
    except IndexError as exc:
        print(log, str(exc))
    try:
        print("{0} {}".format(3))
    except ValueError as exc:
        print(str(exc))
    try:
        print("{} {0}".format(3))
    except ValueError as exc:
        print(str(exc))
    try:
        print("{0!ç}".format("field"))
    except ValueError as exc:
        print(str(exc))
    try:
        print("{0}}".format("field"))
    except ValueError as exc:
        print(str(exc))
    try:
        print("{missing}}".format(1))
    except KeyError as exc:
        print(str(exc))
    try:
        print("{0}}".format(1, record(log, 4) // 0))
    except ZeroDivisionError:
        print(log)
    large = 10**5000
    print("{1}".format(large, "safe"))
    try:
        print("{0}{2}".format(large, "safe"))
    except ValueError:
        print("integer conversion failed before the missing field")


main()
