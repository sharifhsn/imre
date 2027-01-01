"""Per-invocation process counters for sequential native benchmark harnesses."""

import os
import sys
from pathlib import Path


def pinned_steal_ns(cpu, stat):
    """Linux guest scheduler, in USER_HZ. This is a CPU counter, not a process cost."""
    prefix = f"cpu{cpu} "
    for line in stat.splitlines():
        if line.startswith(prefix):
            columns = line.split()
            if len(columns) >= 9:
                return int(columns[8]) * 1_000_000_000 // os.sysconf("SC_CLK_TCK")
            break
    return None


def snapshot():
    import resource

    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    counters = {
        "user_ns": round(usage.ru_utime * 1e9),
        "system_ns": round(usage.ru_stime * 1e9),
        "voluntary_switches": usage.ru_nvcsw,
        "involuntary_switches": usage.ru_nivcsw,
        "minor_faults": usage.ru_minflt,
        "major_faults": usage.ru_majflt,
        "blocks_read": usage.ru_inblock,
        "blocks_written": usage.ru_oublock,
    }
    if sys.platform == "linux":
        cpus = os.sched_getaffinity(0)
        if len(cpus) == 1:
            cpu = next(iter(cpus))
            try:
                steal = pinned_steal_ns(cpu, Path("/proc/stat").read_text())
            except (OSError, ValueError):
                steal = None
            if steal is not None:
                counters["steal_ns"] = steal
                counters["cpu"] = cpu
    return counters


def delta(before, after):
    """Exclude missing or reset counters and CPU measurements spanning migration."""
    return {
        key: value - before[key]
        for key, value in after.items()
        if key != "cpu"
        and key in before
        and value >= before[key]
        and (key != "steal_ns" or before.get("cpu") == after.get("cpu"))
    }
