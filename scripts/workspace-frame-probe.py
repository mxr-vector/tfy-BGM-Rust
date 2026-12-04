#!/usr/bin/env python3
"""Prepare disposable GPUI sources for route and AppKit status item observations."""
import argparse
from pathlib import Path

RUST_MARKER = """use std::sync::OnceLock;
use std::time::Instant;

static PROCESS_START: OnceLock<Instant> = OnceLock::new();

pub(crate) fn mark_process_start() {
    let _ = PROCESS_START.set(Instant::now());
}

pub(crate) struct FrameMarker {
    route: &'static str,
    started: Instant,
}

impl FrameMarker {
    pub(crate) fn startup() -> Self {
        Self {
            route: "startup",
            started: *PROCESS_START.get().expect("initialized by main"),
        }
    }

    pub(crate) fn route(route: &'static str) -> Self {
        Self { route, started: Instant::now() }
    }

    pub(crate) fn record(&self, stage: &str) {
        eprintln!("TFY_FRAME\\t{}\\t{stage}\\t{}", self.route, self.started.elapsed().as_micros());
    }
}
"""


def rewrite(path, substitutions):
    source = path.read_text()
    for old, new in substitutions:
        if source.count(old) != 1:
            raise ValueError(f"expected a single match in {path}: {old!r}")
        source = source.replace(old, new, 1)
    path.write_text(source)


def prepare(root):
    source = root / "src"
    marker = source / "frame_probe.rs"
    if marker.exists():
        raise ValueError(f"probe already exists at {marker}")
    rewrite(source / "main.rs", [
        ("mod diagnostics;\n", "mod diagnostics;\nmod frame_probe;\n"),
        (
            "    let mut instance = match desktop::SingleInstance",
            "    frame_probe::mark_process_start();\n    let mut instance = match desktop::SingleInstance",
        ),
    ])
    rewrite(source / "view.rs", [
        ("pub struct Workspace {\n", "pub struct Workspace {\n    frame_marker: Option<crate::frame_probe::FrameMarker>,\n"),
        (
            "            view: AppView::Library,\n",
            "            view: AppView::Library,\n            frame_marker: Some(crate::frame_probe::FrameMarker::startup()),\n",
        ),
        (
            "        set_workspace_dark(self.library.appearance.dark(window.appearance()));",
            """        if let Some(marker) = self.frame_marker.take() {
            marker.record("render_entry");
            window.on_next_frame(move |_, _| marker.record("next_display_callback"));
        }
        set_workspace_dark(self.library.appearance.dark(window.appearance()));""",
        ),
        (
            "        if let Some(filter) = filter {\n            if self.filter != filter {",
            """        self.frame_marker = Some(crate::frame_probe::FrameMarker::route(match page {
            AppView::Library if filter == Some(LibraryFilter::Favorites) => "favorites",
            AppView::Library => "library",
            AppView::Schedule => "schedule",
            AppView::Subtitles => "subtitles",
            AppView::AudioTools => "audio_tools",
            AppView::PlaylistMigration => "playlist_migration",
            AppView::Speech => "speech",
        }));
        if let Some(filter) = filter {
            if self.filter != filter {""",
        ),
    ])
    rewrite(source / "desktop.rs", [
        (
            "    pub struct Tray {\n        bar: Retained<NSStatusBar>,",
            """    static PROBE_TRAY_COUNT: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);

    pub struct Tray {
        bar: Retained<NSStatusBar>,""",
        ),
        (
            "            Ok(Self {\n                bar,\n                item,",
            """            let count = PROBE_TRAY_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            eprintln!("TFY_TRAY\\\\tadd\\\\t{count}\\\\t{}", item.isVisible());
            Ok(Self {
                bar,
                item,""".replace("\\\\", "\\"),
        ),
        (
            "            self.bar.removeStatusItem(&self.item);\n",
            """            self.bar.removeStatusItem(&self.item);
            let count = PROBE_TRAY_COUNT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed) - 1;
            eprintln!("TFY_TRAY\\\\tremove\\\\t{count}");
""".replace("\\\\", "\\"),
        ),
    ])
    marker.write_text(RUST_MARKER)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("disposable_worktree", type=Path)
    args = parser.parse_args()
    root = args.disposable_worktree.resolve()
    if not (root / ".git").is_file() or "frame-probe" not in root.name:
        parser.error("use a disposable frame-probe worktree")
    prepare(root)


if __name__ == "__main__":
    main()
