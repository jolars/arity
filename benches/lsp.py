#!/usr/bin/env python3
r"""Measure latency, runtime, and resident memory in an R LSP session.

The harness samples each server's complete process tree from ``/proc`` and
records four milestones: initialized baseline, files-opened settled state,
post-edit settled state, and the sampled peak. Arity and languageserver use
stdio and Python's standard library. Ark uses TCP and requires jupyter_client.
Adapted from Panache's ``benches/lsp_memory.py``.

Compare Arity and Ark on one pinned tidyr file with two fresh session pairs:

    task bench-lsp -- --compare-ark --request completion --request project_references

Omit --request to time all applicable warm requests. Use --file to select a
corpus-relative R file (default R/pivot-wide.R) and --cpu to pin both servers.
The comparison prints to stdout. Compare item counts and payload sizes alongside
latency, especially when the servers return different completion candidate sets.

The A/B mode compares two release builds on one pinned tidyr file and prints
the results to stdout.

    python3 benches/lsp.py --arity target/baseline --candidate target/candidate \
        --request document_symbol --file R/pivot-wide.R --cpu 2
"""

import argparse
import hashlib
import itertools
import json
import math
import os
import platform
import shutil
import statistics
import subprocess
import tempfile
import threading
import time
from datetime import datetime, timezone
from pathlib import Path

from artifact import update_artifact
from lsp_servers import ArkServer, StdioServer, ark_dependencies, r_runtime

CLK_TCK = os.sysconf("SC_CLK_TCK")
IDLE_CPU_PERCENT = 5.0
MILESTONES = ("baseline", "settled", "edited", "peak")
SCHEMA_VERSION = 1
SAMPLE_INTERVAL_SECONDS = 0.15
SERVER_META = {
    "arity": ("Arity", "static R analysis and native package indexing"),
    "languageserver": ("languageserver", "R-backed analysis and lintr diagnostics"),
    "ark": ("Ark", "R kernel with embedded language server and Oak analysis"),
}
ROOT = Path(__file__).resolve().parents[1]
CORPUS_REPO = "https://github.com/tidyverse/tidyr.git"
CORPUS_REVISION = "bfdfc359b90b5f1432eb9de21cd03d9c11893137"  # v1.3.2.


# --- /proc sampling ---------------------------------------------------------


def parse_rss_kb(status):
    """Return VmRSS from one ``/proc/<pid>/status`` payload."""
    for line in status.splitlines():
        if line.startswith("VmRSS:"):
            return int(line.split()[1])
    return 0


def parse_cpu_ticks(stat):
    """Return user + system ticks from one ``/proc/<pid>/stat`` payload."""
    fields = stat[stat.rindex(")") + 2 :].split()
    return int(fields[11]) + int(fields[12])


def process_tree(root_pid):
    """Return every live PID in the process tree rooted at ``root_pid``."""
    pids = {root_pid}
    frontier = [root_pid]
    while frontier:
        pid = frontier.pop()
        try:
            tasks = list(Path(f"/proc/{pid}/task").iterdir())
        except OSError:
            continue
        for task in tasks:
            try:
                children = (task / "children").read_text().split()
            except OSError:
                continue
            for child in map(int, children):
                if child not in pids:
                    pids.add(child)
                    frontier.append(child)
    return pids


def read_process(pid):
    """Return RSS, PSS, and CPU ticks for one process, or ``None`` if gone."""
    try:
        status = Path(f"/proc/{pid}/status").read_text()
        stat = Path(f"/proc/{pid}/stat").read_text()
    except OSError:
        return None

    rss = parse_rss_kb(status)
    try:
        pss = 0
        for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
            if line.startswith("Pss:"):
                pss = int(line.split()[1])
                break
    except (FileNotFoundError, ProcessLookupError):
        return None

    return rss, pss, parse_cpu_ticks(stat)


def sample_tree(root_pid):
    """Sum RSS, PSS, CPU ticks, and process count over a live process tree."""
    rss = pss = cpu = count = 0
    for pid in process_tree(root_pid):
        reading = read_process(pid)
        if reading is None:
            continue
        rss += reading[0]
        pss += reading[1]
        cpu += reading[2]
        count += 1
    return rss, pss, cpu, count


class Sampler(threading.Thread):
    def __init__(
        self, pid, interval=SAMPLE_INTERVAL_SECONDS, idle_cpu_percent=IDLE_CPU_PERCENT
    ):
        super().__init__(daemon=True)
        self.pid = pid
        self.interval = interval
        self.idle_cpu_fraction = idle_cpu_percent / 100
        self.stop_flag = threading.Event()
        self.samples = []
        self.peak_rss = 0
        self.peak_pss = 0
        self.peak_processes = 0
        self.started_at = time.monotonic()
        self.error = None

    def run(self):
        try:
            while not self.stop_flag.is_set():
                rss, pss, cpu, count = sample_tree(self.pid)
                if count:
                    elapsed = time.monotonic() - self.started_at
                    self.samples.append((elapsed, rss, pss, cpu, count))
                    self.peak_rss = max(self.peak_rss, rss)
                    self.peak_pss = max(self.peak_pss, pss)
                    self.peak_processes = max(self.peak_processes, count)
                self.stop_flag.wait(self.interval)
        except (OSError, ValueError) as error:
            self.error = error

    def milestone(self):
        if self.error is not None:
            raise RuntimeError("process sampling failed") from self.error
        rss, pss, _, count = sample_tree(self.pid)
        if not count:
            raise RuntimeError("server process tree exited before a memory milestone")
        self.peak_rss = max(self.peak_rss, rss)
        self.peak_pss = max(self.peak_pss, pss)
        self.peak_processes = max(self.peak_processes, count)
        return {
            "rss_mb": round(rss / 1024, 1),
            "pss_mb": round(pss / 1024, 1),
            "processes": count,
        }

    def peak(self):
        return {
            "rss_mb": round(self.peak_rss / 1024, 1),
            "pss_mb": round(self.peak_pss / 1024, 1),
            "processes": self.peak_processes,
        }

    def quiet_since(self, seconds, not_before=0.0):
        """Return the quiet window's start, excluding samples from earlier phases."""
        if not self.samples:
            return None
        cutoff = max(self.samples[-1][0] - seconds, not_before)
        window = [sample for sample in self.samples if sample[0] >= cutoff]
        span = window[-1][0] - window[0][0] if len(window) >= 3 else 0.0
        # Permit sampling slop without shortening the requested quiet period.
        if span <= 0 or span < seconds - self.interval * 1.5:
            return None
        # Exited workers remove their lifetime ticks from the process-tree sum.
        # Restart the quiet window instead of interpreting that drop as idle CPU.
        if any(b[3] < a[3] or b[4] != a[4] for a, b in itertools.pairwise(window)):
            return None
        cpu_seconds = (window[-1][3] - window[0][3]) / CLK_TCK
        if max(0, cpu_seconds) / span >= self.idle_cpu_fraction:
            return None
        return window[0][0]


# --- minimal LSP client -----------------------------------------------------


class Client:
    def __init__(self, server, timeout):
        self.server = server
        self.proc = server.proc
        self.stdin, self.stdout = server.connect(timeout)
        self.next_id = 1
        self.write_lock = threading.Lock()
        self.responses = {}
        self.notifications = []
        self.state = threading.Condition()
        self.alive = True
        self.reader = threading.Thread(target=self._read_loop, daemon=True)
        self.reader.start()

    def _read_loop(self):
        try:
            self._read_messages()
        except (OSError, ValueError):
            pass
        finally:
            with self.state:
                self.alive = False
                self.state.notify_all()

    def _read_messages(self):
        while True:
            length = None
            while True:
                line = self.stdout.readline()
                if not line:
                    return
                line = line.strip()
                if not line:
                    break
                if line.lower().startswith(b"content-length:"):
                    length = int(line.split(b":", 1)[1])
            if length is None:
                continue
            try:
                message = json.loads(self.stdout.read(length))
            except (json.JSONDecodeError, UnicodeDecodeError):
                continue
            with self.state:
                if "id" in message and ("result" in message or "error" in message):
                    self.responses[message["id"]] = message
                elif "method" in message:
                    self.notifications.append(message)
                    if "id" in message:
                        self._answer(message)
                self.state.notify_all()

    def _answer(self, request):
        if request["method"] == "workspace/configuration":
            items = (request.get("params") or {}).get("items") or []
            result = [None] * max(1, len(items))
        else:
            result = None
        self._send({"jsonrpc": "2.0", "id": request["id"], "result": result})

    def _send(self, message):
        payload = json.dumps(message).encode()
        with self.write_lock:
            try:
                self.stdin.write(b"Content-Length: %d\r\n\r\n" % len(payload) + payload)
                self.stdin.flush()
            except (BrokenPipeError, ValueError, OSError):
                pass

    def notify(self, method, params):
        self._send({"jsonrpc": "2.0", "method": method, "params": params})

    def request(self, method, params, timeout):
        self.server.check()
        with self.state:
            request_id = self.next_id
            self.next_id += 1
        self._send(
            {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params}
        )
        deadline = time.monotonic() + timeout
        with self.state:
            while request_id not in self.responses:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not self.alive:
                    return None
                self.state.wait(min(1.0, remaining))
            return self.responses.pop(request_id)

    def count_published_diagnostics(self):
        with self.state:
            return sum(
                notification.get("method") == "textDocument/publishDiagnostics"
                for notification in self.notifications
            )

    def wait_diagnostics(self, versions, timeout, after=0):
        deadline = time.monotonic() + timeout
        with self.state:
            while True:
                pending = set(versions)
                for message in self.notifications[after:]:
                    if message.get("method") != "textDocument/publishDiagnostics":
                        continue
                    params = message.get("params", {})
                    uri = params.get("uri")
                    version = params.get("version")
                    if uri in pending and (version is None or version >= versions[uri]):
                        pending.remove(uri)
                if not pending:
                    return
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not self.alive:
                    raise RuntimeError(f"diagnostics timed out for {sorted(pending)}")
                self.state.wait(min(1.0, remaining))

    def shutdown(self):
        try:
            if self.proc.poll() is None:
                response = self.request("shutdown", None, timeout=15)
                if response is not None and "error" not in response:
                    self.notify("exit", None)
                    self.server.shutdown()
        finally:
            self.kill()

    def kill(self):
        self.server.kill()
        self.reader.join(timeout=5)


CAPABILITIES = {
    "general": {"positionEncodings": ["utf-16"]},
    "workspace": {
        "workspaceFolders": True,
        "configuration": True,
        "didChangeConfiguration": {"dynamicRegistration": True},
        "diagnostics": {"refreshSupport": True},
        "symbol": {"dynamicRegistration": True},
    },
    "textDocument": {
        "synchronization": {"dynamicRegistration": True, "didSave": True},
        "publishDiagnostics": {"relatedInformation": True, "versionSupport": True},
        "diagnostic": {"dynamicRegistration": True, "relatedDocumentSupport": True},
        "hover": {"contentFormat": ["markdown", "plaintext"]},
        "definition": {"dynamicRegistration": True},
        "documentSymbol": {"hierarchicalDocumentSymbolSupport": True},
    },
}


def require_response(response, method, require_result=False):
    if response is None:
        raise RuntimeError(f"{method} timed out or the server exited")
    if "error" in response:
        raise RuntimeError(f"{method} failed: {response['error']}")
    if require_result and not response.get("result"):
        raise RuntimeError(f"{method} returned no result")
    return response


def wait_until_quiet(client, sampler, quiet_seconds, timeout, phase, not_before):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if sampler.error is not None:
            raise RuntimeError("process sampling failed") from sampler.error
        if client.proc.poll() is not None:
            raise RuntimeError(
                f"server exited during {phase} (rc={client.proc.returncode})"
            )
        if not client.alive:
            raise RuntimeError(f"language server disconnected during {phase}")
        client.server.check()
        quiet_since = sampler.quiet_since(quiet_seconds, not_before)
        if quiet_since is not None:
            return sampler.started_at + quiet_since
        time.sleep(sampler.interval)
    raise RuntimeError(f"server did not become quiet during {phase} within {timeout}s")


def utf16_length(text):
    return len(text.encode("utf-16-le")) // 2


def position_for_offset(text, offset):
    line = text.count("\n", 0, offset)
    line_start = text.rfind("\n", 0, offset) + 1
    return {"line": line, "character": utf16_length(text[line_start:offset])}


def prepare_documents(files):
    documents = []
    target = None
    names = ["arity_lsp_left", "arity_lsp_rite"]
    for index, path in enumerate(files):
        # Preserve CRLF and reject invalid UTF-8 rather than measuring a repaired file.
        text = path.read_bytes().decode("utf-8")
        if index == 0:
            if any(name in text for name in names):
                raise ValueError("benchmark binding collides with a corpus symbol")
            text += "\n\n# LSP benchmark bindings (buffer only).\n"
            definitions = []
            for name in names:
                definitions.append(position_for_offset(text, len(text)))
                text += f"{name} <- function(value) value + 1L\n"
            use_offset = len(text)
            use = position_for_offset(text, use_offset)
            text += f"{names[0]}(1L)\n"
            hover = position_for_offset(text, len(text))
            text += "mean(1:3)\n"
            target = {
                "uri": path.as_uri(),
                "names": names,
                "hover": hover,
                "definitions": definitions,
                "use": use,
                "use_offset": use_offset,
                "project_reference": (
                    position_for_offset(text, text.index("pivot_wider <- function") + 1)
                    if path.name == "pivot-wide.R" and "pivot_wider <- function" in text
                    else None
                ),
            }
        documents.append({"path": str(path), "uri": path.as_uri(), "text": text})
    if target is None:
        raise ValueError("at least one document is required")
    return documents, target


def pull_diagnostics(client, uris, timeout):
    for uri in uris:
        require_response(
            client.request(
                "textDocument/diagnostic",
                {"textDocument": {"uri": uri}},
                timeout=timeout,
            ),
            "textDocument/diagnostic",
        )


def await_diagnostics(client, key, pull, versions, timeout, after=0):
    if pull:
        pull_diagnostics(client, versions, timeout)
    elif key != "ark":
        # Ark suppresses unchanged sets, including initially empty diagnostics.
        # Its readiness uses successful requests and CPU settling instead.
        client.wait_diagnostics(versions, timeout, after=after)


def await_documents(client, key, pull, versions, timeout, after=0):
    await_diagnostics(client, key, pull, versions, timeout, after)
    for uri in versions:
        require_response(
            client.request(
                "textDocument/documentSymbol",
                {"textDocument": {"uri": uri}},
                timeout=timeout,
            ),
            "textDocument/documentSymbol",
        )


def result_summary(method, result):
    """Count returned work so an empty response is visible in comparisons."""
    if result in (None, [], {}):
        return 0, None
    if method == "textDocument/documentSymbol":

        def count(symbol):
            return 1 + sum(count(child) for child in symbol.get("children", []))

        return sum(count(symbol) for symbol in result), None
    if method in ("textDocument/definition", "textDocument/references"):
        locations = result if isinstance(result, list) else [result]
        uris = {
            location.get("uri") or location.get("targetUri") for location in locations
        }
        return len(locations), len(uris - {None})
    if method == "textDocument/rename":
        changes = result.get("changes") or {}
        count = sum(len(edits) for edits in changes.values())
        uris = set(changes)
        for change in result.get("documentChanges") or []:
            if document := change.get("textDocument"):
                count += len(change.get("edits", []))
                uris.add(document["uri"])
        return count, len(uris)
    if method == "textDocument/completion":
        return len(result["items"] if isinstance(result, dict) else result), None
    if method == "textDocument/signatureHelp":
        return len(result["signatures"]), None
    if method in ("workspace/symbol", "textDocument/foldingRange"):
        return len(result), None
    return 1, None


def request_record(key, label, method, targets):
    return {
        "key": key,
        "label": label,
        "method": method,
        "targets": targets,
        "empty_results": 0,
        "_latencies_ms": [],
        "_result_counts": [],
        "_result_files": [],
        "_payload_bytes": [],
    }


def record_response(record, response, elapsed_ms):
    result = require_response(response, record["method"]).get("result")
    count, files = result_summary(record["method"], result)
    record["_latencies_ms"].append(elapsed_ms)
    record["_result_counts"].append(count)
    record["empty_results"] += count == 0
    if files is not None:
        record["_result_files"].append(files)
    record["_payload_bytes"].append(
        len(json.dumps(result, separators=(",", ":"), ensure_ascii=False).encode())
    )


def finalize_request_record(record):
    latencies = record["_latencies_ms"]
    record["samples"] = len(latencies)
    record["median_ms"] = round(statistics.median(latencies), 3)
    record["p95_ms"] = round(sorted(latencies)[math.ceil(len(latencies) * 0.95) - 1], 3)
    for field in ("result_counts", "result_files", "payload_bytes"):
        values = record[f"_{field}"]
        if values:
            prefix = "result_count" if field == "result_counts" else field
            record[f"{prefix}_min"] = min(values)
            record[f"{prefix}_median"] = statistics.median(values)
            record[f"{prefix}_max"] = max(values)
    return record


def benchmark_requests(
    client, key, label, method, params, runs, warmups, timeout, verify=None
):
    """Measure serial round trips, excluding warmups and result summaries."""
    for _ in range(warmups):
        for target in params:
            response = require_response(
                client.request(method, target, timeout=timeout), method
            )
            if verify is not None:
                verify(response)
    record = request_record(key, label, method, len(params))
    for _ in range(runs):
        for target in params:
            started = time.perf_counter_ns()
            response = client.request(method, target, timeout=timeout)
            elapsed_ms = (time.perf_counter_ns() - started) / 1_000_000
            if verify is not None:
                verify(require_response(response, method))
            record_response(record, response, elapsed_ms)
    return finalize_request_record(record)


NEW_REQUEST_CAPABILITIES = {
    "completion": "completionProvider",
    "signature_help": "signatureHelpProvider",
    "workspace_symbol": "workspaceSymbolProvider",
    "folding_range": "foldingRangeProvider",
    "project_references": "referencesProvider",
}
REQUEST_KEYS = (
    "document_symbol",
    "hover",
    "definition",
    "references",
    "rename",
    *NEW_REQUEST_CAPABILITIES,
)


def shared_requests(uris, target):
    navigation = {
        "textDocument": {"uri": target["uri"]},
        "position": {**target["use"], "character": target["use"]["character"] + 1},
    }
    requests = [
        (
            "document_symbol",
            "Document symbols",
            "textDocument/documentSymbol",
            [{"textDocument": {"uri": uri}} for uri in uris[:3]],
        ),
        (
            "hover",
            "Hover",
            "textDocument/hover",
            [{"textDocument": {"uri": target["uri"]}, "position": target["hover"]}],
        ),
        ("definition", "Go to definition", "textDocument/definition", [navigation]),
        (
            "references",
            "Find references",
            "textDocument/references",
            [{**navigation, "context": {"includeDeclaration": True}}],
        ),
        (
            "rename",
            "Rename",
            "textDocument/rename",
            [{**navigation, "newName": "arity_lsp_renamed"}],
        ),
    ]

    document = navigation["textDocument"]
    requests.extend(
        [
            (
                "completion",
                "Completion",
                "textDocument/completion",
                [
                    {
                        **navigation,
                        "position": {
                            **target["use"],
                            "character": target["use"]["character"] + len("arity_lsp_"),
                        },
                        "context": {"triggerKind": 1},
                    }
                ],
            ),
            (
                "signature_help",
                "Signature help",
                "textDocument/signatureHelp",
                [
                    {
                        "textDocument": document,
                        "position": {
                            **target["hover"],
                            "character": target["hover"]["character"] + len("mean("),
                        },
                    }
                ],
            ),
            (
                "workspace_symbol",
                "Workspace symbols",
                "workspace/symbol",
                [{"query": "pivot_wider"}],
            ),
            (
                "folding_range",
                "Folding ranges",
                "textDocument/foldingRange",
                [{"textDocument": document}],
            ),
        ]
    )
    if target.get("project_reference") is not None:
        requests.append(
            (
                "project_references",
                "Project references",
                "textDocument/references",
                [
                    {
                        "textDocument": document,
                        "position": target["project_reference"],
                        "context": {"includeDeclaration": True},
                    }
                ],
            )
        )
    return requests


def request_supported(client, capabilities, key, method):
    provider = NEW_REQUEST_CAPABILITIES.get(key)
    if provider is None:
        return True
    advertised = capabilities.get(provider)
    if advertised is True or isinstance(advertised, dict):
        return True
    with client.state:
        return any(
            registration["method"] == method
            for message in client.notifications
            if message.get("method") == "client/registerCapability"
            for registration in message["params"]["registrations"]
        )


def benchmark_selected_requests(client, capabilities, requests, runs, warmups, timeout):
    records = []
    for key, label, method, params in requests:
        if not request_supported(client, capabilities, key, method):
            print(f"    {label}: unsupported", flush=True)
            continue
        records.append(
            benchmark_requests(
                client, key, label, method, params, runs, warmups, timeout
            )
        )
    return records


def churn_definitions(client, target, edits, timeout, text="", sync_kind=2):
    record = request_record(
        "edit_definition", "Edit to definition", "textDocument/definition", 1
    )
    record["stale_responses"] = 0
    start = target["use"]
    for edit in range(1, edits + 1):
        selected = edit % 2
        name = target["names"][selected]
        if sync_kind == 1:
            offset = target["use_offset"]
            text = text[:offset] + name + text[offset + len(name) :]
            changes = [{"text": text}]
        else:
            changes = [
                {
                    "range": {
                        "start": start,
                        "end": {
                            "line": start["line"],
                            "character": start["character"] + utf16_length(name),
                        },
                    },
                    "text": name,
                }
            ]
        started = time.perf_counter_ns()
        deadline = time.monotonic() + timeout
        client.notify(
            "textDocument/didChange",
            {
                "textDocument": {"uri": target["uri"], "version": edit + 1},
                "contentChanges": changes,
            },
        )
        while True:
            response = client.request(
                "textDocument/definition",
                {
                    "textDocument": {"uri": target["uri"]},
                    "position": {**start, "character": start["character"] + 1},
                },
                timeout=max(0, deadline - time.monotonic()),
            )
            result = require_response(response, "textDocument/definition").get("result")
            locations = (
                result if isinstance(result, list) else [result] if result else []
            )
            location = locations[0] if len(locations) == 1 else {}
            uri = location.get("uri") or location.get("targetUri")
            span = location.get("range") or location.get("targetSelectionRange") or {}
            # Some servers reply from a stale parse during their edit debounce.
            # Count that work and include it in time to the first correct answer.
            if (
                uri == target["uri"]
                and span.get("start") == target["definitions"][selected]
            ):
                break
            record["stale_responses"] += 1
            if time.monotonic() >= deadline:
                raise RuntimeError(
                    f"stale or incorrect definition after edit {edit}: {result}"
                )
            time.sleep(0.01)
        elapsed_ms = (time.perf_counter_ns() - started) / 1_000_000
        record_response(record, response, elapsed_ms)
    return finalize_request_record(record)


def isolated_environment(directory):
    env = os.environ.copy()
    config_home = Path(directory) / "config"
    cache_home = Path(directory) / "cache"
    config_home.mkdir()
    cache_home.mkdir()
    env["XDG_CONFIG_HOME"] = str(config_home)
    env["XDG_CACHE_HOME"] = str(cache_home)
    env["NO_COLOR"] = "1"
    env.pop("ARITY_REMOTE_URL", None)
    return env


def initialize(client, project, timeout):
    return require_response(
        client.request(
            "initialize",
            {
                "processId": os.getpid(),
                "clientInfo": {"name": "arity-lsp-bench", "version": "1"},
                "rootUri": project.as_uri(),
                "rootPath": str(project),
                "capabilities": CAPABILITIES,
                "workspaceFolders": [{"uri": project.as_uri(), "name": project.name}],
                "initializationOptions": {},
                "trace": "off",
            },
            timeout=timeout,
        ),
        "initialize",
        require_result=True,
    )


def open_documents(client, documents):
    for document in documents:
        client.notify(
            "textDocument/didOpen",
            {
                "textDocument": {
                    "uri": document["uri"],
                    "languageId": "r",
                    "version": 1,
                    "text": document["text"],
                }
            },
        )


def run_session(
    spec,
    run_number,
    project,
    files,
    edits,
    settle_timeout,
    quiet_seconds,
    stderr_dir,
    latency_runs,
    latency_warmups,
    ark_env=None,
    warm_only=False,
    selected=None,
    idle_cpu_percent=IDLE_CPU_PERCENT,
):
    key, command = spec
    print(f"==> {key} (run {run_number})", flush=True)
    stderr_path = Path(stderr_dir) / f"{key}-run-{run_number}.stderr.log"
    client = None
    server = None
    sampler = None
    with tempfile.TemporaryDirectory(prefix=f"arity-lsp-{key}-") as state_dir:
        try:
            env = isolated_environment(state_dir)
            if key == "ark":
                env.update(ark_env or {})
                env["RUST_LOG"] = "warn"
            started_at = time.monotonic()
            if key == "ark":
                server = ArkServer(
                    command, str(project), env, str(stderr_path), state_dir
                )
            else:
                server = StdioServer(command, str(project), env, str(stderr_path))
            sampler = Sampler(server.proc.pid, idle_cpu_percent=idle_cpu_percent)
            sampler.start()
            client = Client(server, timeout=settle_timeout)

            initialized = initialize(client, project, settle_timeout)
            init_seconds = round(time.monotonic() - started_at, 6)
            capabilities = (initialized.get("result") or {}).get("capabilities", {})
            pull = bool(capabilities.get("diagnosticProvider"))
            sync = capabilities.get("textDocumentSync", 0)
            sync_kind = sync.get("change", 0) if isinstance(sync, dict) else sync
            if sync_kind not in (1, 2):
                raise RuntimeError(f"unsupported document synchronization: {sync}")
            client.notify("initialized", {})

            baseline_ready = wait_until_quiet(
                client,
                sampler,
                quiet_seconds,
                settle_timeout,
                "initialization",
                time.monotonic() - sampler.started_at,
            )
            if not warm_only:
                workspace_ready_seconds = round(baseline_ready - started_at, 6)
                milestones = {"baseline": sampler.milestone()}
                baseline_seconds = round(time.monotonic() - started_at, 2)
                print(
                    f"    baseline {milestones['baseline']['rss_mb']} MiB RSS",
                    flush=True,
                )

            documents, edit_target = prepare_documents(files)
            uris = [document["uri"] for document in documents]
            documents_started_at = time.monotonic()
            open_documents(client, documents)

            await_documents(client, key, pull, dict.fromkeys(uris, 1), settle_timeout)
            documents_ready = wait_until_quiet(
                client,
                sampler,
                quiet_seconds,
                settle_timeout,
                "files-opened settle",
                time.monotonic() - sampler.started_at,
            )
            if not warm_only:
                documents_ready_seconds = round(
                    documents_ready - documents_started_at, 6
                )
                milestones["settled"] = sampler.milestone()
                settled_seconds = round(time.monotonic() - started_at, 2)
                print(
                    f"    settled  {milestones['settled']['rss_mb']} MiB RSS",
                    flush=True,
                )

            requests = select_requests(uris, edit_target, selected)
            if warm_only:
                sampler.stop_flag.set()
                sampler.join()
            request_latencies = benchmark_selected_requests(
                client,
                capabilities,
                requests,
                latency_runs,
                latency_warmups,
                settle_timeout,
            )
            if warm_only:
                client.shutdown()
                client = None
                server = None
                return {"request_latencies": request_latencies}

            with client.state:
                before_edits = len(client.notifications)
            edit_started_at = time.monotonic()
            request_latencies.append(
                churn_definitions(
                    client,
                    edit_target,
                    edits,
                    timeout=settle_timeout,
                    text=documents[0]["text"],
                    sync_kind=sync_kind,
                )
            )
            edit_work_seconds = round(time.monotonic() - edit_started_at, 6)
            await_documents(
                client,
                key,
                pull,
                {uris[0]: edits + 1},
                settle_timeout,
                after=before_edits,
            )
            wait_until_quiet(
                client,
                sampler,
                quiet_seconds,
                settle_timeout,
                "post-edit settle",
                time.monotonic() - sampler.started_at,
            )
            milestones["edited"] = sampler.milestone()
            edit_seconds = round(time.monotonic() - edit_started_at, 2)
            total_seconds = round(time.monotonic() - started_at, 2)

            sampler.stop_flag.set()
            sampler.join(timeout=2)
            milestones["peak"] = sampler.peak()
            result = {
                "run": run_number,
                "transport": server.transport,
                "readiness": "requests-and-cpu"
                if key == "ark" and not pull
                else "diagnostics-requests-and-cpu",
                "milestones": milestones,
                "init_seconds": init_seconds,
                "workspace_ready_seconds": workspace_ready_seconds,
                "documents_ready_seconds": documents_ready_seconds,
                "edit_work_seconds": edit_work_seconds,
                "baseline_seconds": baseline_seconds,
                "settled_seconds": settled_seconds,
                "edit_seconds": edit_seconds,
                "total_seconds": total_seconds,
                "diagnostic_mode": "pull" if pull else "push",
                "text_sync": "full" if sync_kind == 1 else "incremental",
                "diagnostics_published": client.count_published_diagnostics(),
                "diagnostic_requests": len(uris) + 1 if pull else 0,
                "definition_requests": edits + request_latencies[-1]["stale_responses"],
                "samples": len(sampler.samples),
                "request_latencies": request_latencies,
            }
            for record in request_latencies:
                print(
                    f"    {record['label']}: {record['median_ms']:.3f} ms median, "
                    f"{record['p95_ms']:.3f} ms p95 ({record['empty_results']} empty)",
                    flush=True,
                )
            print(
                f"    edited   {milestones['edited']['rss_mb']} MiB RSS"
                f"  (peak {milestones['peak']['rss_mb']} MiB, {total_seconds}s)",
                flush=True,
            )
            client.shutdown()
            client = None
            server = None
            return result
        finally:
            if sampler is not None and sampler.is_alive():
                sampler.stop_flag.set()
                sampler.join(timeout=2)
            if client is not None:
                client.kill()
            elif server is not None:
                server.kill()


# --- aggregation and output ------------------------------------------------


def rounded_median(values, digits):
    return round(statistics.median(values), digits)


def public_record(value):
    """Keep per-run summaries while omitting internal raw sample arrays."""
    if isinstance(value, dict):
        return {
            key: public_record(item)
            for key, item in value.items()
            if not key.startswith("_")
        }
    if isinstance(value, list):
        return [public_record(item) for item in value]
    return value


def aggregate_latencies(runs):
    records = []
    by_run = [
        {record["key"]: record for record in run["request_latencies"]} for run in runs
    ]
    if any(records.keys() != by_run[0].keys() for records in by_run[1:]):
        raise RuntimeError("supported benchmark requests changed between sessions")
    for first in by_run[0].values():
        combined = request_record(
            first["key"], first["label"], first["method"], first["targets"]
        )
        for by_key in by_run:
            record = by_key[first["key"]]
            combined["empty_results"] += record["empty_results"]
            combined["stale_responses"] = combined.get(
                "stale_responses", 0
            ) + record.get("stale_responses", 0)
            for field in (
                "_latencies_ms",
                "_result_counts",
                "_result_files",
                "_payload_bytes",
            ):
                combined[field].extend(record[field])
        records.append(public_record(finalize_request_record(combined)))
    return records


def aggregate_runs(runs):
    milestones = {}
    for milestone in MILESTONES:
        milestones[milestone] = {
            "rss_mb": rounded_median(
                [run["milestones"][milestone]["rss_mb"] for run in runs], 1
            ),
            "pss_mb": rounded_median(
                [run["milestones"][milestone]["pss_mb"] for run in runs], 1
            ),
            "processes": int(
                statistics.median(
                    [run["milestones"][milestone]["processes"] for run in runs]
                )
            ),
        }
    timing_keys = (
        "init_seconds",
        "workspace_ready_seconds",
        "documents_ready_seconds",
        "edit_work_seconds",
        "baseline_seconds",
        "settled_seconds",
        "edit_seconds",
        "total_seconds",
    )
    return {
        "milestones": milestones,
        "timings": {
            key: rounded_median([run[key] for run in runs], 6) for key in timing_keys
        },
        "request_latencies": aggregate_latencies(runs),
        "samples": int(statistics.median([run["samples"] for run in runs])),
    }


def host_metadata():
    cpu = "unknown"
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                cpu = line.split(":", 1)[1].strip()
                break
    except OSError:
        pass
    memory_gb = 0
    try:
        for line in Path("/proc/meminfo").read_text().splitlines():
            if line.startswith("MemTotal:"):
                memory_gb = int(line.split()[1]) // 1024 // 1024
                break
    except OSError:
        pass
    return {
        "os": platform.system(),
        "arch": platform.machine(),
        "cpu": cpu,
        "memory_gb": memory_gb,
    }


def corpus_checkout(cache):
    project = cache / "tidyr"
    fresh = not project.exists()
    if fresh:
        cache.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            [
                "git",
                "clone",
                "--no-checkout",
                "--filter=blob:none",
                CORPUS_REPO,
                str(project),
            ],
            check=True,
        )

    def git(*args):
        return subprocess.check_output(
            ["git", "-C", str(project), *args], text=True
        ).strip()

    if git("remote", "get-url", "origin") != CORPUS_REPO:
        raise ValueError(f"unexpected corpus origin: {project}")
    # Check before checkout so a benchmark never overwrites local work.
    if fresh or git("rev-parse", "--verify", "HEAD") != CORPUS_REVISION:
        if not fresh and git("status", "--porcelain", "--untracked-files=all"):
            raise ValueError(f"dirty corpus checkout: {project}")
        subprocess.run(
            [
                "git",
                "-C",
                str(project),
                "fetch",
                "--depth=1",
                "origin",
                CORPUS_REVISION,
            ],
            check=True,
        )
        subprocess.run(
            ["git", "-C", str(project), "checkout", "--detach", CORPUS_REVISION],
            check=True,
        )
    if git("status", "--porcelain", "--untracked-files=all"):
        raise ValueError(f"dirty corpus checkout: {project}")
    return project


def write_artifact(output, payload):
    def update(artifact):
        artifact["lsp"] = payload

    update_artifact(output, update)


def select_requests(uris, target, selected):
    requests = shared_requests(uris, target)
    if selected is None:
        return requests
    missing = set(selected) - {request[0] for request in requests}
    if missing:
        raise ValueError("project_references requires opening R/pivot-wide.R")
    return [request for request in requests if request[0] in selected]


def compare_with_ark(args, project, arity, ark_spec, versions, runtime):
    file = Path(args.file or "R/pivot-wide.R")
    path = project / file
    if (
        file.is_absolute()
        or not path.is_file()
        or not path.resolve().is_relative_to(project)
        or path.suffix.lower() != ".r"
    ):
        raise ValueError("--file must be an R file relative to the corpus checkout")
    path = path.resolve()
    documents, target = prepare_documents([path])
    requests = select_requests([documents[0]["uri"]], target, args.request)
    stderr_dir = args.stderr_dir.resolve() / "compare-ark"
    stderr_dir.mkdir(parents=True, exist_ok=True)
    specs = [("arity", [str(arity), "--no-config", "lsp"]), ark_spec]
    if args.cpu is not None:
        os.sched_setaffinity(0, {args.cpu})
    print(f"==> {path.relative_to(project)} at {CORPUS_REVISION}", flush=True)
    for key, _ in specs:
        print(f"    {key}: {versions[key]}", flush=True)
    affinity = f"CPU {args.cpu}" if args.cpu is not None else "unpinned"
    print(
        f"    {args.runs} session pairs, {args.latency_warmups} warmups, "
        f"{args.latency_runs} timed rounds, {args.quiet_seconds:g}s quiet window, {affinity}",
        flush=True,
    )
    runs = {key: [] for key, _ in specs}
    for repetition in range(args.runs):
        order = specs if repetition % 2 == 0 else reversed(specs)
        for spec in order:
            runs[spec[0]].append(
                run_session(
                    spec,
                    repetition + 1,
                    project,
                    [path],
                    0,
                    args.settle_timeout,
                    args.quiet_seconds,
                    stderr_dir,
                    args.latency_runs,
                    args.latency_warmups,
                    ark_env=runtime["env"],
                    warm_only=True,
                    selected=args.request,
                    idle_cpu_percent=args.idle_cpu_percent,
                )
            )
    summaries = {
        key: {record["key"]: record for record in aggregate_latencies(sessions)}
        for key, sessions in runs.items()
    }
    for key, label, _, _ in requests:
        print(f"\n{label}", flush=True)
        arity_result, ark_result = (summaries[server].get(key) for server, _ in specs)
        for (server, _), result in zip(specs, (arity_result, ark_result)):
            if result is None:
                print(f"    {server}: unsupported")
                continue
            files = (
                f", files {result['result_files_min']}–{result['result_files_max']}"
                if "result_files_min" in result
                else ""
            )
            print(
                f"    {server}: {result['median_ms']:.3f} ms median, "
                f"{result['p95_ms']:.3f} ms p95, "
                f"{result['samples']} samples ({result['empty_results']} empty), "
                f"items {result['result_count_min']}–{result['result_count_max']}, "
                f"bytes {result['payload_bytes_min']}–{result['payload_bytes_max']}{files}"
            )
        if (
            arity_result
            and ark_result
            and arity_result["median_ms"]
            and not (arity_result["empty_results"] or ark_result["empty_results"])
        ):
            print(
                f"    Ark / Arity median: {ark_result['median_ms'] / arity_result['median_ms']:.2f}×"
            )


def compare_arities(args):
    project = corpus_checkout(args.cache.resolve())
    file = Path(args.file)
    if (
        file.is_absolute()
        or file.suffix.lower() != ".r"
        or ".." in file.parts
        or not (project / file).is_file()
    ):
        raise ValueError("--file must be an R file relative to the corpus checkout")
    documents, target = prepare_documents([project / file])
    uri = target["uri"]
    [(key, label, method, params)] = select_requests([uri], target, args.request)
    stderr_dir = args.stderr_dir.resolve() / "ab"
    stderr_dir.mkdir(parents=True, exist_ok=True)
    binaries = {"baseline": args.arity.resolve(), "candidate": args.candidate.resolve()}
    for binary in binaries.values():
        if not binary.is_file() or not os.access(binary, os.X_OK):
            raise ValueError(f"expected an executable Arity binary: {binary}")

    os.sched_setaffinity(0, {args.cpu})
    print(f"==> {label} on {file} at {CORPUS_REVISION} (CPU {args.cpu})", flush=True)
    for name, binary in binaries.items():
        print(f"    {name}: {binary}", flush=True)
    print(
        f"    {args.runs} session pairs, {args.latency_warmups} warmups and "
        f"{args.latency_runs} timed requests per session",
        flush=True,
    )
    results = {name: [] for name in binaries}
    expected = None
    timeout = args.settle_timeout
    for run in range(1, args.runs + 1):
        for name, binary in binaries.items():
            stderr_path = stderr_dir / f"{name}-{run}.stderr.log"
            sample = 0

            def verify(response, name=name, run=run):
                nonlocal expected, sample
                sample += 1
                # Compare the complete result, ignoring JSON-RPC IDs and object key order.
                payload = json.dumps(response["result"], sort_keys=True).encode()
                if expected is None:
                    expected = payload
                if payload != expected:
                    raise RuntimeError(
                        f"{method} response mismatch in {name} session {run}, "
                        f"request {sample}: expected SHA-256 "
                        f"{hashlib.sha256(expected).hexdigest()}, got "
                        f"{hashlib.sha256(payload).hexdigest()}"
                    )

            with tempfile.TemporaryDirectory(prefix=f"arity-lsp-{name}-") as state_dir:
                server = StdioServer(
                    [str(binary), "--no-config", "lsp"],
                    str(project),
                    isolated_environment(state_dir),
                    str(stderr_path),
                )
                client = None
                sampler = Sampler(
                    server.proc.pid, idle_cpu_percent=args.idle_cpu_percent
                )
                sampler.start()
                try:
                    client = Client(server, timeout)
                    initialized = initialize(client, project, timeout)
                    pull = bool(
                        initialized["result"]["capabilities"].get("diagnosticProvider")
                    )
                    client.notify("initialized", {})
                    open_documents(client, documents)
                    await_diagnostics(client, "arity", pull, {uri: 1}, timeout)
                    wait_until_quiet(
                        client,
                        sampler,
                        args.quiet_seconds,
                        timeout,
                        "files-opened settle",
                        time.monotonic() - sampler.started_at,
                    )
                    sampler.stop_flag.set()
                    sampler.join()
                    record = benchmark_requests(
                        client,
                        key,
                        label,
                        method,
                        params,
                        args.latency_runs,
                        args.latency_warmups,
                        timeout,
                        verify=verify,
                    )
                finally:
                    sampler.stop_flag.set()
                    sampler.join()
                    if client is None:
                        server.kill()
                    else:
                        client.shutdown()
            latencies = record["_latencies_ms"]
            results[name].extend(latencies)
            print(
                f"    {name} {run}: {statistics.median(latencies):.3f} ms median, "
                f"{min(latencies):.3f} ms min ({record['empty_results']} empty)",
                flush=True,
            )

    print(f"    All responses matched (SHA-256 {hashlib.sha256(expected).hexdigest()})")
    print(f"    {len(results['baseline'])} timed requests per binary")
    for label, stat in (("median", statistics.median), ("min", min)):
        baseline = stat(results["baseline"])
        candidate = stat(results["candidate"])
        print(
            f"    {label}: {baseline:.3f} ms → {candidate:.3f} ms "
            f"({(candidate / baseline - 1):+.1%})"
        )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, help="output artifact for the full suite")
    parser.add_argument(
        "--arity", type=Path, help="use an existing release binary (the A/B baseline)"
    )
    ab = parser.add_argument_group("Focused comparisons")
    ab.add_argument(
        "--compare-ark",
        action="store_true",
        help="compare warm requests in Arity and Ark",
    )
    ab.add_argument(
        "--candidate", type=Path, help="compare against the binary in --arity"
    )
    ab.add_argument(
        "--request",
        choices=REQUEST_KEYS,
        action="append",
        help="select warm requests for --compare-ark or one request for --candidate",
    )
    ab.add_argument("--file", help="open only this corpus-relative R file")
    ab.add_argument(
        "--cpu", type=int, help="pin the client and both servers to this Linux CPU"
    )
    parser.add_argument("--rscript", default="Rscript")
    ark_group = parser.add_mutually_exclusive_group()
    ark_group.add_argument(
        "--ark", help="Ark R kernel executable (default: discover ark on PATH)"
    )
    ark_group.add_argument(
        "--no-ark", action="store_true", help="omit Ark even when installed"
    )
    parser.add_argument("--cache", type=Path, default=ROOT / "target/bench-lsp/corpus")
    parser.add_argument("--open-files", type=int, default=5)
    parser.add_argument(
        "--runs",
        type=int,
        help="sessions per server (3 by default, 2 with --compare-ark)",
    )
    parser.add_argument("--edits", type=int, default=1000)
    parser.add_argument("--latency-runs", type=int, default=20)
    parser.add_argument("--latency-warmups", type=int, default=2)
    parser.add_argument("--settle-timeout", type=float, default=120)
    parser.add_argument("--quiet-seconds", type=float, default=5)
    parser.add_argument(
        "--idle-cpu-percent",
        type=float,
        default=IDLE_CPU_PERCENT,
        help="CPU use below this percentage of one core counts as quiet (default: 5)",
    )
    parser.add_argument(
        "--stderr-dir", type=Path, default=ROOT / "target/bench-lsp/logs"
    )
    args = parser.parse_args()
    if args.runs is None:
        args.runs = 2 if args.compare_ark else 3
    if args.compare_ark and (args.candidate or args.no_ark or args.out):
        parser.error(
            "--compare-ark cannot be combined with --candidate, --no-ark, or --out"
        )
    if platform.system() != "Linux" or not Path("/proc/self/smaps_rollup").is_file():
        parser.error("the memory benchmark requires Linux with /proc/smaps_rollup")
    if args.cpu is not None and args.cpu not in os.sched_getaffinity(0):
        parser.error(f"CPU {args.cpu} is outside the current affinity mask")
    if args.runs < 1:
        parser.error("--runs must be positive")
    if args.latency_runs < 1 or args.latency_warmups < 0:
        parser.error(
            "--latency-runs must be positive and --latency-warmups nonnegative"
        )
    if not 0 < args.idle_cpu_percent <= 100:
        parser.error("--idle-cpu-percent must be greater than 0 and at most 100")
    if (
        args.quiet_seconds <= SAMPLE_INTERVAL_SECONDS * 2
        or args.settle_timeout <= args.quiet_seconds
    ):
        parser.error(
            "--quiet-seconds must exceed two sample intervals and be below --settle-timeout"
        )

    if not args.compare_ark and any(
        value is not None
        for value in (args.candidate, args.request, args.file, args.cpu)
    ):
        if any(
            value is None
            for value in (args.arity, args.candidate, args.request, args.file, args.cpu)
        ):
            parser.error(
                "A/B comparison requires --arity, --candidate, --request, --file, and --cpu"
            )
        if len(args.request) != 1:
            parser.error("A/B comparison requires exactly one --request")
        try:
            compare_arities(args)
        except (ValueError, RuntimeError, OSError, subprocess.SubprocessError) as error:
            parser.exit(1, f"A/B comparison failed: {error}\n")
        return

    if args.edits < 1 or args.open_files < 1:
        parser.error("--edits and --open-files must be positive")
    rscript = shutil.which(args.rscript)
    if rscript is None:
        parser.error(f"Rscript executable not found: {args.rscript}")
    args.rscript = str(Path(rscript).resolve())
    if not args.compare_ark:
        r_version = subprocess.check_output(
            [
                args.rscript,
                "--vanilla",
                "-e",
                'cat(paste0("languageserver ", packageVersion("languageserver"), "; R ", getRversion(), "; lintr ", packageVersion("lintr")))',
            ],
            text=True,
        ).strip()
    ark = None
    runtime = None
    ark_version = None
    if not args.no_ark:
        ark = shutil.which(args.ark or "ark")
        if (args.ark or args.compare_ark) and ark is None:
            parser.error(f"Ark executable not found: {args.ark or 'ark'}")
        if ark is not None:
            ark = str(Path(ark).resolve())
            try:
                ark_dependencies()
                ark_version = subprocess.check_output(
                    [ark, "--version"], text=True, stderr=subprocess.STDOUT, timeout=10
                ).strip()
                if not ark_version.startswith("Ark "):
                    parser.error(f"expected Posit's Ark R kernel, got: {ark_version}")
                runtime = r_runtime(args.rscript)
            except (RuntimeError, OSError, subprocess.SubprocessError) as error:
                parser.error(str(error))
        else:
            print(
                "==> Ark not found on PATH; comparing Arity and languageserver",
                flush=True,
            )
    if args.arity is None:
        subprocess.run(
            ["cargo", "build", "--release", "--bin", "arity"], cwd=ROOT, check=True
        )
    arity = (args.arity or ROOT / "target/release/arity").resolve()
    versions = {
        "arity": subprocess.check_output([str(arity), "--version"], text=True).strip(),
        **({} if args.compare_ark else {"languageserver": r_version}),
    }
    project = corpus_checkout(args.cache.resolve())
    if ark is not None:
        ark_spec = (
            "ark",
            [
                ark,
                "--connection_file",
                "{connection_file}",
                "--session-mode",
                "console",
                "--",
                "--vanilla",
                "--quiet",
            ],
        )
        versions["ark"] = f"{ark_version}; {runtime['version']}"
    if args.compare_ark:
        try:
            compare_with_ark(args, project, arity, ark_spec, versions, runtime)
        except (ValueError, RuntimeError, OSError, subprocess.SubprocessError) as error:
            parser.exit(1, f"Arity–Ark comparison failed: {error}\n")
        return
    tracked = subprocess.check_output(
        ["git", "-C", str(project), "ls-files", "-z", "R/"], text=True
    ).split("\0")
    files = sorted(
        (project / path for path in tracked if path.lower().endswith(".r")),
        key=lambda path: (-path.stat().st_size, str(path)),
    )[: args.open_files]
    if len(files) != args.open_files:
        parser.error("corpus has fewer R files than --open-files")
    stderr_dir = args.stderr_dir.resolve()
    stderr_dir.mkdir(parents=True, exist_ok=True)
    specs = [
        ("arity", [str(arity), "--no-config", "lsp"]),
        ("languageserver", [args.rscript, "--vanilla", "-e", "languageserver::run()"]),
    ]
    if ark is not None:
        specs.append(ark_spec)
    keys = [key for key, _ in specs]

    runs_by_server = {key: [] for key in keys}
    session_index = 0
    for repetition in range(args.runs):
        offset = repetition % len(specs)
        order = specs[offset:] + specs[:offset]
        for spec in order:
            session_index += 1
            key = spec[0]
            runs_by_server[key].append(
                run_session(
                    spec,
                    repetition + 1,
                    project,
                    files,
                    args.edits,
                    args.settle_timeout,
                    args.quiet_seconds,
                    stderr_dir,
                    args.latency_runs,
                    args.latency_warmups,
                    ark_env=runtime["env"] if runtime else None,
                    idle_cpu_percent=args.idle_cpu_percent,
                )
            )
            if session_index < args.runs * len(specs):
                time.sleep(2)

    servers = []
    for key, command in specs:
        label, doing = SERVER_META.get(key, (key, ""))
        runs = runs_by_server[key]
        servers.append(
            {
                "key": key,
                "label": label,
                "doing": doing,
                "version": versions.get(key, "unknown"),
                "command": [Path(command[0]).name, *command[1:]],
                "transport": runs[0]["transport"],
                "readiness": runs[0]["readiness"],
                **(
                    {
                        "r_runtime": {k: v for k, v in runtime.items() if k != "env"},
                        "source_fetching": "server-default",
                        "source_fetching_env": os.environ.get(
                            "OAK_SOURCE_FETCHING_ENABLED"
                        ),
                        "cache": "fresh XDG directories per session",
                    }
                    if key == "ark"
                    else {}
                ),
                "runs": public_record(runs),
                "aggregate": aggregate_runs(runs),
            }
        )

    documents, _ = prepare_documents(files)
    payload = {
        "schema_version": SCHEMA_VERSION,
        "meta": {
            "generated_at": datetime.now(timezone.utc).isoformat(),
            "host": host_metadata(),
            "runs": args.runs,
            "quiet_seconds": args.quiet_seconds,
            "idle_cpu_percent": args.idle_cpu_percent,
            "settle_timeout_seconds": args.settle_timeout,
            "edit_count": args.edits,
            "latency_runs": args.latency_runs,
            "latency_warmups": args.latency_warmups,
            "sample_interval_seconds": SAMPLE_INTERVAL_SECONDS,
            "edit_poll_seconds": 0.01,
        },
        "corpus": {
            "name": "tidyr v1.3.2",
            "repo": CORPUS_REPO,
            "revision": CORPUS_REVISION,
        },
        "session": {
            "project": project.name,
            "files": [str(path.relative_to(project)) for path in files],
            "file_count": len(files),
            "disk_bytes": sum(path.stat().st_size for path in files),
            "opened_bytes": sum(
                len(document["text"].encode()) for document in documents
            ),
            "edited_file": str(files[0].relative_to(project)),
        },
        "servers": servers,
    }
    output = args.out or ROOT / "benches/benchmark_results.json"
    write_artifact(output, payload)
    print(f"==> wrote {output}")


if __name__ == "__main__":
    main()
