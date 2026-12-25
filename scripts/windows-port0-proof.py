import json
import os
import re
import secrets
import subprocess
import sys
import threading
import time
import urllib.request

LISTEN = re.compile(r"listening on http://127\.0\.0\.1:(\d+)")


class Server:
    def __init__(self, name, exe, model, log_dir, env_extra=None, remove_log_env=False):
        self.name = name
        self.lines = []
        self.lock = threading.Lock()
        self.port = None
        self.listen_at = None
        self.start_at = time.monotonic()
        env = os.environ.copy()
        env["LLAMA_API_KEY"] = secrets.token_hex(16)
        if remove_log_env:
            for key in list(env):
                if key.startswith("LLAMA_ARG_LOG_"):
                    del env[key]
        if env_extra:
            env.update(env_extra)
        self.api_key = env["LLAMA_API_KEY"]
        self.logf = open(os.path.join(log_dir, f"{name}.log"), "w", encoding="utf-8", buffering=1)
        args = [
            exe,
            "--model", model,
            "--host", "127.0.0.1",
            "--port", "0",
            "--ctx-size", "512",
            "--threads", "2",
            "--parallel", "1",
            "--cache-ram", "0",
            "--reasoning", "off",
            "--fit", "off",
            "--no-repack",
            "--no-webui",
            "--no-warmup",
            "--offline",
            "--log-verbosity", "3",
        ]
        self.proc = subprocess.Popen(
            args,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            stdin=subprocess.DEVNULL,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
            env=env,
            cwd=os.path.dirname(exe),
        )
        self.readers = []
        for stream_name, stream in (("stdout", self.proc.stdout), ("stderr", self.proc.stderr)):
            thread = threading.Thread(target=self._read, args=(stream_name, stream), daemon=True)
            thread.start()
            self.readers.append(thread)

    def _read(self, stream_name, stream):
        for line in stream:
            now = time.monotonic()
            text = line.rstrip("\r\n")
            with self.lock:
                self.lines.append((now, stream_name, text))
                self.logf.write(f"{now - self.start_at:.3f} {stream_name} {text}\n")
                self.logf.flush()
                if self.port is None:
                    match = LISTEN.search(text)
                    if match:
                        port = int(match.group(1))
                        if 0 < port < 65536:
                            self.port = port
                            self.listen_at = now

    def wait_listen(self, timeout):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            with self.lock:
                if self.port is not None:
                    return True
            if self.proc.poll() is not None:
                time.sleep(0.2)
                with self.lock:
                    return self.port is not None
            time.sleep(0.05)
        return False

    def snapshot(self):
        with self.lock:
            return list(self.lines)

    def count_after(self, moment):
        with self.lock:
            return sum(1 for at, _, _ in self.lines if at > moment)

    def streams_of_listen(self):
        with self.lock:
            for at, stream, text in self.lines:
                if self.port is not None and LISTEN.search(text):
                    return stream, text
        return None, None

    def stop(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=10)
        self.logf.close()


def request(url, method="GET", body=None, headers=None, timeout=10):
    data = json.dumps(body).encode("utf-8") if body is not None else None
    req = urllib.request.Request(url, data=data, method=method, headers=headers or {})
    with urllib.request.urlopen(req, timeout=timeout) as response:
        return response.status, response.read().decode("utf-8", "replace")


def check_health(port, timeout=30):
    started = time.monotonic()
    last = None
    while time.monotonic() - started < timeout:
        try:
            status, body = request(f"http://127.0.0.1:{port}/health", timeout=5)
            if status == 200:
                return round(time.monotonic() - started, 3), body
            last = f"status {status}: {body}"
        except Exception as err:
            last = repr(err)
        time.sleep(0.2)
    raise RuntimeError(f"/health on port {port} failed: {last}")


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    exe = os.path.abspath(sys.argv[1])
    model = os.path.abspath(sys.argv[2])
    log_dir = os.path.abspath(sys.argv[3])
    os.makedirs(log_dir, exist_ok=True)
    summary = {"server": exe, "model": model, "runs": {}}

    first = Server("a", exe, model, log_dir)
    second = Server("b", exe, model, log_dir)
    servers = [first, second]
    try:
        ports = {}
        for server in servers:
            arrived = server.wait_listen(150)
            if not arrived:
                raise SystemExit(
                    f"{server.name} never printed the listening line through a pipe; "
                    f"exit={server.proc.poll()}"
                )
            elapsed = round(server.listen_at - server.start_at, 3)
            stream, text = server.streams_of_listen()
            ports[server.name] = server.port
            summary["runs"][server.name] = {
                "pid": server.proc.pid,
                "port": server.port,
                "listen_elapsed_seconds": elapsed,
                "listen_stream": stream,
                "listen_line": text,
                "alive_at_listen": server.proc.poll() is None,
            }
            print(f"{server.name}: port {server.port} after {elapsed}s on {stream}: {text}")
        if ports["a"] == ports["b"]:
            raise SystemExit(f"both servers got the same port {ports['a']}")
        if first.proc.poll() is not None or second.proc.poll() is not None:
            raise SystemExit("a server exited before the checks")
        summary["distinct_ports"] = ports["a"] != ports["b"]
        summary["both_alive_at_once"] = True

        for server in servers:
            health_seconds, health_body = check_health(server.port)
            before = server.listen_at
            started = time.monotonic()
            status, reply = request(
                f"http://127.0.0.1:{server.port}/v1/chat/completions",
                method="POST",
                body={
                    "messages": [{"role": "user", "content": "Reply with one word: hello"}],
                    "max_tokens": 1,
                    "temperature": 0,
                },
                headers={
                    "Authorization": f"Bearer {server.api_key}",
                    "Content-Type": "application/json",
                },
                timeout=120,
            )
            request_seconds = round(time.monotonic() - started, 3)
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline and server.count_after(before) == 0:
                time.sleep(0.1)
            flow = server.count_after(before)
            after_verify = server.count_after(time.monotonic() - request_seconds - 0.001)
            entry = summary["runs"][server.name]
            entry.update({
                "health_status": 200,
                "health_seconds_after_listen": health_seconds,
                "health_body": health_body,
                "chat_status": status,
                "chat_seconds": request_seconds,
                "chat_reply": reply[:200],
                "lines_after_listen": flow,
                "still_alive_after_request": server.proc.poll() is None,
            })
            print(
                f"{server.name}: health 200 in {health_seconds}s; chat {status} in "
                f"{request_seconds}s; {flow} output lines after listening"
            )
            if status != 200:
                raise SystemExit(f"{server.name} chat returned {status}")
            if flow == 0:
                raise SystemExit(f"{server.name} printed nothing after the listening line")
            if server.proc.poll() is not None:
                raise SystemExit(f"{server.name} exited while it should keep running")
        time.sleep(1)
        for server in servers:
            lines = server.count_after(server.listen_at)
            summary["runs"][server.name]["lines_after_listen_at_stop"] = lines
            print(f"{server.name}: {lines} output lines after listening before stop")
            if lines == 0:
                raise SystemExit(f"{server.name} did not keep printing output")
    finally:
        for server in servers:
            server.stop()

    polluted = {
        "LLAMA_ARG_LOG_VERBOSITY": "1",
        "LLAMA_ARG_LOG_FILE": os.path.join(log_dir, "polluted.log"),
        "LLAMA_ARG_LOG_JSONL": "1",
        "LLAMA_ARG_LOG_PREFIX": "1",
        "LLAMA_ARG_LOG_TIMESTAMPS": "1",
        "LLAMA_ARG_LOG_COLORS": "on",
    }
    third = Server("c", exe, model, log_dir, env_extra=polluted, remove_log_env=True)
    try:
        if not third.wait_listen(150):
            raise SystemExit(
                f"c never printed the listening line with polluted parent env; "
                f"exit={third.proc.poll()}"
            )
        elapsed = round(third.listen_at - third.start_at, 3)
        stream, text = third.streams_of_listen()
        health_seconds, _ = check_health(third.port)
        summary["runs"]["c"] = {
            "pid": third.proc.pid,
            "port": third.port,
            "listen_elapsed_seconds": elapsed,
            "listen_stream": stream,
            "listen_line": text,
            "parent_env_removed": sorted(polluted),
            "health_seconds_after_listen": health_seconds,
        }
        print(f"c: clean line with polluted parent env: port {third.port} after {elapsed}s on {stream}")
    finally:
        third.stop()

    with open(os.path.join(log_dir, "summary.json"), "w", encoding="utf-8") as handle:
        json.dump(summary, handle, indent=2)
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
