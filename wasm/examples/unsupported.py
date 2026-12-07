# Uses APIs WASI cannot provide. `imre build --target wasm32-wasip1` warns
# about each use; at run time each one raises OSError instead of succeeding.
import signal
import subprocess


def main() -> None:
    try:
        subprocess.run(["true"])
        print("subprocess.run returned")
    except OSError:
        print("subprocess.run raised OSError")
    print("SIGINT is", signal.SIGINT)
    print("done")


main()
