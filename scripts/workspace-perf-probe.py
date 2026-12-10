#!/usr/bin/env python3
"""Measure a signed GPUI build against the anonymous library over its loopback API."""

import argparse
import json
import os
from pathlib import Path
import socket
import statistics
import subprocess
import tempfile
import time
import urllib.request

from importlib import import_module

fixture_tools = import_module("workspace-perf-fixture")
TRACKS = ("epic/001 匿名样本 Alpha", "epic/002 匿名样本 Beta")
INTERVAL = 3.0


def process_usage(pid):
    output = subprocess.check_output(
        ["/bin/ps", "-p", str(pid), "-o", "time=,rss="], text=True
    ).split()
    elapsed = 0.0
    for piece in output[0].split(":"):
        elapsed = elapsed * 60 + float(piece)
    return time.monotonic(), elapsed, int(output[1]) / 1024


def timed_cpu(pid, seconds):
    wall_start, cpu_start, rss_start = process_usage(pid)
    time.sleep(seconds)
    wall_end, cpu_end, rss_end = process_usage(pid)
    return {
        "cpuPercentOfOneCore": round((cpu_end - cpu_start) / (wall_end - wall_start) * 100, 2),
        "rssMiB": round((rss_end + rss_start) / 2, 1),
    }


def probe(bundle, fixture, results, index, tracing):
    binary = bundle.resolve() / "Contents/MacOS/tfy-bgm-gpui"
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]

    with tempfile.TemporaryDirectory(prefix=f"run{index}-", dir=results) as run:
        config = Path(run) / "config"
        fixture_tools.make_config(config, port)
        prefs = config / "prefs.json"
        prefs.write_text(json.dumps(json.loads(prefs.read_text()) | {"muted": True, "volume": 0.0}))
        env = dict(os.environ, TFY_BGM_DIR=str(fixture.resolve() / "library"), TFY_BGM_CONFIG_DIR=str(config))
        headers = {"X-TFY-Token": "anonymous-perf", "Content-Type": "application/json"}

        def call(route, params=None):
            request = urllib.request.Request(
                f"http://127.0.0.1:{port}/v1/{route}",
                data=None if params is None else json.dumps(params).encode(),
                headers=headers,
            )
            with urllib.request.urlopen(request, timeout=1) as response:
                return json.load(response)["data"]

        def wait(predicate, process):
            end = time.monotonic() + 20
            while time.monotonic() < end:
                if process.poll() is not None:
                    raise RuntimeError(f"App process exited early: {process.returncode}")
                try:
                    state = call("state")
                    if predicate(state):
                        return state
                except (OSError, KeyError):
                    pass
                time.sleep(0.015)
            raise RuntimeError("isolated API did not reach the expected state")

        with (results / f"run{index}-app.log").open("w") as log:
            start = time.monotonic()
            process = subprocess.Popen([str(binary)], cwd=results, env=env, stdout=log, stderr=log)
            try:
                wait(lambda state: state["ready"] and state["library"]["count"] == 1802, process)
                boot_ms = 1000 * (time.monotonic() - start)
                time.sleep(2)
                idle = timed_cpu(process.pid, INTERVAL)
                if tracing:
                    subprocess.run(
                        ["/usr/bin/sample", str(process.pid), "5", "1", "-file", str(results / "idle-sample.txt")],
                        stdout=log, stderr=log, check=True,
                    )
                start = time.monotonic()
                call("play", {"key": TRACKS[0], "queue": list(TRACKS)})
                wait(lambda state: state["playing"] and (state["track"] or {}).get("key") == TRACKS[0], process)
                play_ms = 1000 * (time.monotonic() - start)
                playing = timed_cpu(process.pid, INTERVAL)
                start = time.monotonic()
                call("next", {})
                wait(lambda state: state["playing"] and (state["track"] or {}).get("key") == TRACKS[1], process)
                next_ms = 1000 * (time.monotonic() - start)
                if tracing:
                    subprocess.run(
                        ["/usr/bin/sample", str(process.pid), "5", "1", "-file", str(results / "playing-sample.txt")],
                        stdout=log, stderr=log, check=True,
                    )
                call("pause", {})
                return {
                    "apiReadyMs": round(boot_ms, 1),
                    "playObservedMs": round(play_ms, 1),
                    "nextObservedMs": round(next_ms, 1),
                    "idle": idle,
                    "playingLibrary": playing,
                }
            finally:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=6)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait(timeout=3)


def write_report(results, runs):
    report = {
        "tracks": 1802,
        "samplingWindowSeconds": INTERVAL,
        "runs": runs,
        "medians": {
            **{key: statistics.median(run[key] for run in runs)
               for key in ("apiReadyMs", "playObservedMs", "nextObservedMs")},
            **{mode: {key: statistics.median(run[mode][key] for run in runs)
                      for key in ("cpuPercentOfOneCore", "rssMiB")}
               for mode in ("idle", "playingLibrary")},
        },
    }
    (results / "measurements.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report["medians"], ensure_ascii=False, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("fixture", type=Path)
    parser.add_argument("results", type=Path)
    parser.add_argument("--runs", type=int, default=3, help="runs per app")
    parser.add_argument("--sample", action="store_true")
    parser.add_argument("--compare-app", type=Path, help="run the second app in alternating AB/BA order")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    results = args.results.resolve()
    results.mkdir(parents=True, exist_ok=False)
    fixture_tools.make_library(args.fixture)

    bundles = {"baseline": args.app}
    if args.compare_app:
        bundles["candidate"] = args.compare_app
    bundle_results = {label: results / label if args.compare_app else results for label in bundles}
    for directory in bundle_results.values():
        directory.mkdir(exist_ok=True)

    runs = {label: [] for label in bundles}
    run_order = []
    for index in range(1, args.runs + 1):
        labels = list(bundles)
        if index % 2 == 0:
            labels.reverse()
        for label in labels:
            directory = bundle_results[label]
            entry = probe(bundles[label], args.fixture, directory, index, args.sample and index == args.runs)
            runs[label].append(entry)
            run_order.append(label)
            print(label, index, json.dumps(entry), flush=True)

    if args.compare_app:
        (results / "run-order.json").write_text(json.dumps(run_order, indent=2) + "\n")
    for label, entries in runs.items():
        if args.compare_app:
            print(label)
        write_report(bundle_results[label], entries)


if __name__ == "__main__":
    main()
