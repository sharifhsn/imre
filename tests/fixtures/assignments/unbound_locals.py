"""A local that an assignment may not have reached: UnboundLocalError when it is read unset."""


def same_condition(explain: bool, level: int) -> int:
    if explain:
        previous: int = level
        label = "explained"
    total = level * 2
    if explain:
        return previous + len(label) + total
    return total


def branch_only(flag: bool) -> str:
    if flag:
        text = "set"
    return text


def later(count: int) -> str:
    if count > 1:
        word = "many"
    elif count == 1:
        word = "one"
    try:
        return word
    except UnboundLocalError as error:
        return "caught: " + str(error)


def after_try(text: str) -> int:
    try:
        number = int(text)
    except ValueError:
        print("not a number:", text)
    return number


def nested(first: bool, second: bool) -> float:
    if first:
        if second:
            ratio = 0.5
    else:
        ratio = 2.0
    return ratio


def main() -> None:
    print(same_condition(True, 4), same_condition(False, 4))
    print(branch_only(True), later(5), later(1), later(0))
    print(after_try("12"), nested(True, True), nested(False, False))
    for call in [0, 1, 2]:
        try:
            if call == 0:
                print(branch_only(False))
            elif call == 1:
                print(after_try("x"))
            else:
                print(nested(True, False))
        except UnboundLocalError as error:
            print("UnboundLocalError", error)
        except NameError as error:
            print("NameError", error)


main()
