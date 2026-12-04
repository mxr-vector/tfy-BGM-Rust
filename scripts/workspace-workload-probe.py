#!/usr/bin/env python3
"""Profile native layout or speech logic in disposable app builds without desktop input."""

import argparse
from importlib import import_module
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time

fixture_tools = import_module("workspace-perf-fixture")
memory_tools = import_module("workspace-memory-probe")
frame_tools = import_module("workspace-frame-probe")

AUDIO_HOOK = """
impl Workspace {
    pub(super) fn probe_largest_duplicate(&self) -> usize {
        self.audio_tools.duplicates.iter().map(|group| group.files.len()).max().unwrap_or(0)
    }

    pub(super) fn probe_set_duplicates_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.audio_tools.duplicates_open = open;
        let route = if open { "duplicates_open" } else { "duplicates_close" };
        self.frame_marker = Some(crate::frame_probe::FrameMarker::route(route));
        cx.notify();
    }
}
"""

SPEECH_HOOK = """
impl Workspace {
    pub(super) fn probe_generate_speech(&mut self, script: String, cx: &mut Context<Self>) {
        let state = &mut self.speech_tools;
        state.text = script;
        state.reparse();
        self.synthesize_speech(cx);
    }

    pub(super) fn probe_speech_result(&self) -> Option<Result<serde_json::Value, String>> {
        let state = &self.speech_tools;
        if state.job.is_some() {
            return None;
        }
        Some(match state.output.as_ref().filter(|_| state.revision == state.output_revision) {
            Some(output) => std::fs::metadata(&output.file)
                .map(|file| serde_json::json!({
                    "durationSeconds": output.duration.as_secs_f64(),
                    "sampleRate": output.rate,
                    "wavBytes": file.len(),
                }))
                .map_err(|error| error.to_string()),
            None => Err(state.status.clone().unwrap_or_else(|| "no speech output".into())),
        })
    }
}
"""

SPEECH_SCRIPT = """这是应用性能验证使用的匿名文本，用于生成分段语音。
测试语音会朗读四段普通话，每一段用于对照相同的运行条件。
清晨的风穿过树梢，院子里的花在日光下慢慢开放。
播放结束后，等待十二秒，再记录应用占用的物理内存。
"""


def prepare(root):
    if not (root / ".git").is_file() or not root.name.startswith("workload-probe-"):
        raise ValueError("use a disposable workload-probe worktree")
    module = root / "src/view/workload_probe.rs"
    if module.exists():
        raise ValueError(f"probe already exists at {module}")
    frame_tools.prepare(root)
    frame_tools.rewrite(root / "src/main.rs", [
        ("                    workspace.install_desktop(window, cx);\n",
         "                    workspace.install_desktop(window, cx);\n"
         "                    workspace.install_workload_probe(window, cx);\n"),
    ])
    frame_tools.rewrite(root / "src/view.rs", [
        ("mod speech_tools;\n", "mod speech_tools;\nmod workload_probe;\n"),
    ])
    shutil.copyfile(Path(__file__).with_suffix(".rs"), module)
    for filename, hook in (("audio_tools.rs", AUDIO_HOOK), ("speech_tools.rs", SPEECH_HOOK)):
        with (root / "src/view" / filename).open("a") as source:
            source.write(hook)


def run(bundle, fixture, directory, sampler, workload, index_seed):
    directory.mkdir()
    with tempfile.TemporaryDirectory(prefix="tfy-layout-") as scratch:
        config = Path(scratch) / "config"
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            port = listener.getsockname()[1]
        fixture_tools.make_config(config, port)
        prefs = config / "prefs.json"
        prefs.write_text(json.dumps(json.loads(prefs.read_text()) | {"muted": True, "volume": 0.0}))
        if index_seed:
            for filename in ("audio-index.json", "audio-index-settings.json"):
                shutil.copyfile(index_seed / filename, config / filename)
        script = directory / "anonymous-script.txt"
        if workload == "speech":
            script.write_text(SPEECH_SCRIPT)
        env = dict(
            os.environ, TFY_BGM_DIR=str(fixture / "library"), TFY_BGM_CONFIG_DIR=str(config),
            TFY_WORKSPACE_WORKLOAD=workload, TFY_WORKSPACE_SPEECH_SCRIPT=str(script),
        )
        binary = bundle / "Contents/MacOS/tfy-bgm-gpui"
        logfile = directory / "app.log"
        probe_error = directory / "samples.stderr"
        with logfile.open("w") as log, (directory / "samples.tsv").open("w") as samples, probe_error.open("w") as errors:
            app = subprocess.Popen([str(binary)], env=env, cwd=directory, stdout=log, stderr=log)
            observer = None
            try:
                observer = subprocess.Popen([str(sampler), str(app.pid), "100", "675"], stdout=samples, stderr=errors)
                end = time.monotonic() + 660
                with logfile.open() as reader, (directory / "stages.jsonl").open("w", buffering=1) as stages:
                    while time.monotonic() < end:
                        if app.poll() is not None or observer.poll() is not None:
                            raise RuntimeError("app or sampler exited before completing the workload")
                        for line in reader.readlines():
                            if not line.startswith("TFY_WORKLOAD\t"):
                                continue
                            payload = line.split("\t", 1)[1]
                            stage = json.loads(payload)
                            stages.write(payload)
                            if stage["stage"] == "error":
                                raise RuntimeError(stage["detail"])
                            if stage["stage"] == "complete":
                                return
                        time.sleep(0.2)
                    raise RuntimeError("workload timeout")
            finally:
                if observer is not None:
                    memory_tools.stop(observer)
                memory_tools.stop(app)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    setup = sub.add_parser("prepare")
    setup.add_argument("worktree", type=Path)
    paired = sub.add_parser("measure")
    for name in ("baseline", "candidate", "fixture", "results", "sampler"):
        paired.add_argument(name, type=Path)
    paired.add_argument("workload", choices=("library", "duplicates", "speech", "tray"))
    paired.add_argument("--index-seed", type=Path)
    paired.add_argument("--pairs", type=int, default=2)
    args = parser.parse_args()
    if args.command == "prepare":
        prepare(args.worktree.resolve())
        return
    if args.pairs < 1:
        parser.error("--pairs must be positive")
    if args.workload == "duplicates" and args.index_seed is None:
        parser.error("the duplicates workload requires the isolated index used to seed the fixture")
    results = args.results.resolve()
    results.mkdir()
    bundles = [("baseline", args.baseline.resolve()), ("candidate", args.candidate.resolve())]
    for pair in range(1, args.pairs + 1):
        order = bundles if pair % 2 else reversed(bundles)
        for name, bundle in order:
            print(f"pair {pair} {name} {args.workload}", flush=True)
            directory = results / f"{pair}-{name}"
            run(bundle, args.fixture.resolve(), directory, args.sampler.resolve(), args.workload, args.index_seed)
            summary = memory_tools.summarize_run(directory, 12)
            summary["speechOutputs"] = [
                event
                for event in map(json.loads, (directory / "stages.jsonl").read_text().splitlines())
                if event["stage"] == "speech_output"
            ]
            (directory / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")


if __name__ == "__main__":
    main()
