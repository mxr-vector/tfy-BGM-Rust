//! 字幕生成和配套产物的落盘数据。

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, ensure};
use bgm_core::Song;
use serde_json::{Map, Value, json};

use super::{
    SubtitleFormat, SubtitleSegment, find_subtitle, read_record, records::check_duplicate_records,
    separation_stem, text,
};
use crate::library::{AsrSession, separation};

const RUNNING: u8 = 0;
const CANCELLED: u8 = 1;
const PUBLISHING: u8 = 2;

#[derive(Default)]
pub(crate) struct Control(AtomicU8);

impl Control {
    pub(crate) fn can_cancel(&self) -> bool {
        self.0.load(Ordering::Acquire) == RUNNING
    }

    pub(crate) fn cancel(&self) -> bool {
        self.transition(CANCELLED)
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire) == CANCELLED
    }

    pub(crate) fn begin_publish(&self) -> bool {
        self.transition(PUBLISHING)
    }

    fn transition(&self, next: u8) -> bool {
        self.0
            .compare_exchange(RUNNING, next, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn ensure_running(&self) -> Result<()> {
        ensure!(!self.cancelled(), "已取消字幕生成");
        Ok(())
    }

    pub(crate) fn wait_for(&self, command: &mut Command) -> Result<ExitStatus> {
        self.ensure_running()?;
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn()?;
        loop {
            if self.cancelled() {
                #[cfg(unix)]
                if let Ok(pid) = i32::try_from(child.id()) {
                    unsafe { libc::kill(-pid, libc::SIGKILL) };
                }
                let _ = child.kill();
                child.wait()?;
                anyhow::bail!("已取消字幕生成");
            }
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error.into());
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum Stage {
    Separating,
    Normalizing,
    Transcribing { current: usize, total: usize },
    Saving,
}

impl Stage {
    pub fn label(self) -> String {
        match self {
            Self::Separating => "正在分离人声与伴奏…".into(),
            Self::Normalizing => "正在将识别音频转换为 16 kHz 单声道…".into(),
            Self::Transcribing { total: 0, .. } => "正在识别音频…".into(),
            Self::Transcribing { current, total } => format!("正在识别第 {current}/{total} 段…"),
            Self::Saving => "正在保存字幕…".into(),
        }
    }
}

pub struct Generated {
    artifacts: separation::Prepared,
    subtitles: PendingSubtitle,
}

impl Generated {
    pub fn publish(self, song: &Song) -> Result<usize> {
        let count = self.subtitles.segments.len();
        self.artifacts.publish_subtitle(song, self.subtitles)?;
        Ok(count)
    }
}

pub(crate) fn generate(
    directory: PathBuf,
    request: Option<separation::Request>,
    song: Song,
    session: &AsrSession,
    progress: impl Fn(Stage),
    control: Option<&Control>,
) -> Result<Generated> {
    if let Some(control) = control {
        control.ensure_running()?;
    }
    let snapshot = current_record(&directory, &song.key)?;
    ensure!(
        bgm_core::library::has_audio_extension(&song.file_name),
        "该音频格式不支持字幕生成"
    );
    let ffmpeg = bgm_core::loudness::ffmpeg_path().context("字幕生成需要 FFmpeg")?;
    let (artifacts, audio) = if let Some(request) = request {
        progress(Stage::Separating);
        let prepared = request.generate_with_control(control)?;
        let vocals = prepared.staged_vocals();
        (prepared, vocals)
    } else {
        let audio = PathBuf::from(&song.path);
        let prepared = separation::Prepared::new(directory, song.key.clone(), &audio)?;
        (prepared, audio)
    };
    let segments = transcribe(&ffmpeg, &audio, &progress, control, |wav| {
        session.transcribe_with_progress(wav, control, |current, total| {
            progress(Stage::Transcribing { current, total });
        })
    })?;
    Ok(Generated {
        artifacts,
        subtitles: PendingSubtitle {
            key: song.key,
            snapshot,
            segments,
        },
    })
}

fn transcribe(
    ffmpeg: &Path,
    audio: &Path,
    progress: impl Fn(Stage),
    control: Option<&Control>,
    recognize: impl FnOnce(PathBuf) -> std::result::Result<Vec<SubtitleSegment>, String>,
) -> Result<Vec<SubtitleSegment>> {
    progress(Stage::Normalizing);
    let normalized = tempfile::Builder::new()
        .prefix(".subtitle-")
        .suffix(".wav")
        .tempfile()?;
    let mut command = Command::new(ffmpeg);
    command
        .args([
            "-nostdin",
            "-y",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-i",
        ])
        .arg(audio)
        .args([
            "-map",
            "0:a:0",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
        ])
        .arg(normalized.path())
        .stdout(Stdio::null());
    let (status, errors) = if let Some(control) = control {
        let log = tempfile::NamedTempFile::new()?;
        let status = control.wait_for(command.stderr(log.reopen()?))?;
        control.ensure_running()?;
        let errors = if status.success() {
            Vec::new()
        } else {
            fs::read(log.path())?
        };
        (status, errors)
    } else {
        let output = command.output().context("无法启动 FFmpeg 转换识别音频")?;
        (output.status, output.stderr)
    };
    ensure!(
        status.success() && normalized.as_file().metadata()?.len() > 44,
        "识别音频转换失败：{}",
        String::from_utf8_lossy(&errors).trim()
    );
    progress(Stage::Transcribing {
        current: 0,
        total: 0,
    });
    let mut segments = recognize(normalized.path().to_owned()).map_err(anyhow::Error::msg)?;
    text::validate(&segments).map_err(anyhow::Error::msg)?;
    segments.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(segments)
}

type Snapshot = Option<(PathBuf, Map<String, Value>)>;

fn current_record(directory: &Path, key: &str) -> Result<Snapshot> {
    find_subtitle(directory, key)
        .map_err(anyhow::Error::msg)?
        .map(|(path, _)| {
            let data = read_record(&path).map_err(anyhow::Error::msg)?;
            Ok((path, data))
        })
        .transpose()
}

pub(in crate::library) struct PendingSubtitle {
    key: String,
    snapshot: Snapshot,
    segments: Vec<SubtitleSegment>,
}

impl PendingSubtitle {
    pub(in crate::library) fn stage(
        self,
        directory: &Path,
        staging: &Path,
        destination: &Path,
        song: &Song,
        models: Option<(&str, &str)>,
    ) -> Result<StagedSubtitle> {
        ensure!(song.key == self.key, "曲目已变更，请重新生成字幕");
        ensure!(
            current_record(directory, &self.key)? == self.snapshot,
            "字幕已在生成期间修改，请重新生成"
        );
        let path = self
            .snapshot
            .as_ref()
            .map(|(path, _)| path.clone())
            .unwrap_or_else(|| directory.join(format!("{}.json", separation_stem(&self.key))));
        if self.snapshot.is_none() {
            match fs::symlink_metadata(&path) {
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
                Ok(_) => return Err(anyhow!("目标字幕路径已占用")),
            }
        } else {
            check_duplicate_records(directory, &self.key, &path).map_err(anyhow::Error::msg)?;
        }
        let srt = SubtitleFormat::Srt.render(&self.segments);
        let lrc = SubtitleFormat::Lrc.render_named(&song.title, &self.segments);
        fs::write(staging.join("subtitles.srt"), &srt)?;
        fs::write(staging.join("subtitles.lrc"), &lrc)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut json = json!({
            "key": self.key,
            "title": song.title,
            "fileName": song.file_name,
            "durationMs": song.duration_ms,
            "sourcePath": song.path,
            "createdAtMs": now,
            "segments": self.segments,
            "srt": srt,
            "lrc": lrc,
            "srtPath": destination.join("subtitles.srt"),
            "lrcPath": destination.join("subtitles.lrc"),
        });
        if let Some((model_name, accompaniment_model_name)) = models {
            json["separationModelName"] = json!(model_name);
            json["accompanimentModelName"] = json!(accompaniment_model_name);
            json["accompanimentKind"] = json!("伴奏");
            json["vocalsPath"] = json!(destination.join("vocals.wav"));
            json["accompanimentPath"] = json!(destination.join("accompaniment.wav"));
        } else {
            json["subtitleOnly"] = json!(true);
        }
        let file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&file, &json)?;
        file.as_file().sync_all()?;
        Ok(StagedSubtitle {
            file,
            path,
            overwrite: self.snapshot.is_some(),
        })
    }
}

pub(in crate::library) struct StagedSubtitle {
    file: tempfile::NamedTempFile,
    path: PathBuf,
    overwrite: bool,
}

impl StagedSubtitle {
    pub(in crate::library) fn publish(self) -> Result<()> {
        let result = if self.overwrite {
            self.file.persist(self.path)
        } else {
            self.file.persist_noclobber(self.path)
        };
        result
            .map(|_: File| ())
            .map_err(|error| error.error)
            .context("无法提交字幕记录")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn cancellation_and_publication_are_mutually_exclusive() {
        let cancelled = super::Control::default();
        assert!(cancelled.can_cancel());
        assert!(cancelled.cancel());
        assert!(!cancelled.begin_publish());

        let published = super::Control::default();
        assert!(published.begin_publish());
        assert!(!published.cancel());
        assert!(!published.cancelled());
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_stops_and_reaps_an_active_child() {
        let control = std::sync::Arc::new(super::Control::default());
        let active = control.clone();
        let start = std::time::Instant::now();
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("started");
        let child_marker = marker.clone();
        let worker = std::thread::spawn(move || {
            let mut command = std::process::Command::new("/bin/sh");
            command
                .args([
                    "-c",
                    r#"printf started > "$1" && exec /bin/sleep 30"#,
                    "sleep-test",
                ])
                .arg(child_marker);
            active.wait_for(&mut command)
        });
        while !marker.exists() && start.elapsed() < std::time::Duration::from_secs(3) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(control.cancel());
        assert!(marker.exists());
        let error = worker.join().unwrap().unwrap_err();
        assert!(error.to_string().contains("已取消字幕生成"));
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }
    use super::*;
    use crate::library::{SubtitleEdit, load_subtitle};

    #[test]
    fn normalizes_stereo_vocals_before_recognition_and_cleans_up_on_error() {
        let Some(ffmpeg) = bgm_core::loudness::ffmpeg_path() else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let vocals = directory.path().join("vocals.wav");
        assert!(
            Command::new(&ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:sample_rate=48000:duration=0.1",
                    "-ac",
                    "2",
                    "-c:a",
                    "pcm_s16le"
                ])
                .arg(&vocals)
                .status()
                .unwrap()
                .success()
        );
        let input = std::cell::RefCell::new(None);
        let progress = std::cell::RefCell::new(Vec::new());
        let error = transcribe(
            &ffmpeg,
            &vocals,
            |stage| progress.borrow_mut().push(stage.label()),
            None,
            |wav| {
                let bytes = fs::read(&wav).unwrap();
                assert_eq!(&bytes[0..4], b"RIFF");
                assert_eq!(&bytes[8..16], b"WAVEfmt ");
                assert_eq!(u16::from_le_bytes(bytes[20..22].try_into().unwrap()), 1);
                assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), 1);
                assert_eq!(
                    u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
                    16_000
                );
                assert_eq!(u16::from_le_bytes(bytes[34..36].try_into().unwrap()), 16);
                *input.borrow_mut() = Some(wav);
                Err("模拟识别失败".into())
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("模拟识别失败"));
        assert!(!input.into_inner().unwrap().exists());
        assert!(vocals.exists());
        assert_eq!(
            progress.into_inner(),
            [
                Stage::Normalizing.label(),
                Stage::Transcribing {
                    current: 0,
                    total: 0
                }
                .label()
            ]
        );
    }

    #[test]
    fn direct_subtitles_replace_stems_and_remain_editable_after_rename() {
        let config = tempfile::tempdir().unwrap();
        let subtitles = config.path().join("subtitles");
        let audio = config.path().join("source.wav");
        fs::write(&audio, b"source audio").unwrap();
        fs::create_dir(&subtitles).unwrap();
        let mut song = Song {
            key: "epic/source".into(),
            title: "测试口播".into(),
            file_name: "source.wav".into(),
            category: "epic".into(),
            path: audio.to_string_lossy().into_owned(),
            artist: None,
            album: None,
            genre: None,
            duration_ms: Some(2000),
        };
        let old_key = song.key.clone();
        let output = config
            .path()
            .join("separations")
            .join(separation_stem(&song.key));
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join("vocals.wav"), b"previous vocals").unwrap();
        fs::write(output.join("accompaniment.wav"), b"previous accompaniment").unwrap();
        fs::write(
            output.join("separation.json"),
            json!({"key":song.key}).to_string(),
        )
        .unwrap();
        let line = SubtitleSegment {
            start: 0.25,
            end: 1.25,
            text: "测试字幕".into(),
        };
        let generated = Generated {
            artifacts: separation::Prepared::new(subtitles.clone(), song.key.clone(), &audio)
                .unwrap(),
            subtitles: PendingSubtitle {
                key: song.key.clone(),
                snapshot: current_record(&subtitles, &song.key).unwrap(),
                segments: vec![line.clone()],
            },
        };
        assert_eq!(generated.publish(&song).unwrap(), 1);
        assert!(!output.join("vocals.wav").exists());
        assert!(!output.join("accompaniment.wav").exists());
        assert!(
            separation::result_document(&subtitles, &song.key)
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read(&audio).unwrap(), b"source audio");

        song.key = "epic/renamed".into();
        song.title = "已改名".into();
        super::super::migrate_subtitle(&subtitles, &old_key, &song).unwrap();
        assert!(!output.exists());
        let edit = SubtitleEdit::open(&subtitles, &song.key).unwrap();
        assert_eq!(edit.segments(), &[line.clone()]);
        let srt = edit
            .delivery_path(super::super::SubtitleDelivery::Text(SubtitleFormat::Srt))
            .unwrap();
        let revised = SubtitleSegment {
            text: "编辑后的字幕".into(),
            ..line
        };
        edit.save_segments(vec![revised]).unwrap();
        assert!(fs::read_to_string(srt).unwrap().contains("编辑后的字幕"));
    }

    #[test]
    fn generated_records_round_trip_and_keep_later_edits() {
        let config = tempfile::tempdir().unwrap();
        let subtitles = config.path().join("subtitles");
        let staging = config.path().join("stems");
        fs::create_dir(&subtitles).unwrap();
        fs::create_dir(&staging).unwrap();
        let song = Song {
            key: "epic/source".into(),
            title: "测试歌曲".into(),
            file_name: "source.mp3".into(),
            category: "epic".into(),
            path: "/source.mp3".into(),
            artist: None,
            album: None,
            genre: None,
            duration_ms: Some(3000),
        };
        let line = SubtitleSegment {
            start: 0.25,
            end: 1.25,
            text: "测试字幕".into(),
        };
        let prepare = || PendingSubtitle {
            key: song.key.clone(),
            snapshot: current_record(&subtitles, &song.key).unwrap(),
            segments: vec![line.clone()],
        };
        prepare()
            .stage(
                &subtitles,
                &staging,
                &staging,
                &song,
                Some(("UVR", "Inst HQ 3")),
            )
            .unwrap()
            .publish()
            .unwrap();
        assert_eq!(
            load_subtitle(&subtitles, &song.key).unwrap(),
            Some(vec![line.clone()])
        );
        let (path, stored) = current_record(&subtitles, &song.key).unwrap().unwrap();
        assert_eq!(
            path.file_name().unwrap(),
            format!("{}.json", separation_stem(&song.key)).as_str()
        );
        assert_eq!(stored["vocalsPath"], json!(staging.join("vocals.wav")));
        assert_eq!(
            stored["accompanimentPath"],
            json!(staging.join("accompaniment.wav"))
        );
        assert_eq!(stored["srtPath"], json!(staging.join("subtitles.srt")));
        assert_eq!(stored["lrcPath"], json!(staging.join("subtitles.lrc")));
        assert!(
            fs::read_to_string(staging.join("subtitles.srt"))
                .unwrap()
                .contains("00:00:00,250")
        );
        assert!(
            fs::read_to_string(staging.join("subtitles.lrc"))
                .unwrap()
                .starts_with("[ar:]\n[ti:测试歌曲]\n")
        );

        let stale = prepare();
        let editor = SubtitleEdit::open(&subtitles, &song.key).unwrap();
        let mut edited = line;
        edited.text = "手动修改".into();
        editor.save_segments(vec![edited.clone()]).unwrap();
        let original = fs::read(&path).unwrap();
        let attempted = stale.stage(
            &subtitles,
            &staging,
            &staging,
            &song,
            Some(("UVR", "Inst HQ 3")),
        );
        assert!(attempted.is_err());
        assert_eq!(fs::read(path).unwrap(), original);
        assert_eq!(
            load_subtitle(&subtitles, &song.key).unwrap(),
            Some(vec![edited])
        );
    }
}
