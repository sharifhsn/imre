try:
    assert False, (4, "雪")
except AssertionError as problem:
    print(str(problem), problem.args, repr(problem))
