#!/usr/bin/env python3
"""Run an isolated memory profile through the app's playback API."""
import argparse
import hashlib
from importlib import import_module
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import time
import urllib.request

fixture_tools = import_module("workspace-perf-fixture")
LONG_KEYS = [f"epic/Perf_Long_{index:02}" for index in range(1, 4)]
SHORT_KEY = "epic/001 匿名样本 Alpha"
TRACK_COUNT = 1805
TOKEN = "anonymous-perf"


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


def run(bundle, fixture, output, sampler, cycles, cooldown):
    output.mkdir()
    config = output / "config"
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    fixture_tools.make_config(config, port)
    prefs = config / "prefs.json"
    prefs.write_text(json.dumps(json.loads(prefs.read_text()) | {"muted": True, "volume": 0.0}))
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
            return lambda state: state["playing"] and (state["track"] or {}).get("key") == key

        mark("launch")
        app = subprocess.Popen([str(exe)], env=env, cwd=output, stdout=app_log, stderr=app_log)
        observer = None
        try:
            observer = subprocess.Popen([str(sampler), str(app.pid), "100", "600"], stdout=samples, stderr=errors)
            wait(port, app, lambda state: state["ready"] and state["library"]["count"] == TRACK_COUNT, "library ready")
            mark("idle_begin")
            time.sleep(cooldown)
            mark("idle_end")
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
            if observer.poll() not in (None, 0):
                raise RuntimeError("memory sampler exited with an error")
        finally:
            if observer is not None:
                stop(observer)
            stop(app)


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
    args = parser.parse_args()
    if min(args.pairs, args.cycles, args.cooldown) < 1:
        parser.error("pairs, cycles and cooldown must be positive")
    output = args.results.resolve()
    output.mkdir(parents=True)
    fixture = output / "fixture"
    prepare_fixture(args.base_fixture, fixture)
    bundles = [("baseline", args.baseline.resolve()), ("candidate", args.candidate.resolve())]
    for pair in range(1, args.pairs + 1):
        order = bundles if pair % 2 else reversed(bundles)
        for name, bundle in order:
            print(f"pair {pair} {name}", flush=True)
            run(bundle, fixture, output / f"{pair}-{name}", args.sampler.resolve(), args.cycles, args.cooldown)


if __name__ == "__main__":
    main()
