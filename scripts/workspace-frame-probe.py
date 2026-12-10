#!/usr/bin/env python3
"""Prepare disposable GPUI sources for route and AppKit status item observations."""
import argparse
from pathlib import Path

RUST_MARKER = r"""use std::sync::OnceLock;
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
        eprintln!("TFY_FRAME\t{}\t{stage}\t{}", self.route, self.started.elapsed().as_micros());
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
            r"""            let count = PROBE_TRAY_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            eprintln!("TFY_TRAY\tadd\t{count}\t{}", item.isVisible());
            Ok(Self {
                bar,
                item,""",
        ),
        (
            "            self.bar.removeStatusItem(&self.item);\n",
            r"""            self.bar.removeStatusItem(&self.item);
            let count = PROBE_TRAY_COUNT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed) - 1;
            eprintln!("TFY_TRAY\tremove\t{count}");
""",
        ),
    ])
    marker.write_text(RUST_MARKER)


METAL_HOOK = r"""
#[cfg(target_os = "macos")]
pub(crate) struct FrameProbeObserver {
    finished: std::sync::atomic::AtomicBool,
    callback: Box<dyn Fn(f64) + Send + Sync>,
}

#[cfg(target_os = "macos")]
impl FrameProbeObserver {
    fn finished(&self) -> bool {
        self.finished.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn presented(&self, time: f64) {
        if time.is_finite() && time > 0.0
            && !self.finished.swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            (self.callback)(time);
        }
    }
}

#[cfg(target_os = "macos")]
thread_local! {
    static FRAME_PROBE_OBSERVER: std::cell::RefCell<Option<std::sync::Arc<FrameProbeObserver>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "macos")]
pub(crate) fn pending_frame_probe() -> Option<std::sync::Arc<FrameProbeObserver>> {
    FRAME_PROBE_OBSERVER.with(|slot| {
        let mut next = slot.borrow_mut();
        if next.as_ref().is_some_and(|observer| observer.finished()) {
            *next = None;
        }
        next.clone()
    })
}

/// Observes the first nonzero presentation timestamp among subsequent normal drawables.
#[cfg(target_os = "macos")]
pub fn observe_next_probe_drawable(observer: impl Fn(f64) + Send + Sync + 'static) {
    FRAME_PROBE_OBSERVER.with(|next| {
        *next.borrow_mut() = Some(std::sync::Arc::new(FrameProbeObserver {
            finished: std::sync::atomic::AtomicBool::new(false),
            callback: Box::new(observer),
        }));
    });
}

/// Returns the media host time used by Metal presentation timestamps.
#[cfg(target_os = "macos")]
pub fn probe_media_time() -> f64 {
    #[link(name = "QuartzCore", kind = "framework")]
    unsafe extern "C" {
        fn CACurrentMediaTime() -> f64;
    }
    unsafe { CACurrentMediaTime() }
}
"""


def prepare_metal(gpui):
    library = gpui / "src" / "gpui.rs"
    code = library.read_text()
    if "pending_frame_probe" in code:
        return
    if "FRAME_PROBE_OBSERVER" in code:
        raise ValueError(f"use an unmodified GPUI copy at {gpui}")
    renderer = gpui / "src" / "platform" / "mac" / "metal_renderer.rs"
    rewrite(renderer, [
        (
            "                    if self.presents_with_transaction {",
            """                    if let Some(observer) = crate::pending_frame_probe() {
                        let block = ConcreteBlock::new(move |drawable: &metal::DrawableRef| {
                            observer.presented(drawable.presented_time());
                        }).copy();
                        drawable.add_presented_handler(&block);
                    }
                    if self.presents_with_transaction {""",
        ),
    ])
    with library.open("a") as file:
        file.write(METAL_HOOK)


def enable_metal(root):
    marker = root / "src" / "frame_probe.rs"
    rewrite(marker, [
        ("static PROCESS_START: OnceLock<Instant>", "static PROCESS_START: OnceLock<(Instant, f64)>"),
        ("PROCESS_START.set(Instant::now())", "PROCESS_START.set((Instant::now(), gpui::probe_media_time()))"),
        ("    started: Instant,", "    started: Instant,\n    media_start: f64,"),
        (
            '            started: *PROCESS_START.get().expect("initialized by main"),',
            '            started: PROCESS_START.get().expect("initialized by main").0,\n'
            '            media_start: PROCESS_START.get().expect("initialized by main").1,',
        ),
        (
            "        Self { route, started: Instant::now() }",
            "        Self { route, started: Instant::now(), media_start: gpui::probe_media_time() }",
        ),
        (
            "    pub(crate) fn record(&self, stage: &str) {",
            r"""    pub(crate) fn watch_presentation(&self) {
        let route = self.route;
        let media_start = self.media_start;
        gpui::observe_next_probe_drawable(move |presented| {
            if presented >= media_start {
                eprintln!("TFY_FRAME\t{route}\tmetal_presented\t{:.0}", (presented - media_start) * 1_000_000.0);
            } else {
                eprintln!("TFY_FRAME_UNAVAILABLE\t{route}\t{presented}");
            }
        });
    }

    pub(crate) fn record(&self, stage: &str) {""",
        ),
    ])
    rewrite(root / "src" / "view.rs", [
        ('            marker.record("render_entry");', '            marker.record("render_entry");\n            marker.watch_presentation();'),
    ])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("disposable_worktree", type=Path)
    parser.add_argument("--metal-gpui", type=Path, help="disposable copy of the GPUI 0.2.2 crate")
    args = parser.parse_args()
    root = args.disposable_worktree.resolve()
    if not (root / ".git").is_file() or "frame-probe" not in root.name:
        parser.error("use a disposable frame-probe worktree")
    if args.metal_gpui:
        gpui = args.metal_gpui.resolve()
        if not gpui.name.startswith("gpui-frame-probe") or not (gpui / "Cargo.toml").is_file():
            parser.error("use a disposable gpui-frame-probe copy")
        prepare_metal(gpui)
    prepare(root)
    if args.metal_gpui:
        enable_metal(root)


if __name__ == "__main__":
    main()
