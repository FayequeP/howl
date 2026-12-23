"""Sample a program and everything it starts, from inside a Windows job object."""
import ctypes as C
from ctypes import wintypes as W
import os
from pathlib import Path
import subprocess
import sys
from time import perf_counter, time
import _winapi

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "benchmarks" / "low-spec"))
from job_probe import (
    SIZE, Accounting, Limits, Memory, api, assign, check, create_job, k32,
    memory, query_job, resume, set_job, terminate,
)

ACCOUNTING, PROCESS_IDS, EXTENDED_LIMITS = 1, 3, 9
KILL_ON_CLOSE = 0x2000
CREATE_SUSPENDED = 0x4
QUERY_LIMITED = 0x1000
GONE, MORE_DATA = 87, 234
RUNNING = 258
ENDING_MS = 1000

open_process = api(k32, "OpenProcess", W.HANDLE, W.DWORD, W.BOOL, W.DWORD)
in_job = api(k32, "IsProcessInJob", W.BOOL, W.HANDLE, W.HANDLE, C.POINTER(W.BOOL))
image_name = api(k32, "QueryFullProcessImageNameW", W.BOOL, W.HANDLE, W.DWORD, W.LPWSTR, C.POINTER(W.DWORD))
process_times = api(k32, "GetProcessTimes", W.BOOL, W.HANDLE, *[C.POINTER(C.c_ulonglong)] * 4)
memory_status = api(k32, "GlobalMemoryStatusEx", W.BOOL, C.c_void_p)


class MemoryWithPrivateSet(Memory):
    """PROCESS_MEMORY_COUNTERS_EX2, known to Windows since September 2023."""
    _fields_ = [("private_ws", SIZE), ("shared_commit", C.c_ulonglong)]


class MemoryStatus(C.Structure):
    _fields_ = [("length", W.DWORD), ("load", W.DWORD), ("total", C.c_ulonglong), ("rest", C.c_ulonglong * 6)]


def machine():
    status = MemoryStatus(length=C.sizeof(MemoryStatus))
    check(memory_status(C.byref(status)))
    version = sys.getwindowsversion()
    return {
        "os_build": f"{version.major}.{version.minor}.{version.build}",
        "logical_cpus": os.cpu_count(),
        "memory_mib": status.total // 1024 ** 2,
    }


def has_exited(handle, wait_ms=0):
    return _winapi.WaitForSingleObject(handle, wait_ms) != RUNNING


def role_of(handle):
    """None when Windows does not say, as for a process that is ending."""
    path = C.create_unicode_buffer(32768)
    if not image_name(handle, 0, path, C.byref(W.DWORD(len(path)))):
        return None
    name = path.value.rsplit("\\", 1)[-1].lower()
    if name.startswith("howl"):
        return "howl"
    return "model" if name == "llama-server.exe" else "other"


def cpu_ms(handle):
    created, exited, kernel, user = (C.c_ulonglong() for _ in range(4))
    check(process_times(handle, *map(C.byref, (created, exited, kernel, user))))
    return (kernel.value + user.value) / 1e4


def memory_of(handle):
    for kind in (MemoryWithPrivateSet, Memory):
        counters = kind(cb=C.sizeof(kind))
        if memory(handle, C.byref(counters), counters.cb):
            return {
                "working_set": counters.ws,
                "private_working_set": getattr(counters, "private_ws", None),
                "commit": counters.private,
            }
    raise C.WinError(C.get_last_error())


def nothing(cpu=0):
    return {"processes": 0, "cpu_ms": cpu, "working_set": 0, "private_working_set": 0, "commit": 0}


class Family:
    """Every process in a job. A handle is held until its process has exited,
    so its last CPU time is read and its id cannot be reused before that."""

    def __init__(self, job):
        self.job = job
        self.running = {}
        self.exited_cpu = {}
        self.unreadable = set()

    def process_ids(self):
        room = 64
        while True:
            class Ids(C.Structure):
                _fields_ = [("assigned", W.DWORD), ("listed", W.DWORD), ("ids", SIZE * room)]
            found = Ids()
            if query_job(self.job, PROCESS_IDS, C.byref(found), C.sizeof(found), None):
                return found.ids[:found.listed]
            if C.get_last_error() != MORE_DATA:
                raise C.WinError(C.get_last_error())
            room *= 2

    def find_new(self):
        for pid in self.process_ids():
            if pid in self.running:
                continue
            handle = open_process(QUERY_LIMITED | _winapi.SYNCHRONIZE, False, pid)
            if not handle:
                if C.get_last_error() != GONE:
                    self.unreadable.add(pid)
                continue
            inside = W.BOOL()
            check(in_job(handle, self.job, C.byref(inside)))
            role = role_of(handle) if inside else None
            if role:
                self.running[pid] = handle, role
                continue
            if inside and not has_exited(handle, ENDING_MS):
                self.unreadable.add(pid)
            _winapi.CloseHandle(handle)

    def sample(self):
        self.find_new()
        roles = {role: nothing(cpu) for role, cpu in self.exited_cpu.items()}
        for pid, (handle, role) in list(self.running.items()):
            into = roles.setdefault(role, nothing())
            held = memory_of(handle)
            exited = has_exited(handle)
            used = cpu_ms(handle)
            into["cpu_ms"] += used
            if exited:
                self.exited_cpu[role] = self.exited_cpu.get(role, 0) + used
                del self.running[pid]
                _winapi.CloseHandle(handle)
                continue
            into["processes"] += 1
            for field, value in held.items():
                into[field] = None if value is None or into[field] is None else into[field] + value
        return roles

    def close(self):
        for handle, _ in self.running.values():
            _winapi.CloseHandle(handle)


def job_totals(job):
    accounting, limits = Accounting(), Limits()
    check(query_job(job, ACCOUNTING, C.byref(accounting), C.sizeof(accounting), None))
    check(query_job(job, EXTENDED_LIMITS, C.byref(limits), C.sizeof(limits), None))
    return {
        "cpu_ms": (accounting.user + accounting.kernel) / 1e4,
        "peak_commit": limits.peak_job,
        "processes": accounting.total,
    }


def run(command, interval_ms, timeout=None, stop_after=None):
    """Run the command to its end, or to a limit, and return what it used."""
    limit = Limits(flags=KILL_ON_CLOSE)
    job = check(create_job(None, None))
    family = Family(job)
    process = thread = None
    samples = []
    try:
        check(set_job(job, EXTENDED_LIMITS, C.byref(limit), C.sizeof(limit)))
        process, thread, _, _ = _winapi.CreateProcess(
            command[0], subprocess.list2cmdline(command), None, None, False, CREATE_SUSPENDED, None, None, None,
        )
        try:
            check(assign(job, process))
        except OSError:
            _winapi.TerminateProcess(process, 1)
            raise

        def sample():
            nonlocal drift_ms
            at, clock = (perf_counter() - start) * 1000, time() * 1000
            drift_ms = max(drift_ms, abs(clock - started_unix_ms - at))
            samples.append({"at_ms": round(at), "roles": family.sample()})

        drift_ms = 0
        samples.append({"at_ms": 0, "roles": family.sample()})
        start, started_unix_ms = perf_counter(), time() * 1000
        if resume(thread) == 0xFFFFFFFF:
            raise C.WinError(C.get_last_error())
        limit_s = timeout or stop_after
        ended, exit_code = "exit", None
        try:
            due = start
            while True:
                due = max(due + interval_ms / 1000, perf_counter())
                until = min(due, start + limit_s) if limit_s else due
                wait_ms = max(0, round((until - perf_counter()) * 1000))
                if _winapi.WaitForSingleObject(process, wait_ms) != RUNNING:
                    exit_code = _winapi.GetExitCodeProcess(process)
                    break
                if limit_s and perf_counter() - start >= limit_s:
                    ended = "timeout" if timeout else "stopped"
                    break
                sample()
        except KeyboardInterrupt:
            ended = "interrupted"
        sample()
        totals = job_totals(job)
        attributed = sum(role["cpu_ms"] for role in samples[-1]["roles"].values())
        totals["unattributed_cpu_ms"] = max(0, totals["cpu_ms"] - attributed)
        return {
            "started_unix_ms": round(started_unix_ms), "ended": ended, "exit_code": exit_code, "job": totals,
            "unreadable_processes": len(family.unreadable), "clock_drift_ms": round(drift_ms), "samples": samples,
        }
    finally:
        terminate(job, 1)
        family.close()
        for handle in (thread, process, job):
            if handle is not None:
                _winapi.CloseHandle(handle)
