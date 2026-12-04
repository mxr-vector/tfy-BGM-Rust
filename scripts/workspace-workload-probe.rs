use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context as _, ensure};
use serde_json::{Value, json};

use super::*;

fn mark(stage: &str, details: Value) {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut now) },
        0
    );
    let uptime_ns = now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64;
    let mut record = json!({ "uptimeNs": uptime_ns, "stage": stage });
    record
        .as_object_mut()
        .unwrap()
        .extend(details.as_object().unwrap().clone());
    eprintln!("TFY_WORKLOAD\t{record}");
}

impl Workspace {
    pub(crate) fn install_workload_probe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(workload) = std::env::var("TFY_WORKSPACE_WORKLOAD") else {
            return;
        };
        eprintln!("TFY_WORKLOAD_BINARY\t{}", env!("CARGO_MANIFEST_DIR"));
        cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let workload = workload.as_str();
                let tracks = if workload == "duplicates" { 1803 } else { 1802 };
                let cycle_count = match workload {
                    "library" => 5,
                    "duplicates" | "speech" | "tray" => 3,
                    _ => anyhow::bail!("unknown workload {workload}"),
                };
                let background = cx.background_executor().clone();
                let state_ready = || background.timer(Duration::from_millis(100));
                let short_wait = || background.timer(Duration::from_millis(180));
                let cooldown = || background.timer(Duration::from_secs(12));

                let mut ready = false;
                for _ in 0..300 {
                    ready = this.update(cx, |this, _| {
                        this.library.snapshot.songs.len() == tracks
                            && (workload != "duplicates" || this.probe_largest_duplicate() == 1801)
                    })?;
                    if ready {
                        break;
                    }
                    state_ready().await;
                }
                ensure!(ready, "anonymous fixture never became ready");
                mark("idle_begin", json!({ "tracks": tracks }));
                cooldown().await;
                mark("idle_end", json!({}));

                for cycle in 1..=cycle_count {
                    mark("cycle_begin", json!({ "cycle": cycle, "phase": workload }));
                    match workload {
                        "library" => {
                            for (page, filter) in [
                                (AppView::Library, Some(LibraryFilter::Favorites)),
                                (AppView::Schedule, None),
                                (AppView::Subtitles, None),
                                (AppView::AudioTools, None),
                                (AppView::PlaylistMigration, None),
                                (AppView::Speech, None),
                                (AppView::Library, Some(LibraryFilter::All)),
                            ] {
                                this.update(cx, |this, cx| this.navigate(page, filter, cx))?;
                                short_wait().await;
                            }
                            for (query, positions) in [
                                ("LongAnonymousTrackName", [0, 500, 1200, 1799]),
                                ("Searchable Needle", [0, 18, 37, 59]),
                            ] {
                                this.update(cx, |this, cx| {
                                    this.search
                                        .update(cx, |field, cx| field.set_text(query.into(), cx));
                                })?;
                                short_wait().await;
                                for position in positions {
                                    this.update(cx, |this, cx| {
                                        this.song_scroll
                                            .scroll_to_item(position, gpui::ScrollStrategy::Top);
                                        cx.notify();
                                    })?;
                                    short_wait().await;
                                }
                            }
                            this.update(cx, |this, cx| this.clear_search(cx))?;
                        }
                        "duplicates" => {
                            this.update(cx, |this, cx| {
                                this.navigate(AppView::AudioTools, None, cx)
                            })?;
                            short_wait().await;
                            this.update(cx, |this, cx| this.probe_set_duplicates_open(true, cx))?;
                            background.timer(Duration::from_secs(3)).await;
                            this.update(cx, |this, cx| {
                                this.probe_set_duplicates_open(false, cx);
                                this.navigate(AppView::Library, Some(LibraryFilter::All), cx);
                            })?;
                        }
                        "speech" => {
                            let path = std::env::var_os("TFY_WORKSPACE_SPEECH_SCRIPT")
                                .context("missing anonymous speech script")?;
                            let script = std::fs::read_to_string(PathBuf::from(path))?;
                            this.update(cx, |this, cx| {
                                this.navigate(AppView::Speech, None, cx);
                                this.probe_generate_speech(script, cx);
                            })?;
                            this.update(cx, |this, cx| this.navigate(AppView::Schedule, None, cx))?;
                            let mut complete = false;
                            for _ in 0..1800 {
                                if let Some(output) =
                                    this.update(cx, |this, _| this.probe_speech_result())?
                                {
                                    mark("speech_output", output.map_err(anyhow::Error::msg)?);
                                    complete = true;
                                    break;
                                }
                                state_ready().await;
                            }
                            ensure!(complete, "anonymous speech generation timed out");
                            this.update(cx, |this, cx| this.navigate(AppView::Speech, None, cx))?;
                        }
                        "tray" => {
                            for enabled in [true, true, false, false] {
                                cx.update(|window, cx| {
                                    this.update(cx, |this, cx| {
                                        this.set_tray_settings(enabled, None, window, cx)
                                    })
                                })??
                                .map_err(anyhow::Error::msg)?;
                                short_wait().await;
                            }
                        }
                        _ => unreachable!(),
                    }
                    mark(
                        "cooldown_begin",
                        json!({ "cycle": cycle, "phase": workload }),
                    );
                    cooldown().await;
                    mark("cooldown_end", json!({ "cycle": cycle, "phase": workload }));
                }
                Ok::<(), anyhow::Error>(())
            }
            .await;
            match result {
                Ok(()) => mark("complete", json!({})),
                Err(error) => mark("error", json!({ "detail": format!("{error:#}") })),
            }
        })
        .detach();
    }
}
