"""Interleave release binaries on one CPU. Report raw ns/pair and paired ratios."""
import os
import statistics
import subprocess
import sys

base, candidate, *options = sys.argv[1:]
cases = ({"allocator_disabled", "allocator_budget"} if options == ["--allocator"]
         else {"disabled", "budget", "callback", "capture"})
os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})


def run(binary):
    rows = subprocess.check_output([binary], text=True).splitlines()
    values = {}
    for row in rows:
        name, ns, count = row.split()
        values[name] = int(ns) / int(count)
    assert set(values) == cases
    print(binary, values, flush=True)
    return values


samples = []
for i in range(10):
    order = [base, candidate] if i % 2 == 0 else [candidate, base]
    samples.append({exe: run(exe) for exe in order})

for case in samples[0][base]:
    before = [s[base][case] for s in samples]
    after = [s[candidate][case] for s in samples]
    ratios = [b / a for a, b in zip(before, after)]
    print(f"{case}: {statistics.median(before):.3f} -> "
          f"{statistics.median(after):.3f} ns/pair, "
          f"paired median {statistics.median(ratios):.3f}x, "
          f"range {min(ratios):.3f}..{max(ratios):.3f}")
