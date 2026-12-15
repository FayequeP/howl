"""Measure the Zipline installer and native UIA adapter against local fixtures."""
from argparse import ArgumentParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from threading import Thread
from time import perf_counter, sleep
from uuid import uuid4

from job_probe import run

CAP = 4 * 1024 ** 3
HERE = Path(__file__).resolve().parent
INSTALL = Path(os.environ["LOCALAPPDATA"]) / "Programs" / "Zipline"
EXE = INSTALL / "zipline.exe"


class SearchForm(BaseHTTPRequestHandler):
    def do_GET(self):
        page = (
            b'<title>Zipline local search</title><form action="/found">'
            b'<label>Query <input name="q" value="low spec"></label>'
            b'<button>Search</button></form>'
        )
        if self.path.startswith("/found?"):
            self.server.received.append(self.path)
            page = b'<title>Results</title><h1>Found low spec</h1>'
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(page)))
        self.end_headers()
        self.wfile.write(page)

    def log_message(self, *_args):
        pass


class SearchServer(ThreadingHTTPServer):
    def handle_error(self, request, address):
        if not isinstance(sys.exception(), (BrokenPipeError, ConnectionResetError)):
            super().handle_error(request, address)


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--iterations", type=int, default=10)
    parser.add_argument("--browser-iterations", type=int)
    parser.add_argument("--browser-only", action="store_true")
    actions = parser.add_mutually_exclusive_group()
    actions.add_argument("--uia-adapter", type=Path, help="path to low_spec_uia.exe")
    actions.add_argument("--legacy-cli-actions", action="store_true",
                         help="only for installers built before live approval was required")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--voice-dll", type=Path)
    parser.add_argument("--voice-model", type=Path)
    parser.add_argument("--install-dir", type=Path, default=INSTALL)
    args = parser.parse_args()
    if args.iterations < 1 or args.browser_iterations is not None and args.browser_iterations < 1:
        parser.error("iteration counts must be positive")
    if (args.browser_only or args.browser_iterations is not None) and not args.legacy_cli_actions:
        parser.error("unattended Chrome search requires a pre-approval installer and --legacy-cli-actions")
    work = args.output.resolve().parent
    work.mkdir(parents=True, exist_ok=True)
    results = {}
    exe = str((args.install_dir / EXE.name).resolve())

    def measure(name, argv, *, input=None, marker=None, expect=None, steady=None,
                console=False, observe=None, times=None, before=None):
        results[name] = []
        for i in range(args.iterations if times is None else times):
            if before:
                before(i)
            item = run(
                argv(i) if callable(argv) else argv, work, input, marker, 30, steady, CAP, console,
            )
            passed = item["exit"] == (None if steady else 0) and (
                marker is None or item["marker_ms"] is not None
            ) and (expect is None or re.search(expect, item["output"]) is not None)
            if observe:
                observed = observe(i)
                item["observed_effect"] = observed
                passed = passed and bool(observed)
            item["passed"] = passed
            results[name].append(item)
        print(name, sum(row["passed"] for row in results[name]), "/", len(results[name]), flush=True)

    evidence = work / "desktop-fixture.log"
    evidence.unlink(missing_ok=True)
    desk = None if args.browser_only else subprocess.Popen([
        "powershell.exe", "-NoProfile", "-NonInteractive", "-STA",
        "-ExecutionPolicy", "Bypass", "-File", str(HERE / "desktop_fixture.ps1"),
        "-Evidence", str(evidence),
    ], creationflags=subprocess.CREATE_NO_WINDOW)
    try:
        if desk is not None:
            run_desktop(desk, evidence, exe, args, measure)
        if args.legacy_cli_actions:
            run_browser(args, exe, work, measure)
        if not args.browser_only and args.voice_dll and args.voice_model:
            measure("installed voice load and listen-ready idle",
                    [exe, "--voice", str(args.voice_dll.resolve()), str(args.voice_model.resolve())],
                    marker=b"Hold Space to talk", steady=5, console=True, times=3)
    finally:
        if desk is not None:
            desk.terminate()
            desk.wait()
        args.output.write_text(json.dumps(results, indent=2), encoding="utf-8")
    return int(any(not row["passed"] for rows in results.values() for row in rows))


def run_browser(args, exe, work, measure):
    with SearchServer(("127.0.0.1", 0), SearchForm) as server:
        server.received = []
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            url = f"http://127.0.0.1:{server.server_port}/"
            offset = [0]

            def browser_search(i):
                offset[0] = len(server.received)
                return [exe, "--target", "chrome", "--headless", "--url", url,
                        "--profile-dir", str(work / f"chrome-profile-{i}-{uuid4().hex[:8]}"), "search"]

            measure("Chrome launch and search", browser_search, expect="Verified:",
                    observe=lambda _i: [p for p in server.received[offset[0]:] if p == "/found?q=low+spec"],
                    times=args.browser_iterations)
        finally:
            server.shutdown()
            thread.join()


def run_desktop(desk, evidence, exe, args, measure):
    def read_evidence():
        deadline = perf_counter() + 1
        while True:
            try:
                return evidence.read_text().splitlines()
            except (FileNotFoundError, PermissionError):
                if perf_counter() >= deadline:
                    raise
                sleep(0.025)

    deadline = perf_counter() + 15
    while desk.poll() is None and perf_counter() < deadline:
        if evidence.exists() and f"ready:{desk.pid}" in read_evidence():
            break
        sleep(0.05)
    else:
        raise RuntimeError("WinForms fixture did not become ready")
    native = [exe, "--target", "desktop", "--pid", str(desk.pid)]
    cursor = [0]

    def reset(_i):
        cursor[0] = len(read_evidence())

    def effect(expected):
        return lambda i: [
            line for line in read_evidence()[cursor[0]:]
            if line == (expected(i) if callable(expected) else expected)
        ]

    measure("CLI help", [exe, "--help"], marker=b"Usage:")
    measure("tray idle", [str(args.install_dir / "zipline-tray.exe")], steady=5, times=3)
    if args.uia_adapter:
        measure("UIA inspect", [str(args.uia_adapter.resolve()), str(desk.pid), "inspect"],
                marker=b'"Query"', expect=r"quality: Usable")
    elif args.legacy_cli_actions:
        measure("UIA inspect", native, input=b":inspect\n:quit\n",
                marker=b'"Query"', expect=r"quality: Usable")
    if args.uia_adapter or args.legacy_cli_actions:
        action_target = [str(args.uia_adapter.resolve()), str(desk.pid)] if args.uia_adapter else native
        suffix = [] if args.uia_adapter else ["into", "Query"]
        click = ["click"] if args.uia_adapter else ["click", "Apply"]
        measure("UIA type", lambda i: action_target + ["type", f"low spec {i}"] + suffix,
                expect="Verified:", observe=effect(lambda i: f"query:low spec {i}"), before=reset)
        measure("UIA search", action_target + ["search"], expect="Verified:",
                observe=effect(f"search:low spec {args.iterations - 1}"), before=reset)
        measure("UIA click", action_target + click, expect="Verified:",
                observe=effect("clicked:apply"), before=reset)
    measure("OCR crop", [exe, "ocr", "55", "65", "500", "220"], expect="Zipline OCR Sample")


if __name__ == "__main__":
    raise SystemExit(main())
