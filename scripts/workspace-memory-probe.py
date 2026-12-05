#!/usr/bin/env python3
"""Run isolated playback or subtitle memory profiles through the app API."""
import argparse
import csv
import hashlib
from importlib import import_module
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import statistics
import subprocess
import tempfile
import time
import urllib.request

fixture_tools = import_module("workspace-perf-fixture")
LONG_KEYS = [f"epic/Perf_Long_{index:02}" for index in range(1, 4)]
SHORT_KEY = "epic/001 匿名样本 Alpha"
SUBTITLE_KEY = "epic/合成语音"
TRACK_COUNT = 1805
TOKEN = "anonymous-perf"


class FootprintLimitReached(RuntimeError):
    """The dedicated test process group crossed the configured physical budget."""


def prepare_fixture(base, destination):
    if (destination / "manifest.json").is_file():
        return
    if json.loads((base / "manifest.json").read_text())["tracks"] != 1802:
        raise ValueError("expected the original 1,802-track anonymous fixture")
    destination.mkdir()
    shutil.copytree(base / "library", destination / "library", copy_function=os.link)
    long_tracks = []
    for key, rate, hz, duration in zip(LONG_KEYS, (48000, 48000, 48000), (217, 353, 619), (120, 150, 180)):
        path = destination / "library" / f"{key}.wav"
        subprocess.run([
            "ffmpeg", "-v", "error", "-nostdin", "-f", "lavfi", "-i",
            f"sine=frequency={hz}:sample_rate={rate}:duration={duration}",
            "-ac", "2", "-c:a", "pcm_s16le", str(path),
        ], check=True)
        with path.open("rb") as audio:
            long_tracks.append({"key": key, "seconds": duration, "sha256": hashlib.file_digest(audio, "sha256").hexdigest()})
    (destination / "manifest.json").write_text(json.dumps({"tracks": TRACK_COUNT, "longTracks": long_tracks}, indent=2) + "\n")


def call(port, route, params=None):
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/{route}",
        data=None if params is None else json.dumps(params).encode(),
        headers={"X-TFY-Token": TOKEN, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=2) as response:
        return json.load(response)["data"]


def wait(port, process, accepts, stage):
    end = time.monotonic() + 25
    while time.monotonic() < end:
        if process.poll() is not None:
            raise RuntimeError(f"app exited during {stage}: {process.returncode}")
        try:
            state = call(port, "state")
            if accepts(state):
                return
        except OSError:
            pass
        time.sleep(0.025)
    raise RuntimeError(f"timed out during {stage}")


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=6)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def run(bundle, fixture, output, sampler, cycles, cooldown, model=None):
    output.mkdir()
    with tempfile.TemporaryDirectory(prefix="tfy-mem-") as scratch:
        config = Path(scratch) / "config"
        run_session(bundle, fixture, output, sampler, cycles, cooldown, config, model)


def run_session(bundle, fixture, output, sampler, cycles, cooldown, config, model):
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    fixture_tools.make_config(config, port)
    prefs = config / "prefs.json"
    playback_prefs = json.loads(prefs.read_text()) | {"muted": True, "volume": 0.0}
    if model:
        playback_prefs["modelsDir"] = model["modelsDir"]
    prefs.write_text(json.dumps(playback_prefs))
    env = dict(os.environ, TFY_BGM_DIR=str(fixture / "library"), TFY_BGM_CONFIG_DIR=str(config))
    exe = bundle / "Contents/MacOS/tfy-bgm-gpui"
    with (
        (output / "app.log").open("w") as app_log,
        (output / "samples.tsv").open("w") as samples,
        (output / "samples.stderr").open("w") as errors,
        (output / "stages.jsonl").open("w", buffering=1) as stages,
    ):
        def mark(stage, **fields):
            stages.write(json.dumps({
                "uptimeNs": time.clock_gettime_ns(time.CLOCK_UPTIME_RAW), "stage": stage, **fields,
            }, ensure_ascii=False) + "\n")

        def playing(key):
            return lambda state: (
                state["playing"]
                and (state["track"] or {}).get("key") == key
                and state["duration"] > 0
                and state["position"] >= 0.05
            )

        mark("launch")
        app = subprocess.Popen(
            [str(exe)], env=env, cwd=output, stdout=app_log, stderr=app_log, start_new_session=True,
        )
        observer = None
        try:
            sample_seconds = (
                35 + (2 * cycles + 2) * model["taskTimeout"] + (2 * cycles + 3) * cooldown
                if model else 60 + cycles * (4 * 26 + cooldown)
            )
            observer = subprocess.Popen(
                [str(sampler), str(app.pid), "100", str(sample_seconds)], stdout=samples, stderr=errors,
            )
            track_count = 1803 if model else TRACK_COUNT
            wait(port, app, lambda state: state["ready"] and state["library"]["count"] == track_count, "library ready")
            mark("idle_begin")
            time.sleep(cooldown)
            mark("idle_end")
            if model:
                with (output / "samples.tsv").open() as sampled:
                    profile_subtitles(port, app, config, model, cycles, cooldown, mark, sampled)
            else:
                for index in range(1, cycles + 1):
                    mark("cycle_begin", cycle=index)
                    for number, key in enumerate(LONG_KEYS):
                        mark("track_request", cycle=index, key=key)
                        if number == 0:
                            call(port, "play", {"key": key, "queue": LONG_KEYS})
                        else:
                            call(port, "next", {})
                        wait(port, app, playing(key), key)
                        mark("track_playing", cycle=index, key=key)
                        time.sleep(0.75)
                    call(port, "play", {"key": SHORT_KEY})
                    wait(port, app, playing(SHORT_KEY), SHORT_KEY)
                    call(port, "pause", {})
                    wait(port, app, lambda state: not state["playing"], "paused")
                    mark("cooldown_begin", cycle=index)
                    time.sleep(cooldown)
                    mark("cooldown_end", cycle=index)
            if observer.poll() is not None:
                raise RuntimeError(f"memory sampler stopped before profiling ended: {observer.returncode}")
        finally:
            if observer is not None:
                stop(observer)
            stop(app)


def profile_subtitles(port, process, config, model, cycles, cooldown, mark, samples):
    def check_footprint():
        for line in samples.readlines():
            row = line.rstrip("\n").split("\t")
            if len(row) != 8 or row[0] == "uptime_ns":
                continue
            footprint_mib = int(row[4]) / 1048576
            if int(row[2]) != 0 and footprint_mib >= model["childFootprintLimit"]:
                limit = model["childFootprintLimit"]
                mark("child_memory_limit", pid=int(row[1]), physicalMiB=footprint_mib, limitMiB=limit)
                try:
                    os.killpg(process.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                raise FootprintLimitReached(f"child sampled {footprint_mib:.1f} MiB at the {limit} MiB limit")

    def task(route, params):
        submitted = call(port, route, params)["task"]
        end = time.monotonic() + model["taskTimeout"]
        previous = None
        while time.monotonic() < end:
            check_footprint()
            if process.poll() is not None:
                raise RuntimeError(f"app exited in {route}: {process.returncode}")
            snapshot = call(port, f"tasks/{submitted['id']}")
            stage = snapshot["stage"]
            if stage != previous:
                mark("task_progress", route=route, taskStage=stage)
                previous = stage
            if snapshot["status"] == "failed":
                raise RuntimeError(f"{route}: {snapshot.get('error')}")
            if snapshot["status"] == "succeeded":
                return
            time.sleep(0.1)
        raise RuntimeError(f"{route}: task timeout")

    mark("model_load_begin")
    task("models/load", {"id": model["lastAsrModel"]})
    mark("model_load_end")
    time.sleep(cooldown)
    for cycle in range(1, cycles + 1):
        for phase, settings in (
            ("direct", {"separate": False}),
            ("dual", {"separate": True, "separationModel": "uvr-voc-ft"}),
        ):
            mark("cycle_begin", cycle=cycle, phase=phase)
            task("subtitles/generate", {"key": SUBTITLE_KEY, **settings})
            output = config / "separations"
            counts = {
                "srt": len(list(output.rglob("subtitles.srt"))),
                "lrc": len(list(output.rglob("subtitles.lrc"))),
                "vocals": len(list(output.rglob("vocals.wav"))),
                "accompaniment": len(list(output.rglob("accompaniment.wav"))),
            }
            if not counts["srt"] or not counts["lrc"] or (phase == "dual" and (not counts["vocals"] or not counts["accompaniment"])):
                raise RuntimeError(f"{phase}: missing files: {counts}")
            mark("cooldown_begin", cycle=cycle, phase=phase, files=counts)
            time.sleep(cooldown)
            mark("cooldown_end", cycle=cycle, phase=phase)
    mark("model_unload_begin")
    call(port, "models/unload", {})
    time.sleep(cooldown)
    mark("model_unload_end")


def summarize_run(output, cooldown, cpu_ratio=1):
    with (output / "samples.tsv").open(newline="") as file:
        samples = [
            {key: int(value) for key, value in row.items()}
            for row in csv.DictReader(file, delimiter="\t")
        ]
    events = [json.loads(line) for line in (output / "stages.jsonl").read_text().splitlines()]
    parent = [row for row in samples if row["parent_pid"] == 0]
    children = [row for row in samples if row["parent_pid"] != 0]
    tail_ns = min(3, cooldown) * 1_000_000_000

    def range_of(start, end):
        return [row for row in parent if start <= row["uptime_ns"] < end]

    def memory(rows, aggregate):
        return {
            field: round(aggregate(row[key] for row in rows) / 1048576, 2)
            for field, key in (("rssMiB", "rss_bytes"), ("physicalMiB", "phys_footprint_bytes"))
        }

    def child_peaks(start, end):
        processes = {}
        for row in children:
            if start <= row["uptime_ns"] < end:
                processes.setdefault(row["pid"], []).append(row)
        return [
            {"pid": pid, "parentPid": rows[0]["parent_pid"], "peak": memory(rows, max)}
            for pid, rows in sorted(processes.items())
        ]

    def cpu_percent(rows):
        first, last = rows[0], rows[-1]
        cpu = sum(last[key] - first[key] for key in ("user_cpu_ns", "system_cpu_ns"))
        wall = last["uptime_ns"] - first["uptime_ns"]
        return round(cpu * cpu_ratio * 100 / wall, 2) if wall else None

    idle_end = next(event["uptimeNs"] for event in events if event["stage"] == "idle_end")
    cycles = []
    active_start = 0
    for event in events:
        stage, when = event["stage"], event["uptimeNs"]
        if stage == "cycle_begin":
            active_start = when
        elif stage == "cooldown_begin":
            active = range_of(active_start, when)
            cycles.append({
                "cycle": event["cycle"],
                "phase": event.get("phase", "playback"),
                "activePeak": memory(active, max),
                "wallSeconds": round((when - active_start) / 1_000_000_000, 3),
                "cpuPercentOfOneCore": cpu_percent(active),
                "activeChildren": child_peaks(active_start, when),
            })
        elif stage == "cooldown_end":
            cycles[-1]["cooldownTailMedian"] = memory(range_of(when - tail_ns, when), statistics.median)
            cycles[-1]["cooldownTailChildren"] = child_peaks(when - tail_ns, when)

    starts = {}
    latencies = []
    for event in events:
        if event["stage"] == "track_request":
            starts[event["key"]] = event["uptimeNs"]
        elif event["stage"] == "track_playing":
            latencies.append(round((event["uptimeNs"] - starts[event["key"]]) / 1_000_000, 2))
    unload_end = next((event["uptimeNs"] for event in events if event["stage"] == "model_unload_end"), None)
    return {
        "idleTailMedian": memory(range_of(idle_end - tail_ns, idle_end), statistics.median),
        "processSampledPeak": memory(parent, max),
        "processLifetimePhysicalPeakMiB": round(max(row["lifetime_peak_phys_bytes"] for row in parent) / 1048576, 2),
        "cycles": cycles,
        "trackRequestToPlaybackObservedMs": latencies,
        "children": child_peaks(parent[0]["uptime_ns"], parent[-1]["uptime_ns"] + 1),
        "unloadedTail": {
            "parent": memory(range_of(unload_end - tail_ns, unload_end), statistics.median),
            "children": child_peaks(unload_end - tail_ns, unload_end),
        } if unload_end else None,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("base_fixture", type=Path)
    parser.add_argument("results", type=Path)
    parser.add_argument("sampler", type=Path)
    parser.add_argument("--pairs", type=int, default=2)
    parser.add_argument("--cycles", type=int, default=5)
    parser.add_argument("--cooldown", type=int, default=12)
    parser.add_argument("--model-config", type=Path, help="profile subtitles using the anonymous fixture and the selected local model")
    parser.add_argument("--task-timeout", type=int, default=120, help="seconds allowed for each subtitle or model task")
    physical_mib = os.sysconf("SC_PHYS_PAGES") * os.sysconf("SC_PAGE_SIZE") // 1048576
    parser.add_argument(
        "--child-physical-limit", type=int, default=physical_mib // 2,
        help="abort a subtitle sample if a test child reaches this many physical MiB",
    )
    args = parser.parse_args()
    if min(args.pairs, args.cycles, args.cooldown, args.task_timeout, args.child_physical_limit) < 1:
        parser.error("pair, cycle, timeout and limit values must be positive")
    output = args.results.resolve()
    model = None
    if args.model_config:
        seed = json.loads(args.model_config.read_text())
        model_root = seed.get("modelsDir")
        if not isinstance(model_root, str) or not model_root.strip():
            parser.error("--model-config needs an explicit isolated modelsDir")
        models = Path(model_root).expanduser().resolve()
        if models.is_relative_to((Path.home() / "Downloads").resolve()):
            parser.error("--model-config must use an isolated modelsDir outside Downloads")
        model = {"modelsDir": str(models), "lastAsrModel": seed["lastAsrModel"]}
        model["taskTimeout"] = args.task_timeout
        model["childFootprintLimit"] = args.child_physical_limit
        fixture = args.base_fixture.resolve()
        if not (fixture / "library" / f"{SUBTITLE_KEY}.wav").is_file():
            parser.error("expected the anonymous speech fixture")
    else:
        fixture = output / "fixture"
    output.mkdir(parents=True)
    if model is None:
        prepare_fixture(args.base_fixture, fixture)
    bundles = [("baseline", args.baseline.resolve()), ("candidate", args.candidate.resolve())]
    for pair in range(1, args.pairs + 1):
        order = bundles if pair % 2 else reversed(bundles)
        for name, bundle in order:
            print(f"pair {pair} {name}", flush=True)
            directory = output / f"{pair}-{name}"
            try:
                run(bundle, fixture, directory, args.sampler.resolve(), args.cycles, args.cooldown, model)
            except FootprintLimitReached as error:
                (directory / "limit.json").write_text(json.dumps({"status": "limited", "reason": str(error)}) + "\n")
                print(f"{directory.name}: {error}", flush=True)
                continue
            summary = summarize_run(directory, args.cooldown)
            (directory / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")


if __name__ == "__main__":
    main()
