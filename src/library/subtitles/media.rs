//! 将字幕素材中的视频与额外音频容器转换成曲库支持的音频。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, ensure};
use tempfile::TempDir;

const MEDIA_EXTENSIONS: [&str; 23] = [
    "aac", "wma", "opus", "aiff", "caf", "amr", "mp4", "mov", "mkv", "webm", "m4v", "avi", "flv",
    "ts", "mpg", "mpeg", "wmv", "3gp", "ogv", "vob", "m2ts", "asf", "rmvb",
];

pub(crate) struct SubtitleMedia {
    scratch: Option<TempDir>,
    pub files: Vec<PathBuf>,
    pub failures: Vec<String>,
}

impl SubtitleMedia {
    pub(crate) fn prepare(paths: Vec<PathBuf>) -> Self {
        let mut media = Self {
            scratch: None,
            files: Vec::with_capacity(paths.len()),
            failures: Vec::new(),
        };
        for path in paths {
            match media.prepare_file(&path) {
                Ok(file) => media.files.push(file),
                Err(error) => media
                    .failures
                    .push(format!("{}：{error:#}", path.display())),
            }
        }
        media
    }

    fn prepare_file(&mut self, source: &Path) -> Result<PathBuf> {
        let filename = source
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if bgm_core::library::has_audio_extension(filename) {
            return Ok(source.to_path_buf());
        }
        let extension = source
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        ensure!(
            MEDIA_EXTENSIONS.contains(&extension.as_str()),
            "不支持的音视频格式"
        );
        ensure!(source.is_file(), "源文件不存在或不是普通文件");
        let ffmpeg = bgm_core::loudness::ffmpeg_path().context("提取音轨需要 FFmpeg")?;
        if self.scratch.is_none() {
            self.scratch = Some(tempfile::tempdir().context("无法创建音轨暂存目录")?);
        }
        let scratch = self.scratch.as_ref().context("找不到音轨暂存目录")?;
        let directory = scratch.path().join(self.files.len().to_string());
        fs::create_dir_all(&directory)?;
        let stem: String = source
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::trim)
            .filter(|stem| !stem.is_empty())
            .unwrap_or("media")
            .chars()
            .take(60)
            .collect();
        let target = directory.join(format!("{stem}.m4a"));
        let output = Command::new(ffmpeg)
            .args([
                "-nostdin",
                "-y",
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-i",
            ])
            .arg(source.canonicalize()?)
            .args([
                "-map",
                "0:a:0",
                "-vn",
                "-c:a",
                "aac",
                "-b:a",
                "160k",
                "-movflags",
                "+faststart",
            ])
            .arg(&target)
            .output()
            .context("无法启动 FFmpeg")?;
        ensure!(
            output.status.success(),
            "音轨提取失败：{}",
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(400)
                .collect::<String>()
        );
        ensure!(fs::metadata(&target)?.len() > 44, "提取后的音轨为空");
        Ok(target)
    }
}
