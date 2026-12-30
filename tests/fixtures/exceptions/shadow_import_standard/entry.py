from domain.failures import Tagged, ValueError, Detail


from peer import launch


try:
    launch()
except ValueError:
    print("wrong")
except Exception as exc:
    print("builtin", str(exc))
