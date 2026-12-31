def later():
    raise RecursionError("private")


class RecursionError(Exception):
    pass


try:
    later()
except RecursionError as error:
    print("private", str(error))
