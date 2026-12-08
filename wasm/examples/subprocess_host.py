# subprocess.run on wasm32-wasip2 through imre:host/process. Build with
# IMRE_HOST_PROCESS=allow (wasm/hello.sh); natively it runs as usual.
import subprocess


def main() -> None:
    r = subprocess.run(["echo", "hello from a child"], capture_output=True, text=True)
    print(r.returncode, repr(r.stdout))
    piped = subprocess.run(["cat"], input=b"piped data", capture_output=True)
    print(piped.stdout, piped.stderr)
    out = subprocess.check_output(
        "echo out; echo err 1>&2", shell=True, stderr=subprocess.STDOUT, text=True
    )
    print(repr(out))
    plain = subprocess.run(["sh", "-c", "exit 3"])
    print("exit", plain.returncode)
    plain = subprocess.run(["sh", "-c", "kill -9 $$"])
    print("signal", plain.returncode)
    try:
        subprocess.run(["false"], check=True)
    except subprocess.CalledProcessError as e:
        print("CalledProcessError", e.returncode)
    try:
        subprocess.run(["sleep", "5"], timeout=0.2)
    except subprocess.TimeoutExpired as e:
        print("TimeoutExpired", e.timeout)
    try:
        subprocess.run(["imre-no-such-program"])
    except FileNotFoundError as e:
        print("FileNotFoundError", e)
    r = subprocess.run(
        ["/bin/sh", "-c", "echo $IMRE_X; pwd"],
        env={"IMRE_X": "set"},
        cwd="/",
        capture_output=True,
        text=True,
    )
    print(r.stdout.split())
    plain = subprocess.run(["sh", "-c", "echo quiet"], stdout=subprocess.DEVNULL)
    print("devnull", plain.stdout)
    print("done")


main()
