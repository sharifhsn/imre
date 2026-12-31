from domain.failures import Tagged, ValueError, Detail


from peer import ValueError as Second


try:
    raise Second("peer")
except ValueError:
    print("same")
except Second as exc:
    print("other", type(exc).__name__, str(exc))
