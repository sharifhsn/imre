import pickle
from _pickle import PickleError, PicklingError, UnpicklingError


def check(kind: int) -> None:
    try:
        if kind == 1:
            raise UnpicklingError("load")
        if kind == 2:
            raise pickle.PicklingError("save")
        if kind == 3:
            raise PickleError("general")
        raise ValueError("other")
    except (EOFError, pickle.UnpicklingError) as issue:
        print("unpack", str(issue))
    except PicklingError as issue:
        print("pack", str(issue))
    except pickle.PickleError as issue:
        print("base", str(issue))
    except Exception as issue:
        print("exception", str(issue))


for i in range(4):
    check(i)
try:
    raise pickle.UnpicklingError("payload")
except PickleError as error:
    print("inherited", str(error))
