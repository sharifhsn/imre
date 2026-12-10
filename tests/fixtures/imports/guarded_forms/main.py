"""Guarded imports in an imported module, each handler form with the module present
and absent: `except ModuleNotFoundError:`, `except Exception:`, `except ImportError
as e:`, `except (ImportError, AttributeError):`, an `else:` suite, and a fallback
import in the handler."""

import guards

print(guards.present_a is None, guards.absent_a is None, guards.absent_b is None)
print(guards.VALUE, guards.OTHER, guards.STATE, guards.FALLBACK)
print(guards.dumps_name())
