# Compare sealed synchronous processes, deadline byte snapshots, and ownership.

#--- raw_environ
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
run(['command'], capture_output=True, encoding='utf-8', env=os.environ)  # error: environment mapping has no fixed native implementation for these operands

#--- rebound_async_capture
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
import asyncio
async def outer() -> int:
    value = 1
    async def read() -> int:  # error: asynchronous capture 'value' may be rebound before the coroutine runs
        return value
    future = read()
    value = 2
    return await future
print(asyncio.run(outer()))

#--- integer_args
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
run([1], capture_output=True, encoding='utf-8')  # error: command requires str, bytes, Path, or a list or tuple of these

#--- expanded_kwargs
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
run(['command'], capture_output=True, encoding='utf-8', **{'check': True})  # error: [no-matching-overload] No overload of function `run` matches arguments

#--- dynamic_capture
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
capture = True
run(['command'], capture_output=capture, encoding='utf-8')  # error: process capture_output and text require literal bool or None

#--- other_encoding
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
run(['command'], capture_output=True, encoding='latin-1')  # error: process encoding requires literal 'utf-8'

#--- environ_copy_args
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
os.environ.copy(1)  # error: unsupported environment mapping method or arguments

#--- environ_wrong_key
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
print(os.getenv(1))  # error: expected str, got int

#--- raise_timeout_class
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
raise TimeoutExpired  # error: this exception category is catch-only

#--- mixed_timeout_field
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
try:
    run(['command'], capture_output=True, text=True, timeout=1)
    run(['command'], capture_output=True, text=True, timeout=1.0)
except TimeoutExpired as error:
    print(error.timeout)  # error: TimeoutExpired.timeout has both int and float deadlines in this program

#--- boolean_timeout
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
run(['command'], capture_output=True, encoding='utf-8', timeout=True)  # error: process timeout requires an integer literal or float | None seconds

#--- timeout_text_projection
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
try:
    run(['command'], capture_output=True, encoding='utf-8')
except TimeoutExpired as error:
    text: str = error.stdout  # error: expected str, got bytes | None

#--- timed_base_text_projection
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
try:
    run(['command'], capture_output=True, text=True, timeout=1.0, check=True)
except SubprocessError as error:
    text: str = error.stdout  # error: expected str, got str | bytes | None

#--- bytes_result
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
result: CompletedProcess[bytes] = run(['command'], capture_output=True, encoding='utf-8')  # error: expected subprocess.CompletedProcess[bytes], got subprocess.CompletedProcess[str]

#--- extra_type_arguments
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
result: CompletedProcess[str, int] = run(['command'], capture_output=True, encoding='utf-8')  # error: unsupported type annotation

#--- unknown_result_attribute
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
result = run(['command'], capture_output=True, encoding='utf-8')
print(result.pid)  # error: unsupported CompletedProcess attribute

#--- check_method_args
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
result = run(['command'], capture_output=True, encoding='utf-8')
result.check_returncode(1)  # error: CompletedProcess supports only check_returncode() without arguments

#--- rebound_error_stream
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
from sys import stderr
def redirect() -> None:
    run(['command'], stdout=stderr, check=True)
try:
    redirect()
except CalledProcessError as redirected:
    try:
        run(['command'], capture_output=True, text=True, check=True)
    except CalledProcessError as captured:
        captured = redirected
        print(len(captured.stderr))  # error: `len()` cannot take `None`

#--- reraised_error_stream
import os
import subprocess
from subprocess import run, CompletedProcess, CalledProcessError, SubprocessError, TimeoutExpired
from pathlib import Path
from sys import stderr
def redirect() -> None:
    run(['command'], stdout=stderr, check=True)
try:
    redirect()
except CalledProcessError:
    try:
        raise
    except CalledProcessError as again:
        print(len(again.output))  # error: len has no fixed native implementation for these operands
