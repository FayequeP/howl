"""Run a Windows command and its descendants under a private commit cap."""
import argparse
import ctypes as C
from ctypes import wintypes as W
import json
import msvcrt
import os
from pathlib import Path
import re
from statistics import median
import subprocess
from threading import Thread
from time import perf_counter
import _winapi

SIZE = C.c_size_t
LL = C.c_longlong


class Limits(C.Structure):
    _fields_ = [
        ("process_time", LL), ("job_time", LL), ("flags", W.DWORD),
        ("min_ws", SIZE), ("max_ws", SIZE), ("active", W.DWORD),
        ("affinity", SIZE), ("priority", W.DWORD), ("scheduling", W.DWORD),
        ("io", C.c_ulonglong * 6), ("process_memory", SIZE),
        ("job_memory", SIZE), ("peak_process", SIZE), ("peak_job", SIZE),
    ]


class Accounting(C.Structure):
    _fields_ = [
        ("user", LL), ("kernel", LL), ("period_user", LL),
        ("period_kernel", LL), ("faults", W.DWORD), ("total", W.DWORD),
        ("active", W.DWORD), ("terminated", W.DWORD),
    ]


class Memory(C.Structure):
    _fields_ = [
        ("cb", W.DWORD), ("faults", W.DWORD), ("peak_ws", SIZE),
        ("ws", SIZE), ("quotas", SIZE * 4), ("commit", SIZE),
        ("peak_commit", SIZE), ("private", SIZE),
    ]


k32 = C.WinDLL("kernel32", use_last_error=True)
psapi = C.WinDLL("psapi", use_last_error=True)


def api(lib, name, result, *args):
    fn = getattr(lib, name)
    fn.restype, fn.argtypes = result, args
    return fn


create_job = api(k32, "CreateJobObjectW", W.HANDLE, C.c_void_p, W.LPCWSTR)
set_job = api(k32, "SetInformationJobObject", W.BOOL, W.HANDLE, C.c_int, C.c_void_p, W.DWORD)
query_job = api(k32, "QueryInformationJobObject", W.BOOL, W.HANDLE, C.c_int, C.c_void_p, W.DWORD, C.c_void_p)
assign = api(k32, "AssignProcessToJobObject", W.BOOL, W.HANDLE, W.HANDLE)
resume = api(k32, "ResumeThread", W.DWORD, W.HANDLE)
terminate = api(k32, "TerminateJobObject", W.BOOL, W.HANDLE, W.UINT)
memory = api(psapi, "GetProcessMemoryInfo", W.BOOL, W.HANDLE, C.c_void_p, W.DWORD)


def check(result):
    if not result:
        raise C.WinError(C.get_last_error())
    return result


def run(command, cwd, input_bytes, marker, timeout, steady_seconds, cap, console=False):
    if not 0 < cap <= SIZE(-1).value:
        raise ValueError(
            f"job cap of {cap} bytes does not fit a {C.sizeof(SIZE) * 8}-bit SIZE_T; "
            "the default 4 GiB cap requires 64-bit Python"
        )
    limit = Limits()
    limit.flags = 0x2000 | 0x200  # kill-on-close and job-wide commit cap
    limit.job_memory = cap
    job = check(create_job(None, None))
    proc = thread = None
    try:
        check(set_job(job, 9, C.byref(limit), C.sizeof(limit)))
        if console:
            api(k32, "AllocConsole", W.BOOL)()
        with open("CONIN$" if console else os.devnull, "rb") as empty:
            stdin = msvcrt.get_osfhandle(empty.fileno())
            if input_bytes is not None:
                stdin, child_write = _winapi.CreatePipe(None, 0)
            read, write = _winapi.CreatePipe(None, 0)
            for handle in (stdin, write):
                os.set_handle_inheritable(handle, True)
            si = subprocess.STARTUPINFO(
                dwFlags=subprocess.STARTF_USESTDHANDLES,
                hStdInput=stdin, hStdOutput=write, hStdError=write,
                lpAttributeList={"handle_list": [stdin, write]},
            )
            output = bytearray()
            marker_at = []

            def drain():
                while True:
                    try:
                        chunk = _winapi.ReadFile(read, 4096)[0]
                    except BrokenPipeError:
                        break
                    if not chunk:
                        break
                    output.extend(chunk)
                    if marker and not marker_at and marker in output:
                        marker_at.append(perf_counter())

            start = perf_counter()
            try:
                proc, thread, pid, _ = _winapi.CreateProcess(
                    command[0], subprocess.list2cmdline(command), None, None, True,
                    0x4 | (0 if console else 0x08000000) | 0x00080000, None, str(cwd), si,
                )
            finally:
                _winapi.CloseHandle(write)
                if input_bytes is not None:
                    _winapi.CloseHandle(stdin)
            reader = Thread(target=drain, daemon=True)
            reader.start()
            check(assign(job, proc))
            if resume(thread) == 0xFFFFFFFF:
                raise C.WinError(C.get_last_error())
            if input_bytes is not None:
                _winapi.WriteFile(child_write, input_bytes)
                _winapi.CloseHandle(child_write)
            counters = Memory()
            counters.cb = C.sizeof(counters)
            samples = []

            def take_sample():
                if memory(proc, C.byref(counters), C.sizeof(counters)):
                    samples.append((perf_counter() - start, counters.ws, counters.private, counters.peak_ws, counters.peak_commit))

            deadline = start + timeout
            while _winapi.WaitForSingleObject(proc, 5) == 258:
                take_sample()
                now = perf_counter()
                if now >= deadline or steady_seconds and now - start >= steady_seconds:
                    exit_code = None
                    break
            else:
                exit_code = _winapi.GetExitCodeProcess(proc)
            end = perf_counter()
            take_sample()
            check(query_job(job, 9, C.byref(limit), C.sizeof(limit), None))
            accounting = Accounting()
            check(query_job(job, 1, C.byref(accounting), C.sizeof(accounting), None))
            check(terminate(job, 255))
            reader.join(timeout=5)
            if reader.is_alive():
                raise RuntimeError("child output stream did not close")
            _winapi.CloseHandle(read)
            steady = [s for s in samples if steady_seconds and s[0] >= steady_seconds / 2]
            elapsed = end - start
            cpu_s = (accounting.user + accounting.kernel) / 1e7
            return {
                "exit": exit_code, "pid": pid, "command": command, "wall_ms": elapsed * 1000,
                "marker_ms": (marker_at[0] - start) * 1000 if marker_at else None,
                "job_cpu_ms": cpu_s * 1000, "average_one_core_pct": cpu_s * 100 / elapsed,
                "peak_working_set": max((s[3] for s in samples), default=None),
                "peak_private_commit": max((s[4] for s in samples), default=None),
                "steady_working_set": median(s[1] for s in steady) if steady else None,
                "steady_private_bytes": median(s[2] for s in steady) if steady else None,
                "sample_count": len(samples), "job_cap": limit.job_memory,
                "job_flags": limit.flags, "job_peak_commit": limit.peak_job,
                "job_processes": accounting.total,
                "output": output.decode("utf-8", errors="replace"),
            }
    finally:
        _winapi.CloseHandle(job)
        if thread is not None:
            _winapi.CloseHandle(thread)
        if proc is not None:
            _winapi.CloseHandle(proc)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cwd", type=Path, default=Path.cwd())
    parser.add_argument("--input", help="Escape newlines as backslash-n")
    parser.add_argument("--marker")
    parser.add_argument("--expect")
    parser.add_argument("--timeout", type=float, default=30)
    parser.add_argument("--steady-seconds", type=float)
    parser.add_argument("--console", action="store_true")
    parser.add_argument("--cap-mib", type=int, default=4096)
    parser.add_argument("--iterations", type=int, default=1)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command or args.cap_mib < 1 or args.iterations < 1:
        parser.error("a command and positive cap and iteration counts are required")
    input_bytes = args.input.replace(r"\n", "\n").encode() if args.input is not None else None
    marker = args.marker.encode() if args.marker else None
    rows = [
        run(command, args.cwd, input_bytes, marker, args.timeout, args.steady_seconds, args.cap_mib * 1024 ** 2, args.console)
        for _ in range(args.iterations)
    ]
    print(json.dumps(rows, indent=2))
    return int(any(
        row["exit"] != (None if args.steady_seconds else 0)
        or marker and row["marker_ms"] is None
        or args.expect and not re.search(args.expect, row["output"])
        for row in rows
    ))


if __name__ == "__main__":
    raise SystemExit(main())
