"""Run matched Linux storage trials in separate processes and retain raw samples."""
import csv
import json
import os
from pathlib import Path
import re
import subprocess
import sys

FIELDS = "rows seed round case layout dirty inserted removed total_ns rebuild_ns decode_ns read_bytes write_bytes peak_kib".split()
MODES = ["Full", "Chunk", "Key"]
CASES = ["idle", "hot", "dispersed", "insert", "delete"]


DELTA = "--delta" in sys.argv
HEADS = DELTA or "--heads" in sys.argv
SEEDS = [71,72,73,74] if HEADS else [71,72,73]
if HEADS:
    MODES = ["Cached", "Delta"] if DELTA else ["Decode", "Cached"]
    FIELDS[-1:] = ["encode_ns","reopen_ns","collect_ns","encoded_B","peak_kib"]


def build():
    output = subprocess.check_output([
        "cargo", "test", "--release", "--locked", "-p", "qubit-storage",
        "--test", "address_writes", "--no-run", "--message-format=json",
    ], text=True)
    paths = [j["executable"] for j in map(json.loads, output.splitlines())
             if j.get("executable") and j["target"]["name"] == "address_writes"]
    path, = paths
    return path


def run(out, rounds):
    scratch = Path("target/address-writes").resolve()
    scratch.mkdir(parents=True, exist_ok=True)
    subprocess.run(["df", "-T", scratch], check=True)
    exe = build()
    with out.open("x") as f:
        writer = csv.writer(f)
        writer.writerow(FIELDS)
        for rows in [1000, 100000, 1000000]:
            for offset, seed in enumerate(SEEDS):
                offset %= len(MODES)
                for mode in MODES[offset:] + MODES[:offset]:
                    print(rows, seed, mode, flush=True)
                    env = dict(os.environ, TMPDIR=str(scratch), LAYOUT=mode, ROWS=str(rows), SEED=str(seed), ROUNDS=str(rounds))
                    result = subprocess.run([exe, "--ignored", "--exact", "heads" if HEADS else "bench", "--nocapture", "--test-threads=1"],
                                            text=True, env=env, stdout=subprocess.PIPE)
                    if result.returncode:
                        print(result.stdout)
                        result.check_returncode()
                    peak = re.search(r"VmHWM:\s+(\d+) kB", result.stdout)[1]
                    samples = [line.split(",")[1:] for line in re.findall(r"sample,[^\n]+", result.stdout)]
                    assert len(samples) == rounds * len(CASES)
                    for sample in samples:
                        writer.writerow(sample + [peak])
                    f.flush()


def summarize(path):
    import math
    import statistics
    with path.open() as f:
        rows = list(csv.DictReader(f))
    data = {(int(r['rows']), int(r['seed']), int(r['round']), r['case'], r['layout']): r for r in rows}
    assert len(data) == len(rows) == 3 * len(SEEDS) * 8 * len(CASES) * len(MODES)
    fields = ['rows','case','layout','median_ms','p95_ms','paired_vs_full_ms','paired_vs_chunk_ms',
              'rebuild_ms','decode_ms','inserted_B','removed_key_B','read_B','write_B','max_peak_KiB']
    if HEADS:
        fields[5:7] = ["paired_vs_decode_ms", "encode_ms", "encode_plus_persist_ms", "reopen_ms"]
    if DELTA:
        fields[5] = "paired_persist_vs_cached_ms"
        fields += ["encoded_B", "collect_us", "combined_ms", "combined_p95_ms", "paired_combined_vs_cached_ms"]
    with path.with_suffix('.summary.csv').open('w') as f:
        writer = csv.writer(f)
        writer.writerow(fields)
        for n in [1000, 100000, 1000000]:
            for case in CASES:
                groups = {m: [data[n, s, r, case, m] for s in SEEDS for r in range(1,9)] for m in MODES}
                for m, group in groups.items():
                    def values(key):
                        return [int(x[key]) for x in group]

                    def diff(other):
                        return statistics.median(int(x['total_ns'])-int(y['total_ns'])
                                                 for x,y in zip(group,groups[other]))

                    if HEADS:
                        for x,y in zip(group,groups[MODES[0]]):
                            assert all(x[k]==y[k] for k in ('dirty','inserted','removed'))
                    times = values('total_ns')
                    ns = [statistics.median(times), sorted(times)[math.ceil(.95*len(times))-1]]
                    if HEADS:
                        ns += [diff(MODES[0]), statistics.median(values('encode_ns')),
                               statistics.median(t+e for t,e in zip(times, values('encode_ns'))),
                               statistics.median(values('reopen_ns'))]
                    else:
                        ns += [diff('Full'),diff('Chunk')]
                    ns += [statistics.median(values('rebuild_ns')),
                          statistics.median(values('decode_ns'))]
                    row = [n,case,m] + [round(v/1e6,4) for v in ns]
                    row += [statistics.median(values(k)) for k in ('inserted','removed','read_bytes','write_bytes')]
                    row.append(max(values('peak_kib')))
                    if DELTA:
                        def combined(x):
                            return sum(int(x[k]) for k in ('collect_ns','encode_ns','total_ns'))

                        costs = [combined(x) for x in group]
                        paired = [combined(x)-combined(y) for x,y in zip(group,groups["Cached"])]
                        row += [statistics.median(values("encoded_B")),
                                statistics.median(values("collect_ns"))/1000,
                                statistics.median(costs)/1e6,
                                sorted(costs)[math.ceil(.95*len(costs))-1]/1e6,
                                statistics.median(paired)/1e6]
                    writer.writerow(row)
                    print(*row)


if __name__ == '__main__':
    run(Path(sys.argv[1]), 8)
    summarize(Path(sys.argv[1]))
