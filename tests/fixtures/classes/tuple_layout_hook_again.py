class Decode:
    queue: list[tuple[int, str]]

    def __init__(agent, samples: list[tuple[int, str]]):
        agent.queue = samples
        agent.step()

    def step(this) -> None:
        here = this.queue.pop(0)
        this.key, this.msg = here


try:
    state = Decode([(5, "東京"), (7, "β")])
    print(state.key, state.msg, len(state.queue))
    state.step()
    print(state.key, state.msg, len(state.queue))
except (NameError, TypeError, ValueError, IndexError, AttributeError, RuntimeError) as exc:
    print(type(exc).__name__, str(exc))
