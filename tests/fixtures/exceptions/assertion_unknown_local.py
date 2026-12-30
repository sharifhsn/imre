def run(flag: bool) -> None:
    assert flag, (saved := 3)
    print(saved)


try:
    run(True)
except UnboundLocalError as error:
    print(str(error))
