//! 跨版本以声搜声：内置 CLAP HTSAT 音频嵌入与推理。
//!
//! 模型与 ONNX Runtime 动态库随安装包/绿色版分发，不联网、不上传音频。
//! 推理进程内执行，结果只用于本机曲库检索。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use bgm_core::audio_embedding::{
    self, EMBEDDING_DIM, FRAMES, MEL_BINS, SAMPLE_RATE, WINDOW_SAMPLES,
};
use bgm_core::audio_index::EmbeddingWindows;
use bgm_core::process::command;
use ort::session::Session;
use ort::value::Tensor;
use parking_lot::Mutex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::path::BaseDirectory;
use tauri::{AppHandle, Manager};

pub const MODEL_ID: &str = "clap-htsat-unfused";
/// 模型根目录下的子目录名；ASR 模型扫描会跳过它。
pub const DIR_NAME: &str = "sound-embedding";
/// 每首曲目生成几个 10 秒声纹窗口；窗口位置在有效时长内均匀分布。
const TRACK_WINDOWS: usize = 4;
/// 查询录音最多取几个窗口；5–30 秒的麦克风片段通常 1–3 个。
const QUERY_WINDOWS: usize = 3;
/// 自动同步时，单库新增声纹超过该数量就要求用户手动「更新索引」，
/// 避免升级索引格式后静默对整库跑推理。
const AUTO_EMBED_LIMIT: usize = 50;

const MODEL_FILE: &str = "audio_model_quantized.onnx";
const MODEL_BYTES: u64 = 34_301_667;
const MODEL_SHA256: &str = "3fcff2c8824e7bcb83a983f2a49edab3b60cbcf4872ac70efee517355173bd1f";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundEmbeddingStatus {
    pub installed: bool,
    pub ready: bool,
    pub path: Option<String>,
    pub size_bytes: u64,
    pub error: Option<String>,
}

struct Runtime {
    _environment: ort::environment::Environment,
    session: Session,
}

/// 内置模型路径 + 延迟加载的 ORT 会话。
pub struct SoundEmbedding {
    model_dir: Option<PathBuf>,
    ort_lib: Option<PathBuf>,
    runtime: Mutex<Option<Runtime>>,
    cancelled: AtomicBool,
    /// 用户暂停自动回填：取消本轮后保持为真，直到手动「生成声纹」显式继续。
    /// 与 `cancelled` 分开，避免兜底扫描把刚取消的整库回填重新拉起来。
    paused: AtomicBool,
}

impl SoundEmbedding {
    pub fn new(app: &AppHandle) -> Self {
        let model_dir = resolve_model_dir(app);
        let ort_lib = resolve_ort_lib(app);
        Self {
            model_dir,
            ort_lib,
            runtime: Mutex::new(None),
            cancelled: AtomicBool::new(false),
            paused: AtomicBool::new(false),
        }
    }

    pub fn installed(&self) -> bool {
        self.model_dir.as_deref().is_some_and(model_files_ok)
    }

    pub fn ready(&self) -> bool {
        self.installed() && self.ort_issue().is_none()
    }

    /// 运行库不可用的具体原因；`None` 表示当前架构的运行库存在且架构匹配。
    fn ort_issue(&self) -> Option<String> {
        let Some(arch) = ort_arch() else {
            return Some(format!(
                "当前架构 {} 暂不支持跨版本声纹",
                std::env::consts::ARCH
            ));
        };
        let Some(path) = self.ort_lib.as_deref() else {
            return Some(format!(
                "当前安装未包含 {arch} 版 onnxruntime，跨版本声纹不可用"
            ));
        };
        verify_runtime_arch(path)
            .err()
            .map(|error| format!("{error:#}"))
    }

    pub fn status(&self) -> SoundEmbeddingStatus {
        let installed = self.installed();
        let size_bytes = self
            .model_dir
            .as_deref()
            .map(model_size)
            .unwrap_or_default();
        let ort_issue = if installed { self.ort_issue() } else { None };
        let error = if !installed {
            Some("未找到内置声纹模型，请重新安装完整版本".to_owned())
        } else {
            ort_issue
        };
        SoundEmbeddingStatus {
            installed,
            ready: installed && error.is_none(),
            path: self
                .model_dir
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            size_bytes,
            error,
        }
    }

    pub fn cancel(&self) {
        // 取消本轮，并暂停后续自动回填；只有 resume() 会解除暂停。
        self.cancelled.store(true, Ordering::SeqCst);
        self.paused.store(true, Ordering::SeqCst);
    }

    /// 用户明确继续（手动「生成声纹」）：解除暂停并开始新一轮。
    pub fn resume(&self) {
        self.cancelled.store(false, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
    }

    pub fn reset_cancel(&self) {
        self.cancelled.store(false, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// 为曲目生成多窗声纹；返回 `(窗口起点毫秒, 512 维向量)`。
    pub fn embed_track(
        &self,
        ffmpeg: &Path,
        path: &str,
        duration_ms: Option<u32>,
    ) -> Result<EmbeddingWindows> {
        let offsets =
            audio_embedding::window_offsets_ms(duration_ms.unwrap_or(10_000), TRACK_WINDOWS);
        let source = Path::new(path);
        let mut features = Vec::new();
        let mut applied_offsets = Vec::new();
        let mut last_error: Option<anyhow::Error> = None;
        for offset in offsets {
            match decode_window(ffmpeg, source, offset) {
                Ok(samples) => {
                    features.push(audio_embedding::logmel(&samples));
                    applied_offsets.push(offset);
                }
                Err(error) => last_error = Some(error),
            }
        }
        if features.is_empty() {
            return Err(last_error.unwrap_or_else(|| anyhow!("没有可解码的音频窗口")));
        }
        let vectors = self.embed_features(&features)?;
        Ok(applied_offsets.into_iter().zip(vectors).collect())
    }

    /// 为查询音频生成声纹窗口；短片段 1 个、长片段最多 3 个。
    pub fn embed_query(&self, ffmpeg: &Path, path: &Path) -> Result<Vec<Vec<f32>>> {
        let duration_ms = bgm_core::tags::read_tags(path).duration_ms;
        match duration_ms {
            Some(duration) => {
                let count = ((duration as usize).div_ceil(10_000)).clamp(1, QUERY_WINDOWS);
                let offsets = audio_embedding::window_offsets_ms(duration, count);
                let mut features = Vec::new();
                for offset in offsets {
                    let samples = decode_window(ffmpeg, path, offset)?;
                    features.push(audio_embedding::logmel(&samples));
                }
                self.embed_features(&features)
            }
            None => {
                // 麦克风临时文件可能没有可解析标签：最多解码 30 秒后自行切窗。
                let samples = decode_range(ffmpeg, path, 0, 30)?;
                let duration = samples.len() as u32 * 1000 / SAMPLE_RATE;
                let count = ((duration as usize).div_ceil(10_000)).clamp(1, QUERY_WINDOWS);
                let offsets = audio_embedding::window_offsets_ms(duration, count);
                let mut features = Vec::new();
                for offset in offsets {
                    let start = offset as usize * SAMPLE_RATE as usize / 1000;
                    let end = (start + WINDOW_SAMPLES).min(samples.len());
                    features.push(audio_embedding::logmel(&samples[start..end]));
                }
                self.embed_features(&features)
            }
        }
    }

    fn embed_features(&self, features: &[Vec<f32>]) -> Result<Vec<Vec<f32>>> {
        if features.is_empty() {
            return Ok(Vec::new());
        }
        if features
            .iter()
            .any(|feature| feature.len() != FRAMES * MEL_BINS)
        {
            bail!("声纹特征维度不完整");
        }
        let count = features.len();
        let mut input = Vec::with_capacity(count * FRAMES * MEL_BINS);
        for feature in features {
            input.extend_from_slice(feature);
        }
        let mut guard = self.runtime.lock();
        if guard.is_none() {
            *guard = Some(self.create_runtime()?);
        }
        let runtime = guard.as_mut().expect("runtime initialized");
        let tensor = Tensor::from_array(([count, 1, FRAMES, MEL_BINS], input.into_boxed_slice()))
            .map_err(|error| anyhow!("创建声纹输入张量失败：{error}"))?;
        let outputs = runtime
            .session
            .run(ort::inputs!["input_features" => tensor])
            .map_err(|error| anyhow!("声纹推理失败：{error}"))?;
        let (_, values) = outputs["audio_embeds"]
            .try_extract_tensor::<f32>()
            .map_err(|error| anyhow!("读取声纹输出失败：{error}"))?;
        if values.len() != count * EMBEDDING_DIM {
            bail!("声纹输出维度异常：{}", values.len());
        }
        let mut vectors = Vec::with_capacity(count);
        for chunk in values.as_chunks::<EMBEDDING_DIM>().0 {
            let mut vector = chunk.to_vec();
            audio_embedding::normalize_l2(&mut vector);
            vectors.push(vector);
        }
        Ok(vectors)
    }

    fn create_runtime(&self) -> Result<Runtime> {
        let model_dir = self
            .model_dir
            .as_deref()
            .ok_or_else(|| anyhow!("未找到内置声纹模型"))?;
        let ort_lib = self
            .ort_lib
            .as_deref()
            .ok_or_else(|| anyhow!("缺少 onnxruntime 运行库"))?;
        verify_runtime_arch(ort_lib)?;
        let model_path = model_dir.join(MODEL_FILE);
        verify_model(&model_path)?;
        let environment = environment(ort_lib)?;
        let threads = std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(4)
            .min(4);
        let session = Session::builder(&environment)
            .map_err(|error| anyhow!("创建声纹会话失败：{error}"))?
            .with_intra_threads(threads)
            .map_err(|error| anyhow!("设置声纹线程数失败：{error}"))?
            .commit_from_file(&model_path)
            .map_err(|error| anyhow!("加载声纹模型失败（{}）：{error}", model_path.display()))?;
        Ok(Runtime {
            _environment: environment,
            session,
        })
    }
}

/// ONNX Runtime 每个进程只允许一个环境（`ort` 用静态 `CURRENT_ENV` 去重），
/// 因此环境在首次成功后缓存到进程级，供所有 `SoundEmbedding` 实例共用。
///
/// 环境必须在会话创建之前就落进缓存：否则会话加载失败（模型被占用等）会丢掉
/// 唯一可用的环境，此后每次重试都只剩「only one environment is allowed」的假错误。
fn environment(ort_lib: &Path) -> Result<ort::environment::Environment> {
    static ENVIRONMENT: parking_lot::Mutex<Option<ort::environment::Environment>> =
        parking_lot::Mutex::new(None);
    let mut guard = ENVIRONMENT.lock();
    if let Some(environment) = guard.as_ref() {
        return Ok(environment.clone());
    }
    let environment = ort::init_from(ort_lib.to_string_lossy().to_string())
        .map_err(|error| anyhow!("加载 onnxruntime 失败（{}）：{error}", ort_lib.display()))?
        .with_name("tfy-bgm-clap")
        .build()
        .map_err(|error| anyhow!("初始化 onnxruntime 失败：{error}"))?;
    *guard = Some(environment.clone());
    Ok(environment)
}

fn model_files_ok(dir: &Path) -> bool {
    dir.is_dir()
        && dir.join("config.json").is_file()
        && dir.join("preprocessor_config.json").is_file()
        && std::fs::metadata(dir.join(MODEL_FILE))
            .map(|meta| meta.len() == MODEL_BYTES)
            .unwrap_or(false)
}

fn model_size(dir: &Path) -> u64 {
    [
        "audio_model_quantized.onnx",
        "config.json",
        "preprocessor_config.json",
    ]
    .iter()
    .filter_map(|name| std::fs::metadata(dir.join(name)).ok())
    .map(|meta| meta.len())
    .sum()
}

fn verify_model(path: &Path) -> Result<()> {
    let bytes =
        std::fs::read(path).with_context(|| format!("读取声纹模型失败：{}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = format!("{:x}", hasher.finalize());
    if digest != MODEL_SHA256 {
        bail!("声纹模型校验失败，文件可能已损坏");
    }
    Ok(())
}

fn resolve_model_dir(app: &AppHandle) -> Option<PathBuf> {
    let relative = Path::new("models").join(DIR_NAME).join(MODEL_ID);
    if let Ok(path) = app.path().resolve(&relative, BaseDirectory::Resource)
        && model_files_ok(&path)
    {
        return Some(path);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let path = parent.join(&relative);
        if model_files_ok(&path) {
            return Some(path);
        }
    }
    #[cfg(debug_assertions)]
    {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../models")
            .join(DIR_NAME)
            .join(MODEL_ID);
        if model_files_ok(&path) {
            return Some(path);
        }
    }
    None
}

/// 当前平台对应的 ONNX Runtime 目录名；未支持的架构返回 `None`。
fn ort_arch() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Some("x64"),
        "aarch64" => Some("arm64"),
        _ => None,
    }
}

fn ort_lib_name() -> &'static str {
    if cfg!(windows) {
        "onnxruntime.dll"
    } else {
        "libonnxruntime.so"
    }
}

fn resolve_ort_lib(app: &AppHandle) -> Option<PathBuf> {
    if let Ok(path) = std::env::var("ORT_DYLIB_PATH") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let arch = ort_arch()?;
    let name = ort_lib_name();
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        candidates.push(parent.join("ort").join(arch).join(name));
        candidates.push(parent.join("ort").join(name));
        candidates.push(parent.join(name));
    }
    if let Ok(resource) = app.path().resource_dir() {
        candidates.push(resource.join("ort").join(arch).join(name));
        candidates.push(resource.join("ort").join(name));
    }
    #[cfg(debug_assertions)]
    {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/ort");
        candidates.push(root.join(arch).join(name));
        candidates.push(root.join(name));
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// 校验动态库的目标架构，避免把 x64 运行库装进 ARM64 包后直到加载才失败。
fn verify_runtime_arch(path: &Path) -> Result<()> {
    let expected = ort_arch().ok_or_else(|| anyhow!("当前架构不支持 onnxruntime"))?;
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("无法读取 onnxruntime：{}", path.display()))?;
    let mut header = [0_u8; 8192];
    let read = file
        .read(&mut header)
        .with_context(|| format!("读取 onnxruntime 失败：{}", path.display()))?;
    let header = &header[..read];
    let actual = if cfg!(windows) {
        if header.len() < 0x40 || &header[..2] != b"MZ" {
            bail!("onnxruntime 不是有效的 Windows PE 文件");
        }
        let offset =
            u32::from_le_bytes(header[0x3C..0x40].try_into().expect("fixed PE offset")) as usize;
        if header.len() < offset + 6 || &header[offset..offset + 4] != b"PE\0\0" {
            bail!("onnxruntime 的 PE 头不完整");
        }
        match u16::from_le_bytes(
            header[offset + 4..offset + 6]
                .try_into()
                .expect("fixed machine offset"),
        ) {
            0x8664 => "x64",
            0xAA64 => "arm64",
            _ => "unknown",
        }
    } else {
        if header.len() < 20 || &header[..4] != b"\x7fELF" {
            bail!("onnxruntime 不是有效的 ELF 文件");
        }
        match u16::from_le_bytes(header[18..20].try_into().expect("fixed ELF offset")) {
            0x3E => "x64",
            0xB7 => "arm64",
            _ => "unknown",
        }
    };
    if actual != expected {
        bail!("onnxruntime 架构不匹配：需要 {expected}，实际 {actual}");
    }
    Ok(())
}

fn decode_window(ffmpeg: &Path, source: &Path, start_ms: u32) -> Result<Vec<f32>> {
    decode_range(ffmpeg, source, start_ms, 10)
}

fn decode_range(ffmpeg: &Path, source: &Path, start_ms: u32, seconds: u32) -> Result<Vec<f32>> {
    let start = format!("{:.3}", start_ms as f64 / 1000.0);
    let duration = seconds.to_string();
    let output = command(ffmpeg)
        .args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-ss",
            &start,
            "-t",
            &duration,
            "-i",
        ])
        .arg(source)
        .args(["-vn", "-ac", "1", "-ar", "48000", "-f", "f32le", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("无法启动 ffmpeg 解码：{}", source.display()))?;
    if !output.status.success() {
        bail!(
            "音频解码失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    if output.stdout.is_empty() {
        bail!("音频窗口为空：{}", source.display());
    }
    if output.stdout.len() % 4 != 0 {
        bail!("音频解码结果不完整");
    }
    Ok(output
        .stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect())
}

/// 自动同步是否应直接补声纹：小批量增量直接补，大库回填交给用户确认。
pub fn should_embed_automatically(pending: usize, manual: bool) -> bool {
    manual || pending <= AUTO_EMBED_LIMIT
}

#[cfg(test)]
mod tests {
    use super::*;

    impl SoundEmbedding {
        fn for_test(model_dir: PathBuf, ort_lib: PathBuf) -> Self {
            Self {
                model_dir: Some(model_dir),
                ort_lib: Some(ort_lib),
                runtime: Mutex::new(None),
                cancelled: AtomicBool::new(false),
                paused: AtomicBool::new(false),
            }
        }
    }

    // Resolve tracked repository audio by manifest dir so the test runs from any
    // checkout; a missing asset fails instead of silently passing.
    fn repo_bgm_track(relative: &str) -> PathBuf {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../bgm")
            .join(relative);
        assert!(
            path.is_file(),
            "missing test audio asset: {} (tracked by git; run git checkout -- bgm/)",
            path.display()
        );
        path
    }

    #[test]
    fn cancel_pauses_automatic_backfill_until_resume() {
        let embedder = SoundEmbedding::for_test(PathBuf::new(), PathBuf::new());
        assert!(!embedder.is_paused());
        embedder.cancel();
        assert!(embedder.is_cancelled());
        assert!(embedder.is_paused());
        // Clearing the round marker must not clear the user pause.
        embedder.reset_cancel();
        assert!(!embedder.is_cancelled());
        assert!(embedder.is_paused());
        embedder.resume();
        assert!(!embedder.is_cancelled());
        assert!(!embedder.is_paused());
    }

    #[test]
    fn rejects_a_runtime_for_the_other_architecture() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let other = if cfg!(target_arch = "aarch64") {
            "x64"
        } else {
            "arm64"
        };
        let path = root
            .join("resources/ort")
            .join(other)
            .join(if cfg!(windows) {
                "onnxruntime.dll"
            } else {
                "libonnxruntime.so"
            });
        if !path.is_file() {
            return;
        }
        let error = verify_runtime_arch(&path).expect_err("mismatched arch must fail");
        assert!(format!("{error}").contains("架构不匹配"));
    }

    #[test]
    fn status_is_not_ready_for_a_mismatched_runtime() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let model_dir = root.join("../models/sound-embedding/clap-htsat-unfused");
        let other = if cfg!(target_arch = "aarch64") {
            "x64"
        } else {
            "arm64"
        };
        let path = root
            .join("resources/ort")
            .join(other)
            .join(if cfg!(windows) {
                "onnxruntime.dll"
            } else {
                "libonnxruntime.so"
            });
        if !model_dir.is_dir() || !path.is_file() {
            return;
        }
        let embedder = SoundEmbedding::for_test(model_dir, path);
        let status = embedder.status();
        assert!(status.installed);
        assert!(!status.ready);
        assert!(status.error.unwrap_or_default().contains("架构不匹配"));
    }

    /// 用仓库自带的模型与运行库跑一次真实推理，不依赖本机曲库文件；
    /// 模型输入名、输出维度变化时 CI 也能立刻发现。
    #[test]
    fn embeds_generated_audio_when_model_is_available() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let model_dir = root.join("../models/sound-embedding/clap-htsat-unfused");
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let ort_lib = root
            .join("resources/ort")
            .join(arch)
            .join(if cfg!(windows) {
                "onnxruntime.dll"
            } else {
                "libonnxruntime.so"
            });
        let Some(ffmpeg) = bgm_core::loudness::ffmpeg_path() else {
            return;
        };
        if !model_dir.is_dir() || !ort_lib.is_file() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("pink.wav");
        let output = bgm_core::process::command(&ffmpeg)
            .args([
                "-hide_banner",
                "-nostdin",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "anoisesrc=color=pink:duration=12",
            ])
            .arg(&source)
            .output()
            .unwrap();
        assert!(output.status.success());

        let embedder = SoundEmbedding::for_test(model_dir, ort_lib);
        let windows = embedder
            .embed_track(&ffmpeg, source.to_str().unwrap(), Some(12_000))
            .expect("embed generated audio");
        assert!(!windows.is_empty());
        for (_, vector) in &windows {
            assert_eq!(vector.len(), EMBEDDING_DIM);
            let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
            assert!((norm - 1.0).abs() < 1e-3, "norm={norm}");
        }
        let again = embedder
            .embed_track(&ffmpeg, source.to_str().unwrap(), Some(12_000))
            .expect("embed again");
        let similarity = audio_embedding::cosine(&windows[0].1, &again[0].1);
        assert!(similarity > 0.999, "deterministic={similarity}");
    }

    #[test]
    fn embeds_a_real_track_and_ranks_it_above_another_song() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let model_dir = root.join("../models/sound-embedding/clap-htsat-unfused");
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let ort_lib = root
            .join("resources/ort")
            .join(arch)
            .join(if cfg!(windows) {
                "onnxruntime.dll"
            } else {
                "libonnxruntime.so"
            });
        let rise = repo_bgm_track("epic/rise.mp3");
        let other = repo_bgm_track("cheerful/buttercup.mp3");
        if !model_dir.is_dir() || !ort_lib.is_file() {
            return;
        }
        let Some(ffmpeg) = bgm_core::loudness::ffmpeg_path() else {
            return;
        };
        let embedder = SoundEmbedding::for_test(model_dir, ort_lib);
        let track = embedder
            .embed_track(&ffmpeg, rise.to_str().unwrap(), Some(180_000))
            .expect("embed library track");
        assert_eq!(track.len(), TRACK_WINDOWS);
        assert!(
            track
                .iter()
                .all(|(_, vector)| vector.len() == EMBEDDING_DIM)
        );

        let best_score = |query: &[Vec<f32>]| {
            query
                .iter()
                .flat_map(|left| {
                    track
                        .iter()
                        .map(move |(_, right)| audio_embedding::cosine(left, right))
                })
                .fold(f32::NEG_INFINITY, f32::max)
        };
        let same = embedder.embed_query(&ffmpeg, &rise).expect("query rise");
        let unrelated = embedder.embed_query(&ffmpeg, &other).expect("query other");
        let same_score = best_score(&same);
        let other_score = best_score(&unrelated);
        assert!(
            same_score > other_score + 0.05,
            "same={same_score:.3} other={other_score:.3}"
        );
    }

    #[test]
    fn index_plan_apply_and_search_ranks_the_same_song() {
        use bgm_core::audio_index::{AudioIndexStore, IndexEntry, search_by_embedding};

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let model_dir = root.join("../models/sound-embedding/clap-htsat-unfused");
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let ort_lib = root
            .join("resources/ort")
            .join(arch)
            .join(if cfg!(windows) {
                "onnxruntime.dll"
            } else {
                "libonnxruntime.so"
            });
        let rise = repo_bgm_track("epic/rise.mp3");
        let other = repo_bgm_track("cheerful/buttercup.mp3");
        if !model_dir.is_dir() || !ort_lib.is_file() {
            return;
        }
        let Some(ffmpeg) = bgm_core::loudness::ffmpeg_path() else {
            return;
        };
        let embedder = SoundEmbedding::for_test(model_dir, ort_lib);

        let mut store = AudioIndexStore::default();
        for (id, path) in [("rise", &rise), ("buttercup", &other)] {
            store.entries.insert(
                id.to_owned(),
                IndexEntry {
                    id: id.to_owned(),
                    key: Some(id.to_owned()),
                    title: id.to_owned(),
                    file_name: format!("{id}.mp3"),
                    category: "test".to_owned(),
                    path: path.to_string_lossy().into_owned(),
                    size_bytes: 1,
                    modified_ms: 1,
                    duration_ms: Some(180_000),
                    bpm: None,
                    musical_key: None,
                    integrated_lufs: None,
                    peak_db: None,
                    true_peak_db: None,
                    waveform: Vec::new(),
                    fingerprint: vec![1, 2, 3],
                    embedding_model: None,
                    embedding_offsets_ms: Vec::new(),
                    embeddings: Vec::new(),
                    chroma: Vec::new(),
                    analyzed_at_ms: 0,
                    error: None,
                },
            );
        }
        let plan = store.plan_embeddings(MODEL_ID);
        assert_eq!(plan.pending(), 2);
        let results = plan
            .candidates
            .iter()
            .map(|candidate| {
                let windows = embedder
                    .embed_track(&ffmpeg, &candidate.path, candidate.duration_ms)
                    .expect("embed candidate");
                (candidate.id.clone(), windows)
            })
            .collect::<Vec<_>>();
        assert_eq!(store.apply_embeddings(MODEL_ID, results), 2);

        for (id, path) in [("rise", &rise), ("buttercup", &other)] {
            let chroma =
                bgm_core::audio_index::analyze_chroma(&ffmpeg, path).expect("analyze chroma");
            let entry = store.entries.get_mut(id).expect("entry");
            entry.chroma = chroma;
        }

        let entries: Vec<&IndexEntry> = store.entries.values().collect();
        let query = embedder.embed_query(&ffmpeg, &rise).expect("query");
        let query_chroma =
            bgm_core::audio_index::analyze_chroma(&ffmpeg, &rise).expect("query chroma");
        let matches = search_by_embedding(
            &entries,
            &query,
            Some(&query_chroma),
            &rise.to_string_lossy(),
            MODEL_ID,
            10,
            0.0,
        );
        assert_eq!(matches.first().map(|m| m.track.id.as_str()), Some("rise"));
        assert_eq!(matches.first().map(|m| m.match_kind), Some("similar"));
        assert!(
            matches.first().is_some_and(|m| m.score > 0.8),
            "chroma should separate the same song: {:?}",
            matches.first().map(|m| m.score)
        );
    }
}
