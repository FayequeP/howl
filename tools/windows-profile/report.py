"""Join sampled sessions to independently graded trials and summarize them.

Portable: a report can be made on another machine than the measurement.
"""
from collections import defaultdict
from math import ceil
import re
from statistics import median

FORMAT = 1
STATES = ("cold", "warm", "after_idle", "no_model", "unknown", "idle")
HOWL_ROLES = ("howl", "model")
MEMORY = ("working_set", "private_working_set", "commit")
IDLE_FLOOR_MS = 240_000
TOKEN = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}")


class InputError(ValueError):
    """The input cannot be used. The message never repeats a value from it."""


def is_token(value):
    return isinstance(value, str) and TOKEN.fullmatch(value) is not None


def is_time(value):
    return type(value) in (int, float) and value >= 0


def percentile(values, percent):
    """Nearest rank, so the result is always a time that was measured."""
    ordered = sorted(values)
    return ordered[max(1, ceil(len(ordered) * percent / 100)) - 1]


def check_trial(number, row):
    if not isinstance(row, dict):
        raise InputError(f"trial {number}: expected a JSON object")
    for field in ("label", "case"):
        if not is_token(row.get(field)):
            raise InputError(f"trial {number}: {field} must be a short id without spaces")
    if row.get("state") not in STATES:
        raise InputError(f"trial {number}: state must be one of {', '.join(STATES)}")
    if row.get("verified") not in (True, False, None) or type(row.get("verified")) is int:
        raise InputError(f"trial {number}: verified must be true, false or null")
    if "ended_unix_ms" in row and row["ended_unix_ms"] is None and "started_unix_ms" not in row:
        return
    end = row.get("ended_unix_ms")
    start = row.get("started_unix_ms", 0)
    if not is_time(end) or not is_time(start) or end <= start:
        raise InputError(f"trial {number}: started_unix_ms and ended_unix_ms must be increasing times")


def total(sample, field):
    values = [sample["roles"][role][field] for role in HOWL_ROLES if role in sample["roles"]]
    return None if None in values else sum(values)


def cpu_at(samples, at):
    """Howl's CPU time at a moment, interpolated between the samples around it."""
    before = max((s for s in samples if s["at_ms"] <= at), key=lambda s: s["at_ms"])
    after = min((s for s in samples if s["at_ms"] >= at), key=lambda s: s["at_ms"])
    low, high = total(before, "cpu_ms"), total(after, "cpu_ms")
    if after is before:
        return low
    return low + (high - low) * (at - before["at_ms"]) / (after["at_ms"] - before["at_ms"])


def runs(sample, *roles):
    return any(sample["roles"].get(role, {}).get("processes", 0) > 0 for role in roles)


def last_model_use(trial, session, trials, start):
    """The end of the last model attempt before this trial, in session time."""
    origin = session["started_unix_ms"]
    session_end = session["samples"][-1]["at_ms"]
    ends = []
    for other in trials:
        if other is trial or other["label"] != trial["label"]:
            continue
        if other.get("state") in ("idle", "no_model") or other.get("ended_unix_ms") is None:
            continue
        other_start = other.get("started_unix_ms", origin) - origin
        other_end = other["ended_unix_ms"] - origin
        if 0 <= other_start < other_end <= min(start, session_end):
            ends.append(other_end)
    return max(ends, default=None)


def measure(trial, sessions, trials=()):
    """What the trial used, or None when that is unknown, and the problem with it."""
    if trial["ended_unix_ms"] is None:
        return None, "it has no time window"
    fitting = []
    for session in sessions:
        samples = session["samples"]
        origin = session["started_unix_ms"]
        start = trial.get("started_unix_ms", origin) - origin
        end = trial["ended_unix_ms"] - origin
        if session["label"] == trial["label"] and 0 <= start < end <= samples[-1]["at_ms"]:
            fitting.append((session, start, end))
    if len(fitting) > 1:
        return None, "more than one session with its label covers its window"
    session, start, end = fitting[0] if fitting else (None, 0, 0)
    samples = session["samples"] if session else []
    inside = [s for s in samples if start <= s["at_ms"] <= end]
    if not inside or samples[0]["at_ms"] > start:
        return None, "no session with its label sampled its whole window"
    around = [s["at_ms"] for s in samples]
    gaps = [after - before for before, after in zip(around, around[1:]) if after > start and before < end]
    measured = {"elapsed_ms": end - start, "samples": len(inside), "longest_gap_ms": max(gaps)}
    unknown = {"cpu_ms": None, "memory": {field: [] for field in MEMORY}}
    if not any(runs(s, *HOWL_ROLES) for s in inside):
        return measured | unknown, "no Howl or model process was seen in its window"
    if trial.get("model_expected") and not any(runs(s, "model") for s in inside):
        return measured | unknown, f"marked {trial['state']}, but no model process was seen in its window"
    measured["cpu_ms"] = cpu_at(samples, end) - cpu_at(samples, start)
    measured["memory"] = {
        field: [value for s in inside if (value := total(s, field)) is not None] for field in MEMORY
    }
    before = [s for s in samples if s["at_ms"] <= start]
    running, ran = runs(before[-1], "model"), any(runs(s, "model") for s in before)
    used = any(runs(s, "model") for s in samples)
    problem = None
    if trial["state"] == "cold" and ran:
        problem = "marked cold, but the model " + (
            "was already running" if running else "already ran earlier in the session"
        )
    if trial["state"] == "warm" and used and not running:
        problem = "marked warm, but the model was not running"
    if trial["state"] == "after_idle" and used and not ran:
        problem = "marked after_idle, but the model had not run yet"
    if trial["state"] in ("cold", "after_idle") and used and not any(runs(s, "model") for s in inside):
        problem = f"marked {trial['state']}, but no model ran in its window"
    if trial["state"] == "no_model" and not running and any(runs(s, "model") for s in inside):
        problem = "marked no_model, but the model started in its window"
    if trial["state"] == "unknown":
        problem = "its model state is not known"
    if (
        problem is None
        and trial["state"] == "after_idle"
        and trial.get("model_expected")
    ):
        used_at = last_model_use(trial, session, trials, start)
        if used_at is not None and start - used_at >= IDLE_FLOOR_MS:
            gone = next(
                (s["at_ms"] for s in samples if s["at_ms"] >= used_at and not runs(s, "model")),
                None,
            )
            if gone is not None and gone < used_at + IDLE_FLOOR_MS:
                problem = (
                    "marked after_idle, but the model stopped less than four minutes "
                    "after its last use"
                )
    return measured, problem


def resources_known(measured):
    return measured is not None and measured["cpu_ms"] is not None


def summarize(sessions, trials, baseline=None):
    for number, row in enumerate(trials, 1):
        check_trial(number, row)
    problems, groups, idle = [], defaultdict(list), defaultdict(list)
    for number, session in enumerate(sessions, 1):
        if session["ended"] in ("timeout", "interrupted"):
            problems.append(f"session {number}: ended by {session['ended']}")
        if session["unreadable_processes"]:
            problems.append(f"session {number}: {session['unreadable_processes']} processes could not be read")
        if session.get("clock_drift_ms", 0) > session["interval_ms"]:
            problems.append(
                f"session {number}: the PC's clock moved {session['clock_drift_ms']} ms against the timer, "
                "so its trials may be matched to the wrong samples"
            )
    for number, trial in enumerate(trials, 1):
        measured, problem = measure(trial, sessions, trials)
        if problem:
            problems.append(f"trial {number}: {problem}")
        if trial["state"] == "idle":
            if resources_known(measured):
                idle[trial["label"], trial["case"]].append(measured)
        else:
            groups[trial["label"], trial["state"]].append((trial, measured))
    return {
        "sessions": sessions,
        "groups": {key: summarize_group(rows) for key, rows in sorted(groups.items())},
        "idle": {key: summarize_idle(rows) for key, rows in sorted(idle.items())},
        "matched": match(sessions, groups, baseline, problems) if baseline else {},
        "problems": problems,
    }


def peak(measured, field="working_set"):
    return max(measured["memory"][field], default=None)


def summarize_group(rows):
    measured = [m for _, m in rows if m]
    passed = [t for t, _ in rows if t.get("verified") is True]
    times = [m["elapsed_ms"] for t, m in rows if m and t.get("verified") is True]
    unmeasured = sum(not resources_known(m) for _, m in rows)
    return {
        "attempts": len(rows),
        "verified": len(passed),
        "ungraded": sum(t.get("verified") is None for t, _ in rows),
        "unmeasured": unmeasured,
        "timed": len(times),
        "elapsed_ms": {
            "p50": median(times), "p95": percentile(times, 95), "max": max(times),
        } if times else None,
        "cpu_ms_per_verified":
            sum(m["cpu_ms"] for m in measured) / len(passed) if passed and not unmeasured else None,
        **{
            f"peak_{field}": max((p for m in measured if (p := peak(m, field)) is not None), default=None)
            for field in MEMORY
        },
        "fewest_samples": min((m["samples"] for m in measured), default=0),
        "longest_gap_ms": max((m["longest_gap_ms"] for m in measured), default=None),
    }


def summarize_idle(rows):
    return {
        "windows": len(rows),
        "cpu_percent_of_one_core":
            100 * sum(m["cpu_ms"] for m in rows) / sum(m["elapsed_ms"] for m in rows),
        **{
            field: median(values) if (values := [v for m in rows for v in m["memory"][field]]) else None
            for field in MEMORY
        },
    }


def match(sessions, groups, baseline, problems):
    if len({(tuple(sorted(s["machine"].items())), s["interval_ms"]) for s in sessions}) > 1:
        raise InputError("matched runs need the same machine and the same sampling interval")
    cases = defaultdict(lambda: defaultdict(list))
    for (label, state), rows in groups.items():
        for trial, measured in rows:
            cases[label][trial["case"], state].append((trial, measured))
    if baseline not in cases:
        raise InputError("no trial has the baseline label")
    return {
        label: compare(label, cases[baseline], cases[label], problems)
        for label in sorted(cases) if label != baseline
    }


def compare(label, base, new, problems):
    ratios, lost, gained = defaultdict(list), [], []
    for key in sorted(base.keys() | new.keys()):
        name = " ".join(key)
        if key not in base or key not in new:
            problems.append(f"{label}: {name} ran on one side only")
            continue
        old_passed, new_passed = (
            [m for t, m in side[key] if t.get("verified") is True] for side in (base, new)
        )
        if bool(old_passed) != bool(new_passed):
            other = new[key] if old_passed else base[key]
            if any(t.get("verified") is None for t, _ in other):
                problems.append(f"{label}: {name} passed on one side and was not graded on the other")
            else:
                (lost if old_passed else gained).append(name)
        old_runs, new_runs = ([m for m in passed if m] for passed in (old_passed, new_passed))
        if not old_runs or not new_runs:
            continue
        for field, read in (
            ("elapsed", lambda m: m["elapsed_ms"]),
            ("cpu", lambda m: m["cpu_ms"]),
            ("peak_working_set", peak),
        ):
            before, after = (list(map(read, side)) for side in (old_runs, new_runs))
            if None not in before + after and median(before):
                ratios[field].append(median(after) / median(before))
    return {
        "pairs": len(ratios["elapsed"]),
        "faster": sum(r < 1 for r in ratios["elapsed"]),
        "slower": sum(r > 1 for r in ratios["elapsed"]),
        "lost": lost,
        "gained": gained,
        **{
            f"{field}_ratio": median(ratios[field]) if ratios[field] else None
            for field in ("elapsed", "cpu", "peak_working_set")
        },
    }


def mib(value):
    return "–" if value is None else f"{value / 1024 ** 2:,.0f}"


def number(value, digits=0):
    return "–" if value is None else f"{value:,.{digits}f}"


def table(head, rows):
    lines = [head, ["---"] * len(head), *rows]
    return "\n".join("| " + " | ".join(map(str, line)) + " |" for line in lines) + "\n"


def seconds(milliseconds):
    return number(None if milliseconds is None else milliseconds / 1000, 2)


def session_row(session):
    job, last = session["job"], session["samples"][-1]
    return [
        session["label"], session["ended"], "–" if session["exit_code"] is None else session["exit_code"],
        number(last["at_ms"] / 1000, 1), job["processes"], seconds(job["cpu_ms"]),
        seconds(last["roles"].get("other", {}).get("cpu_ms", 0)), seconds(job["unattributed_cpu_ms"]),
        mib(job["peak_commit"]), seconds(session["profiler_cpu_ms"]), number(session.get("clock_drift_ms")),
    ]


def render(summary):
    parts = ["## Sessions\n", table([
        "Label", "Ended", "Exit code", "Seconds", "Processes", "CPU s, all", "CPU s, other apps",
        "CPU s, not attributed", "Peak commit MiB, all", "Profiler CPU s", "Clock drift ms",
    ], map(session_row, summary["sessions"]))]
    if summary["groups"]:
        rows = []
        gaps = {label for (label, _), g in summary["groups"].items() if g["unmeasured"]}
        for (label, state), g in summary["groups"].items():
            times = None if label in gaps else g["elapsed_ms"]
            times = times or dict.fromkeys(("p50", "p95", "max"))
            rows.append([
                label, state, f"{g['verified']}/{g['attempts']}", g["ungraded"], g["unmeasured"],
                *(number(times[key]) for key in ("p50", "p95", "max")),
                seconds(g["cpu_ms_per_verified"]),
                *(mib(g[f"peak_{field}"]) for field in MEMORY), g["fewest_samples"],
                number(g["longest_gap_ms"]),
            ])
        parts.append("## Tasks\n\nTimes are for verified runs only. CPU is what every attempt used, per verified run.\n")
        parts.append(table([
            "Label", "State", "Verified", "Ungraded", "Unmeasured", "p50 ms", "p95 ms", "Max ms",
            "CPU s per verified", "Peak WS MiB", "Peak private WS MiB", "Peak commit MiB", "Fewest samples",
            "Longest gap ms",
        ], rows))
        if gaps:
            parts.append(f"No times for {', '.join(sorted(gaps))}: not every attempt was measured.\n")
        if any(0 < g["timed"] < 20 for g in summary["groups"].values()):
            parts.append("With fewer than 20 verified runs, p95 is the slowest run, not a tail estimate.\n")
    if summary["idle"]:
        parts.append("## Idle\n")
        parts.append(table(
            ["Label", "Window", "Count", "WS MiB", "Private WS MiB", "Commit MiB", "CPU % of one core"],
            [[label, case, i["windows"], *(mib(i[field]) for field in MEMORY),
              number(i["cpu_percent_of_one_core"], 1)] for (label, case), i in summary["idle"].items()],
        ))
    if summary["matched"]:
        parts.append("## Matched cases\n\nMedian of per-case ratios to the baseline. Below 1 is less.\n")
        if summary["problems"]:
            parts.append("No ratios: they would not be fair while there are problems, listed below.\n")
        parts.append(table(
            ["Label", "Pairs", "Faster", "Slower", "Lost", "Gained", "Elapsed", "CPU", "Peak WS"],
            [[label, m["pairs"], *("–" if summary["problems"] else m[side] for side in ("faster", "slower")),
              len(m["lost"]), len(m["gained"]),
              *(number(None if summary["problems"] else m[f"{field}_ratio"], 2)
                for field in ("elapsed", "cpu", "peak_working_set"))]
             for label, m in summary["matched"].items()],
        ))
        for label, m in summary["matched"].items():
            for name in ("lost", "gained"):
                if m[name]:
                    parts.append(f"{label} {name}: {', '.join(m[name])}\n")
    if summary["problems"]:
        parts.append("## Problems\n")
        parts.append("".join(f"- {problem}\n" for problem in summary["problems"]))
    return "\n".join(parts)
