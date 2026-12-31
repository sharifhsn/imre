"""An explicit empty cause updates all aliases to an exception."""


def fail(problem: Exception) -> None:
    raise problem from None


def main() -> None:
    problem = ValueError("stored")
    errors = {0: problem}
    try:
        fail(errors[0])
    except ValueError as caught:
        print(str(caught), caught.__cause__ is None)
        print(caught.__suppress_context__, problem.__suppress_context__)

    try:
        raise ValueError("outer") from KeyError("prior")
    except ValueError as outer:
        print(outer.__cause__ is None)
        try:
            fail(outer)
        except ValueError as latest:
            print(latest.__cause__ is None, outer.__cause__ is None)


main()
