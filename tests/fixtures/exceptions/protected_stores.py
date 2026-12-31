def stop() -> None:
    raise AttributeError("from stop")


def work() -> None:
    try:
        lines = stop()
    except AttributeError:
        lines = ["value"]
    print(lines)


def missing() -> None:
    try:
        answer = stop()
    except AttributeError:
        pass
    print(answer)


class Policy:
    def stop(self, value: str) -> None:
        raise ValueError(value)


class Continue(Policy):
    def stop(self, value: str) -> None:
        pass


def parse(policy: Policy, text: str) -> int:
    try:
        parsed = int(text)
    except ValueError:
        policy.stop(text)
    return parsed


def guarded(text: str) -> None:
    try:
        value = int(text)
        print("parsed", value)
        raise ValueError("after assignment")
    except ValueError:
        try:
            print("handler", value)
        except UnboundLocalError as exc:
            print(str(exc))


work()
try:
    missing()
except UnboundLocalError as exc:
    print(str(exc))
print(parse(Policy(), "42"))
try:
    print(parse(Continue(), "bad"))
except UnboundLocalError as exc:
    print(str(exc))
try:
    print(parse(Policy(), "bad"))
except ValueError as exc:
    print(str(exc))
guarded("17")
guarded("bad")
