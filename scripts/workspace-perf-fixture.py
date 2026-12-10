#!/usr/bin/env python3
"""Create an anonymous GPUI library and isolated configuration for profiling."""

import argparse
from array import array
import hashlib
import json
import math
from pathlib import Path
import shutil
import wave


def make_tone(path, frequency):
    rate = 16_000
    with wave.open(str(path), "wb") as output:
        output.setparams((1, 2, rate, 0, "NONE", "not compressed"))
        samples = array("h", (int(
            math.sin(2 * math.pi * frequency * index / rate) * 2_000
            * min(index / 800, (rate * 8 - 1 - index) / 800, 1)
        ) for index in range(rate * 8)))
        output.writeframes(samples.tobytes())


def make_library(root):
    if (root / "manifest.json").is_file():
        return
    library = root / "library"
    for category in ("epic", "cheerful", "memories", "gufeng", "country", "solitude"):
        (library / category).mkdir(parents=True, exist_ok=True)
    make_tone(library / "epic/001 匿名样本 Alpha.wav", 440)
    make_tone(library / "epic/002 匿名样本 Beta.wav", 523)
    template = library / "epic/001 匿名样本 Alpha.wav"
    categories = sorted(library.iterdir())
    for index in range(1_800):
        suffix = " Searchable Needle" if index % 30 == 0 else ""
        name = f"曲目 {index:04d} LongAnonymousTrackName{suffix}.wav"
        shutil.copyfile(template, categories[index % len(categories)] / name)
    root.joinpath("manifest.json").write_text(json.dumps({
        "tracks": 1802,
        "durationSeconds": 8,
        "categories": [entry.name for entry in categories],
        "sampleSha256": hashlib.sha256(template.read_bytes()).hexdigest(),
    }, ensure_ascii=False, indent=2) + "\n")


def make_config(path, port, appearance="dark"):
    path.mkdir(parents=True, exist_ok=False)
    path.joinpath("config.json").write_text(json.dumps({"api": {"port": port, "token": "anonymous-perf"}}))
    path.joinpath("prefs.json").write_text(json.dumps({
        "minimizeToTray": False, "autostart": False, "autoplayOnStart": False,
        "modelsDir": str((path / "models").resolve()),
    }))
    path.joinpath("appearance.json").write_text(json.dumps(appearance))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    parser.add_argument("config", type=Path)
    parser.add_argument("--port", type=int, default=18737)
    parser.add_argument("--appearance", choices=("dark", "light", "system"), default="dark")
    args = parser.parse_args()
    make_library(args.fixture)
    make_config(args.config, args.port, args.appearance)


if __name__ == "__main__":
    main()
