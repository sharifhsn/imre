def run() -> None:
    data = [1, 2]
    try:
        assert False, data
    except AssertionError as error:
        print(error.args, str(error))
        data.append(4)
        print(error.args, str(error), repr(error))


run()
