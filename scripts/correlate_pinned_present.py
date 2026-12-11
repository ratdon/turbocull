"""Correlate PINTRACE records with PresentMon 2.6.1 v1 QPC CSV output."""

import argparse
import csv
from decimal import Decimal
from pathlib import Path


def read_trials(text):
    trials = {}
    for line in text.splitlines():
        parts = line.split()
        if not parts or parts[0] != "PINTRACE":
            continue
        if len(parts) < 3:
            raise ValueError(f"invalid PINTRACE record: {line}")
        kind, label = parts[1:3]
        if kind == "meta":
            if label in trials or len(parts) not in (6, 7):
                raise ValueError(f"duplicate or invalid trial: {label}")
            pid, frequency, start = map(int, parts[3:6])
            interval = int(parts[6]) if len(parts) == 7 else 100
            if frequency <= 0:
                raise ValueError("invalid QPC frequency")
            if interval <= 0:
                raise ValueError("invalid input interval")
            trials[label] = (pid, frequency, start, [], [], interval)
        elif kind == "input" and len(parts) == 6:
            trials[label][3].append(tuple(map(int, parts[3:])))
        elif kind == "frame" and len(parts) == 7:
            trials[label][4].append(tuple(map(int, parts[3:])))
        else:
            raise ValueError(f"invalid PINTRACE record: {line}")
    if not trials:
        raise ValueError("no PINTRACE trials")
    for label, (_, _, _, inputs, frames, _) in trials.items():
        if [item[0] for item in inputs] != list(range(27)):
            raise ValueError(f"incomplete or reordered inputs: {label}")
        if any(a[2] >= b[2] for a, b in zip(inputs, inputs[1:])):
            raise ValueError(f"non-monotonic inputs: {label}")
        if any(step not in range(27) or sharp not in (0, 1) or before > after
               for step, sharp, before, after in frames):
            raise ValueError(f"invalid frames: {label}")
        if {frame[0] for frame in frames} != set(range(27)):
            raise ValueError(f"incomplete frames: {label}")
        if any(a[3] >= b[2] for a, b in zip(frames, frames[1:])):
            raise ValueError(f"overlapping or reordered frames: {label}")
        if any(before < inputs[step][2]
               or (step < 26 and after >= inputs[step + 1][2])
               for step, _, before, after in frames):
            raise ValueError(f"frames outside input intervals: {label}")
    return trials


def correlate(trial, rows):
    pid, frequency, start, inputs, frames, interval = trial
    presents = [
        row for row in rows if int(row["ProcessID"]) == pid
    ]
    matches = []
    used = set()
    chains = set()
    for step, sharp, before, after in frames:
        candidates = [
            index for index, row in enumerate(presents)
            if before <= int(row["QPCTime"]) <= after
        ]
        if len(candidates) != 1 or candidates[0] in used:
            matches.append(None)
            continue
        index = candidates[0]
        used.add(index)
        chains.add(presents[index]["SwapChainAddress"])
        if presents[index]["Dropped"] not in ("0", "1"):
            raise ValueError("invalid PresentMon Dropped value")
        matches.append(presents[index])
    if len(chains) > 1:
        raise ValueError("multiple swapchains matched the profiling window")

    results = []
    for step, _, input_qpc in inputs:
        deadline = Decimal(start) + Decimal(frequency) * (step + 1) * interval / 1000
        if step + 1 < len(inputs):
            deadline = min(deadline, Decimal(inputs[step + 1][2]))
        displayed = []
        for frame, row in zip(frames, matches):
            if frame[0] != step or not frame[1] or row is None:
                continue
            dropped = row["Dropped"]
            if dropped not in ("0", "1"):
                raise ValueError("invalid PresentMon Dropped value")
            if dropped == "1":
                continue
            delay = Decimal(row["msUntilDisplayed"])
            if not delay.is_finite() or delay < 0:
                raise ValueError("invalid PresentMon display timing")
            time = Decimal(row["QPCTime"]) + delay * frequency / 1000
            if input_qpc <= time <= deadline:
                displayed.append((time - input_qpc) * 1000 / frequency)
        results.append(min(displayed) if displayed else None)

    return results, matches, presents, used


def report(label, trial, rows):
    results, matches, presents, used = correlate(trial, rows)
    frames = trial[4]
    dropped = sum(row is not None and row["Dropped"] == "1" for row in matches)
    unmatched = sum(row is None for row in matches)
    sharp_unmatched = sum(frame[1] and row is None for frame, row in zip(frames, matches))
    print(f"{label}: frames {len(frames)}, dropped {dropped}, unmatched {unmatched}"
          f" (sharp {sharp_unmatched}), other trace rows {len(presents) - len(used)}")
    for name, group in (("forward", results[:21]), ("reverse", results[21:])):
        hits = sorted(value for value in group if value is not None)
        one_frame = sum(value <= Decimal("16.667") for value in hits)
        p95 = hits[(len(hits) * 95 + 99) // 100 - 1] if hits else None
        print(f"  {name}: confirmed by deadline {len(hits)}/{len(group)},"
              f" <=16.667 ms {one_frame}/{len(group)},"
              f" confirmed p95 {p95.quantize(Decimal('0.001')) if p95 is not None else 'n/a'} ms")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("probe_log", type=Path)
    parser.add_argument("presentmon_csv", type=Path)
    args = parser.parse_args()
    try:
        trials = read_trials(args.probe_log.read_text(encoding="utf-8"))
        with args.presentmon_csv.open(encoding="utf-8-sig", newline="") as stream:
            reader = csv.DictReader(stream)
            required = {"ProcessID", "QPCTime", "SwapChainAddress", "Dropped", "msUntilDisplayed"}
            if not reader.fieldnames or not required.issubset(reader.fieldnames):
                raise ValueError("PresentMon v1 CSV with --qpc_time is required")
            rows = list(reader)
        for label, trial in trials.items():
            report(label, trial, rows)
    except (OSError, ValueError, KeyError, ArithmeticError) as error:
        parser.exit(1, f"correlation failed: {error}\n")


if __name__ == "__main__":
    main()
