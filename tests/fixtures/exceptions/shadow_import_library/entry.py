from tools.work import launch


try:
    launch()
except IndentationError:
    print("builtin")
except Exception as exc:
    print(type(exc).__name__, str(exc))
