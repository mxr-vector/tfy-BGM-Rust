//! 跨版本以声搜声：内置 CLAP HTSAT 音频嵌入与推理。
//!
//! 模型与 ONNX Runtime 动态库随安装包分发，不联网、不上传音频。
//! 推理进程内执行，结果只用于本机曲库检索。

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Read;
use std::num::{NonZeroU16, NonZeroU32};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use bgm_core::audio_embedding::{
    self, EMBEDDING_DIM, FRAMES, MEL_BINS, SAMPLE_RATE, WINDOW_SAMPLES,
};
use ort::session::Session;
use ort::value::Tensor;
use rodio::{Decoder, buffer::SamplesBuffer, source::UniformSourceIterator};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub const MODEL_ID: &str = "clap-htsat-unfused";
/// 模型目录名；ASR 模型扫描会跳过它。
pub const DIR_NAME: &str = "sound-embedding";
/// 每首曲目生成几个 10 秒声纹窗口；窗口位置在有效时长内均匀分布。
const TRACK_WINDOWS: usize = 4;
/// 查询录音最多取几个窗口；5–30 秒的麦克风片段通常 1–3 个。
const QUERY_WINDOWS: usize = 3;
/// 自动回填时，单库新增声纹超过该数量就要求用户手动「生成声纹」。
pub const AUTO_EMBED_LIMIT: usize = 50;

const MODEL_FILE: &str = "audio_model_quantized.onnx";
const MODEL_BYTES: u64 = 34_301_667;
const MODEL_SHA256: &str = "3fcff2c8824e7bcb83a983f2a49edab3b60cbcf4872ac70efee517355173bd1f";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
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
    paused: AtomicBool,
}

impl SoundEmbedding {
    pub fn new() -> Self {
        Self {
            model_dir: resolve_model_dir(),
            ort_lib: resolve_ort_lib(),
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
        verify_runtime_arch(path).err()
    }

    pub fn status(&self) -> Status {
        let installed = self.installed();
        let size_bytes = self
            .model_dir
            .as_deref()
            .map(model_size)
            .unwrap_or_default();
        let error = if !installed {
            Some("未找到内置声纹模型，请重新安装完整版本".to_owned())
        } else {
            self.ort_issue()
        };
        Status {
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
    pub fn embed_track(&self, path: &Path) -> Result<Vec<(u32, Vec<f32>)>, String> {
        let duration_ms = bgm_core::tags::read_tags(path).duration_ms;
        let offsets =
            audio_embedding::window_offsets_ms(duration_ms.unwrap_or(10_000), TRACK_WINDOWS);
        let (windows, applied) = self.decode_windows(path, &offsets)?;
        if windows.is_empty() {
            return Err("没有可解码的音频窗口".to_owned());
        }
        let features: Vec<_> = windows.iter().map(|window| logmel(window)).collect();
        let vectors = self.embed_features(&features)?;
        Ok(applied.into_iter().zip(vectors).collect())
    }

    /// 为查询音频生成声纹窗口；短片段 1 个、长片段最多 3 个。
    pub fn embed_query(&self, path: &Path) -> Result<Vec<Vec<f32>>, String> {
        match bgm_core::tags::read_tags(path).duration_ms {
            Some(duration) => {
                let count = ((duration as usize).div_ceil(10_000)).clamp(1, QUERY_WINDOWS);
                let offsets = audio_embedding::window_offsets_ms(duration, count);
                let (windows, _) = self.decode_windows(path, &offsets)?;
                let features: Vec<_> = windows.iter().map(|window| logmel(window)).collect();
                self.embed_features(&features)
            }
            // 麦克风临时文件可能没有可解析标签：最多解码 30 秒后自行切窗。
            None => {
                let samples = self.decode_range(path, 30)?;
                Ok(self.embed_samples(&samples)?)
            }
        }
    }

    /// 为内存中的录音生成声纹窗口。
    pub fn embed_recording(&self, rate: NonZeroU32, mono: &[f32]) -> Result<Vec<Vec<f32>>, String> {
        let source = SamplesBuffer::new(NonZeroU16::MIN, rate, mono.to_vec());
        let samples: Vec<f32> =
            UniformSourceIterator::new(source, NonZeroU16::MIN, embedding_rate()).collect();
        self.embed_samples(&samples)
    }

    fn embed_samples(&self, samples: &[f32]) -> Result<Vec<Vec<f32>>, String> {
        if samples.is_empty() {
            return Err("音频片段没有可用的采样".to_owned());
        }
        let duration = samples.len() as u32 * 1000 / SAMPLE_RATE;
        let count = ((duration as usize).div_ceil(10_000)).clamp(1, QUERY_WINDOWS);
        let mut features = Vec::new();
        for offset in audio_embedding::window_offsets_ms(duration, count) {
            let start = offset as usize * SAMPLE_RATE as usize / 1000;
            let end = (start + WINDOW_SAMPLES).min(samples.len());
            if start >= end {
                break;
            }
            features.push(logmel(&samples[start..end]));
        }
        self.embed_features(&features)
    }

    /// 流式解码音频并只保留窗口内的 48 kHz 单声道采样。
    ///
    /// 窗口按起点升序重叠排列：读取到当前窗口末尾后丢弃其之前的采样，
    /// 缓冲峰值因此只有一个窗口的长度。
    fn decode_windows(
        &self,
        path: &Path,
        offsets: &[u32],
    ) -> Result<(Vec<Vec<f32>>, Vec<u32>), String> {
        let mut samples = open_samples(path)?;
        let mut windows = Vec::with_capacity(offsets.len());
        let mut applied = Vec::with_capacity(offsets.len());
        let mut buffer: VecDeque<f32> = VecDeque::with_capacity(WINDOW_SAMPLES);
        let mut buffer_start = 0usize;
        let mut position = 0usize;
        for &offset in offsets {
            let start = offset as usize * SAMPLE_RATE as usize / 1000;
            let end = start + WINDOW_SAMPLES;
            while buffer_start < start && !buffer.is_empty() {
                buffer.pop_front();
                buffer_start += 1;
            }
            while position < end {
                if position % 48_000 == 0 && self.is_cancelled() {
                    return Err("已取消声纹生成".to_owned());
                }
                let Some(sample) = samples.next() else {
                    break;
                };
                buffer.push_back(sample);
                position += 1;
            }
            if position <= start || buffer.is_empty() {
                break;
            }
            windows.push(buffer.iter().take(WINDOW_SAMPLES).copied().collect());
            applied.push(offset);
        }
        Ok((windows, applied))
    }

    fn decode_range(&self, path: &Path, seconds: usize) -> Result<Vec<f32>, String> {
        let mut samples = open_samples(path)?;
        let limit = seconds * SAMPLE_RATE as usize;
        let mut collected = Vec::new();
        while collected.len() < limit {
            if collected.len() % 48_000 == 0 && self.is_cancelled() {
                return Err("已取消声纹生成".to_owned());
            }
            let Some(sample) = samples.next() else {
                break;
            };
            collected.push(sample);
        }
        if collected.is_empty() {
            return Err("无法解码音频".to_owned());
        }
        Ok(collected)
    }

    fn embed_features(&self, features: &[Vec<f32>]) -> Result<Vec<Vec<f32>>, String> {
        if features.is_empty() {
            return Ok(Vec::new());
        }
        if features
            .iter()
            .any(|feature| feature.len() != FRAMES * MEL_BINS)
        {
            return Err("声纹特征维度不完整".to_owned());
        }
        let count = features.len();
        let mut input = Vec::with_capacity(count * FRAMES * MEL_BINS);
        for feature in features {
            input.extend_from_slice(feature);
        }
        let mut guard = self
            .runtime
            .lock()
            .map_err(|_| "声纹会话已失效".to_owned())?;
        if guard.is_none() {
            *guard = Some(self.create_runtime()?);
        }
        let runtime = guard.as_mut().expect("runtime initialized");
        let tensor = Tensor::from_array(([count, 1, FRAMES, MEL_BINS], input.into_boxed_slice()))
            .map_err(|error| format!("创建声纹输入张量失败：{error}"))?;
        let outputs = runtime
            .session
            .run(ort::inputs!["input_features" => tensor])
            .map_err(|error| format!("声纹推理失败：{error}"))?;
        let (_, values) = outputs["audio_embeds"]
            .try_extract_tensor::<f32>()
            .map_err(|error| format!("读取声纹输出失败：{error}"))?;
        if values.len() != count * EMBEDDING_DIM {
            return Err(format!("声纹输出维度异常：{}", values.len()));
        }
        let mut vectors = Vec::with_capacity(count);
        for chunk in values.as_chunks::<EMBEDDING_DIM>().0 {
            let mut vector = chunk.to_vec();
            audio_embedding::normalize_l2(&mut vector);
            vectors.push(vector);
        }
        Ok(vectors)
    }

    fn create_runtime(&self) -> Result<Runtime, String> {
        let model_dir = self.model_dir.as_deref().ok_or("未找到内置声纹模型")?;
        let ort_lib = self.ort_lib.as_deref().ok_or("缺少 onnxruntime 运行库")?;
        verify_runtime_arch(ort_lib)?;
        let model_path = model_dir.join(MODEL_FILE);
        verify_model(&model_path)?;
        let environment = environment(ort_lib)?;
        let threads = std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(4)
            .min(4);
        let session = Session::builder(&environment)
            .map_err(|error| format!("创建声纹会话失败：{error}"))?
            .with_intra_threads(threads)
            .map_err(|error| format!("设置声纹线程数失败：{error}"))?
            .commit_from_file(&model_path)
            .map_err(|error| format!("加载声纹模型失败（{}）：{error}", model_path.display()))?;
        Ok(Runtime {
            _environment: environment,
            session,
        })
    }
}

impl Default for SoundEmbedding {
    fn default() -> Self {
        Self::new()
    }
}

fn logmel(window: &[f32]) -> Vec<f32> {
    audio_embedding::logmel(window)
}

fn embedding_rate() -> NonZeroU32 {
    NonZeroU32::new(SAMPLE_RATE).expect("48 kHz")
}

fn open_samples(path: &Path) -> Result<impl Iterator<Item = f32>, String> {
    let file = File::open(path).map_err(|error| format!("无法打开音频：{error}"))?;
    let source = Decoder::try_from(file).map_err(|error| format!("无法解码音频：{error}"))?;
    Ok(UniformSourceIterator::new(
        source,
        NonZeroU16::MIN,
        embedding_rate(),
    ))
}

/// ONNX Runtime 每个进程只允许一个环境，因此环境在首次成功后缓存到进程级。
fn environment(ort_lib: &Path) -> Result<ort::environment::Environment, String> {
    static ENVIRONMENT: OnceLock<Mutex<Option<ort::environment::Environment>>> = OnceLock::new();
    let cell = ENVIRONMENT.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().map_err(|_| "声纹环境已失效".to_owned())?;
    if let Some(environment) = guard.as_ref() {
        return Ok(environment.clone());
    }
    let environment = ort::init_from(ort_lib)
        .map_err(|error| format!("加载 onnxruntime 失败（{}）：{error}", ort_lib.display()))?
        .with_name("tfy-bgm-clap")
        .build()
        .map_err(|error| format!("初始化 onnxruntime 失败：{error}"))?;
    *guard = Some(environment.clone());
    Ok(environment)
}

fn model_files_ok(dir: &Path) -> bool {
    dir.is_dir()
        && dir.join("config.json").is_file()
        && dir.join("preprocessor_config.json").is_file()
        && fs::metadata(dir.join(MODEL_FILE))
            .map(|meta| meta.len() == MODEL_BYTES)
            .unwrap_or(false)
}

fn model_size(dir: &Path) -> u64 {
    [MODEL_FILE, "config.json", "preprocessor_config.json"]
        .iter()
        .filter_map(|name| fs::metadata(dir.join(name)).ok())
        .map(|meta| meta.len())
        .sum()
}

fn verify_model(path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|error| format!("读取声纹模型失败：{error}"))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = format!("{:x}", hasher.finalize());
    if digest != MODEL_SHA256 {
        return Err("声纹模型校验失败，文件可能已损坏".to_owned());
    }
    Ok(())
}

/// 应用包的资源目录；开发运行时回退到仓库根目录。
fn resources_dir() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let contents = executable.parent()?.parent()?;
    contents
        .ends_with("Contents")
        .then(|| contents.join("Resources"))
}

fn resolve_model_dir() -> Option<PathBuf> {
    let relative = Path::new(DIR_NAME).join(MODEL_ID);
    if let Some(resources) = resources_dir() {
        let path = resources.join(&relative);
        if model_files_ok(&path) {
            return Some(path);
        }
    }
    if let Ok(executable) = std::env::current_exe()
        && let Some(parent) = executable.parent()
    {
        let path = parent.join(&relative);
        if model_files_ok(&path) {
            return Some(path);
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("models")
        .join(&relative);
    model_files_ok(&path).then_some(path)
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
    "libonnxruntime.dylib"
}

fn resolve_ort_lib() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("ORT_DYLIB_PATH") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let arch = ort_arch()?;
    let name = ort_lib_name();
    let mut candidates = Vec::new();
    if let Ok(executable) = std::env::current_exe()
        && let Some(parent) = executable.parent()
    {
        candidates.push(parent.join("ort").join(arch).join(name));
        candidates.push(parent.join("ort").join(name));
        candidates.push(parent.join(name));
    }
    if let Some(resources) = resources_dir() {
        candidates.push(resources.join("ort").join(arch).join(name));
        candidates.push(resources.join("ort").join(name));
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/ort");
    candidates.push(root.join(arch).join(name));
    candidates.push(root.join(name));
    candidates.into_iter().find(|path| path.is_file())
}

/// 校验动态库的目标架构，避免把 x64 运行库装进 ARM64 包后直到加载才失败。
fn verify_runtime_arch(path: &Path) -> Result<(), String> {
    let expected = ort_arch().ok_or("当前架构不支持 onnxruntime")?;
    let mut file =
        fs::File::open(path).map_err(|error| format!("无法读取 onnxruntime：{error}"))?;
    let mut header = [0_u8; 8192];
    let read = file
        .read(&mut header)
        .map_err(|error| format!("读取 onnxruntime 失败：{error}"))?;
    let actual = mach_o_arch(&header[..read]).ok_or("onnxruntime 不是有效的 Mach-O 文件")?;
    if actual != expected {
        return Err(format!(
            "onnxruntime 架构不匹配：需要 {expected}，实际 {actual}"
        ));
    }
    Ok(())
}

/// 读取 Mach-O 头部的架构：支持瘦二进制与胖二进制。
fn mach_o_arch(header: &[u8]) -> Option<&'static str> {
    if header.len() < 8 {
        return None;
    }
    let magic = u32::from_be_bytes(header[..4].try_into().ok()?);
    match magic {
        0xCAFE_BABE => {
            let count = u32::from_be_bytes(header[4..8].try_into().ok()?) as usize;
            (0..count.min(16)).find_map(|index| {
                let offset = 8 + index * 20;
                let cputype = u32::from_be_bytes(header.get(offset..offset + 4)?.try_into().ok()?);
                cputype_arch(cputype)
            })
        }
        0xCFFA_EDFE => cputype_arch(u32::from_le_bytes(header[4..8].try_into().ok()?)),
        0xFEED_FACF => cputype_arch(u32::from_be_bytes(header[4..8].try_into().ok()?)),
        _ => None,
    }
}

fn cputype_arch(cputype: u32) -> Option<&'static str> {
    match cputype {
        0x0100_0007 => Some("x64"),
        0x0100_000C => Some("arm64"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mach_o_headers_report_their_architecture() {
        let mut arm64 = vec![0xCF, 0xFA, 0xED, 0xFE];
        arm64.extend_from_slice(&0x0100_000Cu32.to_le_bytes());
        assert_eq!(mach_o_arch(&arm64), Some("arm64"));
        let mut x64 = vec![0xCF, 0xFA, 0xED, 0xFE];
        x64.extend_from_slice(&0x0100_0007u32.to_le_bytes());
        assert_eq!(mach_o_arch(&x64), Some("x64"));
        let mut fat = vec![0xCA, 0xFE, 0xBA, 0xBE];
        fat.extend_from_slice(&1u32.to_be_bytes());
        fat.extend_from_slice(&0x0100_000Cu32.to_be_bytes());
        fat.extend_from_slice(&[0; 16]);
        assert_eq!(mach_o_arch(&fat), Some("arm64"));
        assert_eq!(mach_o_arch(b"not mach-o"), None);
        assert_eq!(mach_o_arch(&[0xCF, 0xFA]), None);
    }

    #[test]
    fn bundled_model_and_runtime_are_resolved_from_the_repository() {
        let embedding = SoundEmbedding::new();
        let status = embedding.status();
        assert!(status.installed, "{status:?}");
        assert!(status.ready, "{status:?}");
        assert_eq!(status.size_bytes, MODEL_BYTES + 699 + 541);
        assert!(embedding.model_dir.is_some());
        assert!(embedding.ort_lib.is_some());
    }

    /// 真实推理验收：加载内置模型并为一段合成音频生成声纹。
    #[test]
    fn embeds_a_synthetic_clip_with_the_bundled_model() {
        let embedding = SoundEmbedding::new();
        let rate = NonZeroU32::new(SAMPLE_RATE).unwrap();
        let samples: Vec<f32> = (0..SAMPLE_RATE as usize * 12)
            .map(|index| (index as f32 * 0.05).sin() * 0.3)
            .collect();
        let vectors = embedding.embed_recording(rate, &samples).unwrap();
        assert_eq!(vectors.len(), 2);
        for vector in &vectors {
            assert_eq!(vector.len(), EMBEDDING_DIM);
            let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
            assert!((norm - 1.0).abs() < 1e-3, "norm={norm}");
        }
        assert!(embedding.is_cancelled() == false);
        embedding.cancel();
        assert!(embedding.is_cancelled());
        assert!(embedding.is_paused());
        embedding.resume();
        assert!(!embedding.is_cancelled());
        assert!(!embedding.is_paused());
    }
}
