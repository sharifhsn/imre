def run() -> None:
    data = [1, 2]
    try:
        assert False, data
    except AssertionError as error:
        print(error.args[0] is data)
        data.append(4)
        print(error.args[0] is data, str(error))


run()
