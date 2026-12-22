"""Measure memory, CPU and elapsed time of Howl and every process it starts.

Opt-in and local: it runs only when you start it, and sends nothing anywhere.
See README.md beside this file.
"""
from argparse import ArgumentParser, ArgumentTypeError
import json
from pathlib import Path
import sys
from time import process_time
from uuid import uuid4

from report import FORMAT, InputError, is_token, render, summarize


def token(value):
    if not is_token(value):
        raise ArgumentTypeError("use a short id: letters, digits, dot, dash and underscore")
    return value


def positive(value):
    try:
        number = float(value)
    except ValueError:
        number = 0
    if not 0 < number < float("inf"):
        raise ArgumentTypeError("use a number above 0")
    return number


def run(args):
    if sys.platform != "win32":
        raise InputError("measuring needs Windows; report works anywhere")
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command:
        raise InputError("give the program to run after --")
    if args.out.exists():
        raise InputError("the --out file exists; sessions are never overwritten")
    program = Path(command[0]).resolve()
    if not program.is_file():
        raise InputError("the program to run was not found; give its path with the extension")
    import family

    measured = family.run([str(program), *command[1:]], args.interval_ms, args.timeout, args.stop_after)
    session = {
        "format": FORMAT, "label": args.label, "session": uuid4().hex[:12], "interval_ms": args.interval_ms,
        "machine": family.machine(), "profiler_cpu_ms": process_time() * 1000, **measured,
    }
    with args.out.open("x", encoding="utf-8") as file:
        json.dump(session, file)
    return {"exit": session["exit_code"], "timeout": 124, "stopped": 0, "interrupted": 130}[session["ended"]]


def read_session(path):
    try:
        session = json.loads(path.read_text(encoding="utf-8"))
        usable = session["format"] == FORMAT and session["samples"]
    except (ValueError, KeyError, TypeError):
        usable = False
    if not usable:
        raise InputError("a session file is not one this version wrote")
    return session


def read_trials(path):
    trials = []
    for number, line in enumerate(path.read_text(encoding="utf-8-sig").splitlines(), 1):
        if line.strip():
            try:
                trials.append(json.loads(line))
            except ValueError:
                raise InputError(f"trials line {number}: not valid JSON") from None
    return trials


def report(args):
    sessions = [read_session(path) for path in args.sessions]
    summary = summarize(sessions, read_trials(args.trials) if args.trials else [], args.baseline)
    sys.stdout.reconfigure(encoding="utf-8")
    print(render(summary))
    return int(bool(summary["problems"]))


def main():
    parser = ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)
    measure = commands.add_parser("run", help="run a program and write one session file")
    measure.add_argument("--label", type=token, required=True, help="what is compared, such as baseline")
    measure.add_argument("--out", type=Path, required=True, help="new session file")
    measure.add_argument("--interval-ms", type=positive, default=100)
    ends = measure.add_mutually_exclusive_group()
    ends.add_argument("--timeout", type=positive, help="seconds after which the run has failed")
    ends.add_argument("--stop-after", type=positive, help="seconds after which to close a program that stays open")
    measure.add_argument("command", nargs="...", help="-- program and its arguments")
    measure.set_defaults(action=run)
    summary = commands.add_parser("report", help="join sessions to graded trials")
    summary.add_argument("sessions", type=Path, nargs="+")
    summary.add_argument("--trials", type=Path, help="JSON Lines written by the grader")
    summary.add_argument("--baseline", type=token, help="label to compare the others with")
    summary.set_defaults(action=report)
    args = parser.parse_args()
    try:
        return args.action(args)
    except (InputError, OSError) as error:
        print(f"error: {error if isinstance(error, InputError) else error.strerror}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
