"""warnings.warn with builtin and program-defined categories."""
import warnings


class ClientWarning(Warning):
    pass


class RetryWarning(DeprecationWarning):
    pass


def note(message: str) -> None:
    warnings.warn(message, UserWarning, stacklevel=2)


warnings.simplefilter("ignore")
warnings.warn("ignored")
warnings.warn("ignored too", DeprecationWarning, stacklevel=2)
note("ignored from a function")
print("ignored")

warnings.simplefilter("error")
try:
    warnings.warn("plain")
except UserWarning as error:
    print("UserWarning", error)
try:
    warnings.warn("old", DeprecationWarning)
except DeprecationWarning as error:
    print("DeprecationWarning", error)
try:
    warnings.warn("client", category=ClientWarning)
except Warning as error:
    print("Warning", error)
try:
    warnings.warn("retry", RetryWarning, 3)
except DeprecationWarning as error:
    print("DeprecationWarning", error)
try:
    note("from a function")
except UserWarning as error:
    print("UserWarning", error)

warnings.resetwarnings()
warnings.simplefilter("ignore", DeprecationWarning)
warnings.warn("quiet", DeprecationWarning)
warnings.filterwarnings("error", category=RuntimeWarning)
try:
    warnings.warn("loud", RuntimeWarning)
except RuntimeWarning as error:
    print("RuntimeWarning", error)
print("done")
