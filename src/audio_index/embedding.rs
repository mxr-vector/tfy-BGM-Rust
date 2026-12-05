//! CLAP 声纹推理和旋律复核所需的本地音频特征。

use std::fs::{self, File};
use std::num::{NonZeroU16, NonZeroU32};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bgm_core::audio_embedding::{
    self, EMBEDDING_DIM, FRAMES, MEL_BINS, SAMPLE_RATE, WINDOW_SAMPLES,
};
use bgm_core::chroma;
use ort::session::Session;
use ort::value::Tensor;
use rodio::{Decoder, Source, buffer::SamplesBuffer, source::UniformSourceIterator};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{EMBEDDING_DIR_NAME, EMBEDDING_RUNTIME_MISSING, Query, RATE};

const MODEL_ID: &str = "clap-htsat-unfused";
const MODEL_FILE: &str = "audio_model_quantized.onnx";
const MODEL_BYTES: u64 = 34_301_667;
const MODEL_SHA256: &str = "3fcff2c8824e7bcb83a983f2a49edab3b60cbcf4872ac70efee517355173bd1f";
const FULL_TRACK_SECONDS: usize = 30 * 60;
const QUERY_SECONDS: usize = 30;
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Features {
    model: String,
    pub windows: Vec<(u32, Vec<f32>)>,
    pub chroma: Vec<u8>,
}

impl Features {
    pub fn current(&self) -> bool {
        self.model == MODEL_ID
            && !self.windows.is_empty()
            && self
                .windows
                .iter()
                .all(|(_, vector)| vector.len() == EMBEDDING_DIM)
    }
}

pub(super) struct Analyzer {
    model: PathBuf,
    runtime: PathBuf,
}

impl Analyzer {
    pub fn discover() -> Result<Self, String> {
        let relative = Path::new("models")
            .join(EMBEDDING_DIR_NAME)
            .join(MODEL_ID)
            .join(MODEL_FILE);
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        let packaged_model = executable
            .parent()
            .and_then(Path::parent)
            .filter(|path| path.ends_with("Contents"))
            .map(|contents| contents.join("Resources").join(&relative));
        let source_model = Path::new(env!("CARGO_MANIFEST_DIR")).join(&relative);
        let model = packaged_model
            .into_iter()
            .chain([source_model])
            .find(|path| path.is_file())
            .ok_or("找不到 CLAP 声纹模型")?;
        let runtime = match crate::library::sherpa::detect_runtime(&executable) {
            crate::library::sherpa::RuntimeStatus::Ready { path, .. } => path,
            crate::library::sherpa::RuntimeStatus::Missing(_) => {
                return Err(EMBEDDING_RUNTIME_MISSING.into());
            }
        };
        let library_name = if cfg!(target_os = "macos") {
            "libonnxruntime.dylib"
        } else if cfg!(windows) {
            "onnxruntime.dll"
        } else {
            "libonnxruntime.so"
        };
        let runtime = runtime.with_file_name(library_name);
        if !runtime.is_file() {
            return Err("通用推理库中找不到 ONNX Runtime，仍可匹配同一录音".into());
        }
        Ok(Self { model, runtime })
    }

    pub fn prepare(&self) -> Result<(), String> {
        let mut session = SESSION.lock().map_err(|_| "声纹模型状态不可用")?;
        if session.is_none() {
            *session = Some(self.open_session()?);
        }
        Ok(())
    }

    pub fn track(&self, path: &Path, cancelled: &AtomicBool) -> Result<Features, String> {
        let duration = bgm_core::tags::read_tags(path)
            .duration_ms
            .unwrap_or(10_000)
            .min((FULL_TRACK_SECONDS * 1000) as u32);
        let windows = self.file_windows(path, duration, 4, cancelled)?;
        let audio = decode_file(path, RATE, 0, RATE as usize * FULL_TRACK_SECONDS, cancelled)?;
        let chroma = chroma::sequence(&audio, RATE);
        ensure_running(cancelled)?;
        Ok(Features {
            model: MODEL_ID.into(),
            windows,
            chroma,
        })
    }

    pub fn query(&self, query: &Query, cancelled: &AtomicBool) -> Result<Features, String> {
        let (windows, audio) = match query {
            Query::File(path) => {
                let audio =
                    decode_file(path, RATE, 0, RATE as usize * FULL_TRACK_SECONDS, cancelled)?;
                let duration = (audio.len() * 1000 / RATE as usize) as u32;
                let windows = self.file_windows(
                    path,
                    duration,
                    duration.div_ceil(10_000).clamp(1, 3) as usize,
                    cancelled,
                )?;
                (windows, audio)
            }
            Query::Recording { rate, mono } => {
                let at_48k = convert(
                    SamplesBuffer::new(NonZeroU16::MIN, *rate, mono.clone()),
                    SAMPLE_RATE,
                    SAMPLE_RATE as usize * QUERY_SECONDS,
                    cancelled,
                )?;
                let duration = (at_48k.len() * 1000 / SAMPLE_RATE as usize) as u32;
                let offsets = audio_embedding::window_offsets_ms(
                    duration,
                    duration.div_ceil(10_000).clamp(1, 3) as usize,
                );
                let features = offsets
                    .iter()
                    .map(|&ms| {
                        let start = ms as usize * SAMPLE_RATE as usize / 1000;
                        let end = (start + WINDOW_SAMPLES).min(at_48k.len());
                        audio_embedding::logmel(&at_48k[start..end])
                    })
                    .collect();
                let windows = self.infer(offsets, features, cancelled)?;
                let audio = convert(
                    SamplesBuffer::new(NonZeroU16::MIN, *rate, mono.clone()),
                    RATE,
                    RATE as usize * QUERY_SECONDS,
                    cancelled,
                )?;
                (windows, audio)
            }
        };
        Ok(Features {
            model: MODEL_ID.into(),
            windows,
            chroma: chroma::sequence(&audio, RATE),
        })
    }

    fn file_windows(
        &self,
        path: &Path,
        duration_ms: u32,
        windows: usize,
        cancelled: &AtomicBool,
    ) -> Result<Vec<(u32, Vec<f32>)>, String> {
        let mut offsets = Vec::new();
        let mut features = Vec::new();
        for offset in audio_embedding::window_offsets_ms(duration_ms, windows) {
            ensure_running(cancelled)?;
            if let Ok(audio) = decode_file(path, SAMPLE_RATE, offset, WINDOW_SAMPLES, cancelled) {
                features.push(audio_embedding::logmel(&audio));
                offsets.push(offset);
            }
        }
        self.infer(offsets, features, cancelled)
    }

    fn infer(
        &self,
        offsets: Vec<u32>,
        windows: Vec<Vec<f32>>,
        cancelled: &AtomicBool,
    ) -> Result<Vec<(u32, Vec<f32>)>, String> {
        let count = windows.len();
        if count == 0 {
            return Err("没有可用于声纹识别的音频".into());
        }
        ensure_running(cancelled)?;
        let input = windows.into_iter().flatten().collect::<Vec<_>>();
        self.prepare()?;
        let mut guard = SESSION.lock().map_err(|_| "声纹模型状态不可用")?;
        ensure_running(cancelled)?;

        let session = guard.as_mut().ok_or("声纹模型未加载")?;
        let tensor = Tensor::from_array(([count, 1, FRAMES, MEL_BINS], input.into_boxed_slice()))
            .map_err(|error| format!("无法建立声纹输入：{error}"))?;
        let outputs = session
            .run(ort::inputs!["input_features" => tensor])
            .map_err(|error| format!("声纹推理失败：{error}"))?;
        let output = outputs.get("audio_embeds").ok_or("没有模型声纹输出")?;
        let (_, values) = output
            .try_extract_tensor::<f32>()
            .map_err(|error| format!("无法读取声纹输出：{error}"))?;
        if values.len() != count * EMBEDDING_DIM || values.iter().any(|value| !value.is_finite()) {
            return Err("声纹模型返回了无效数据".into());
        }
        ensure_running(cancelled)?;
        Ok(offsets
            .into_iter()
            .zip(values.chunks_exact(EMBEDDING_DIM).map(|chunk| {
                let mut vector = chunk.to_vec();
                audio_embedding::normalize_l2(&mut vector);
                vector
            }))
            .collect())
    }

    fn open_session(&self) -> Result<Session, String> {
        let bytes =
            fs::read(&self.model).map_err(|error| format!("无法读取 CLAP 声纹模型：{error}"))?;
        if bytes.len() as u64 != MODEL_BYTES
            || format!("{:x}", Sha256::digest(&bytes)) != MODEL_SHA256
        {
            return Err("CLAP 声纹模型校验失败".into());
        }
        ort::init_from(&self.runtime)
            .map_err(|error| format!("无法加载 ONNX Runtime：{error}"))?
            .with_name("tfy-bgm-clap")
            .commit();
        let threads = std::thread::available_parallelism().map_or(2, |count| count.get().min(4));
        Session::builder()
            .map_err(|error| format!("无法初始化声纹模型：{error}"))?
            .with_intra_threads(threads)
            .map_err(|error| error.to_string())?
            .commit_from_memory(&bytes)
            .map_err(|error| format!("无法加载声纹模型：{error}"))
    }
}

fn decode_file(
    path: &Path,
    rate: u32,
    offset_ms: u32,
    max: usize,
    cancelled: &AtomicBool,
) -> Result<Vec<f32>, String> {
    let open = || {
        File::open(path)
            .map_err(|error| format!("无法读取音频：{error}"))
            .and_then(|file| {
                Decoder::try_from(file).map_err(|error| format!("音频解码失败：{error}"))
            })
    };
    let mut audio = open()?;
    if offset_ms > 0
        && audio
            .try_seek(Duration::from_millis(u64::from(offset_ms)))
            .is_err()
    {
        let skip = offset_ms as usize * rate as usize / 1000;
        let mono =
            UniformSourceIterator::new(open()?, NonZeroU16::MIN, NonZeroU32::new(rate).unwrap());
        let mut mono = mono;
        for index in 0..skip {
            if index % 4096 == 0 {
                ensure_running(cancelled)?;
            }
            if mono.next().is_none() {
                return Err("音频窗口不在曲目范围内".into());
            }
        }
        return collect(mono, max, cancelled);
    }
    convert(audio, rate, max, cancelled)
}

fn convert(
    source: impl Source,
    rate: u32,
    max: usize,
    cancelled: &AtomicBool,
) -> Result<Vec<f32>, String> {
    let mono = UniformSourceIterator::new(source, NonZeroU16::MIN, NonZeroU32::new(rate).unwrap());
    collect(mono, max, cancelled)
}

fn collect(
    samples: impl Iterator<Item = f32>,
    max: usize,
    cancelled: &AtomicBool,
) -> Result<Vec<f32>, String> {
    let mut result = Vec::new();
    for (i, value) in samples.take(max).enumerate() {
        if i % 4096 == 0 {
            ensure_running(cancelled)?;
        }
        if !value.is_finite() {
            return Err("音频采样无效".into());
        }
        result.push(value);
    }
    if result.is_empty() {
        Err("音频片段为空".into())
    } else {
        Ok(result)
    }
}

pub(super) fn ensure_running(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Relaxed) {
        Err("已取消声纹处理".into())
    } else {
        Ok(())
    }
}
