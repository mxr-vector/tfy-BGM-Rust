//! Edge 在线音色、后台合成和 MP3 解码。

use std::io::Cursor;
use std::num::{NonZeroU16, NonZeroU32};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use edge_tts_rust::{Boundary, EdgeTtsClient, SpeakOptions};
use rodio::{Decoder, source::UniformSourceIterator};

use super::{Progress, script};

pub const SAMPLE_RATE: u32 = 24_000;
pub const DEFAULT_VOICE: &str = "zh-CN-XiaoxiaoNeural";
const LIST_TIMEOUT: Duration = Duration::from_secs(15);
const SYNTHESIS_TIMEOUT: Duration = Duration::from_secs(150);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VoiceCategory {
    All,
    ZhFemale,
    ZhMale,
    English,
}

impl VoiceCategory {
    pub const ALL: [Self; 4] = [Self::All, Self::ZhFemale, Self::ZhMale, Self::English];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::ZhFemale => "中文女声",
            Self::ZhMale => "中文男声",
            Self::English => "英语",
        }
    }
}

#[derive(Clone)]
pub struct Voice {
    pub name: String,
    locale: String,
    gender: String,
    friendly_name: String,
}

impl Voice {
    pub fn label(&self) -> &str {
        if self.friendly_name.is_empty() {
            &self.name
        } else {
            &self.friendly_name
        }
    }

    pub fn matches(&self, category: VoiceCategory, query: &str) -> bool {
        let in_category = match category {
            VoiceCategory::All => true,
            VoiceCategory::ZhFemale => self.locale.starts_with("zh-") && self.gender == "Female",
            VoiceCategory::ZhMale => self.locale.starts_with("zh-") && self.gender == "Male",
            VoiceCategory::English => self.locale.starts_with("en-"),
        };
        in_category
            && (query.is_empty()
                || self.name.to_lowercase().contains(query)
                || self.locale.to_lowercase().contains(query)
                || self.friendly_name.to_lowercase().contains(query))
    }
}

pub fn fallback_voices() -> Vec<Voice> {
    [
        (DEFAULT_VOICE, "Female"),
        ("zh-CN-XiaoyiNeural", "Female"),
        ("zh-CN-YunjianNeural", "Male"),
        ("zh-CN-YunxiNeural", "Male"),
        ("zh-CN-YunxiaNeural", "Male"),
        ("zh-CN-YunyangNeural", "Male"),
        ("zh-CN-liaoning-XiaobeiNeural", "Female"),
        ("zh-CN-shaanxi-XiaoniNeural", "Female"),
        ("zh-HK-HiuGaaiNeural", "Female"),
        ("zh-HK-HiuMaanNeural", "Female"),
        ("zh-HK-WanLungNeural", "Male"),
        ("zh-TW-HsiaoChenNeural", "Female"),
        ("zh-TW-HsiaoYuNeural", "Female"),
        ("zh-TW-YunJheNeural", "Male"),
        ("en-US-AriaNeural", "Female"),
        ("en-US-GuyNeural", "Male"),
        ("en-US-JennyNeural", "Female"),
        ("en-US-EmmaMultilingualNeural", "Female"),
    ]
    .into_iter()
    .map(|(name, gender)| Voice {
        name: name.into(),
        locale: name.split('-').take(2).collect::<Vec<_>>().join("-"),
        gender: gender.into(),
        friendly_name: String::new(),
    })
    .collect()
}

#[derive(Clone)]
pub struct VoiceCatalog {
    pub voices: Vec<Voice>,
    pub online: bool,
}

static CATALOG: Mutex<Option<(Instant, VoiceCatalog)>> = Mutex::new(None);

pub fn voice_catalog() -> VoiceCatalog {
    let cached = CATALOG.lock().ok().and_then(|loaded| loaded.clone());
    if let Some((time, catalog)) = &cached {
        let ttl = if catalog.online {
            Duration::from_secs(12 * 60 * 60)
        } else {
            Duration::from_secs(60)
        };
        if time.elapsed() < ttl {
            return catalog.clone();
        }
    }
    let mut available = Engine::new()
        .and_then(|engine| {
            engine.runtime.block_on(async {
                tokio::time::timeout(LIST_TIMEOUT, engine.client.list_voices())
                    .await
                    .map_err(|_| "获取 Edge 音色列表超时".to_owned())?
                    .map_err(|error| error.to_string())
            })
        })
        .unwrap_or_default()
        .into_iter()
        .filter(|voice| {
            valid_voice(&voice.short_name)
                && voice.status.as_deref().is_none_or(|status| status == "GA")
        })
        .map(|voice| Voice {
            name: voice.short_name,
            locale: voice.locale,
            gender: voice.gender,
            friendly_name: voice.friendly_name.unwrap_or_default(),
        })
        .collect::<Vec<_>>();
    let online = !available.is_empty();
    if online {
        let rank = |locale: &str| match locale.split('-').next() {
            Some("zh") => 0,
            Some("en") => 1,
            _ => 2,
        };
        available.sort_by(|a, b| {
            (rank(&a.locale), &a.locale, &a.name).cmp(&(rank(&b.locale), &b.locale, &b.name))
        });
        available.dedup_by(|a, b| a.name == b.name);
    } else {
        available = cached.map_or_else(fallback_voices, |(_, catalog)| catalog.voices);
    }
    let catalog = VoiceCatalog {
        voices: available,
        online,
    };
    if let Ok(mut cache) = CATALOG.lock() {
        *cache = Some((Instant::now(), catalog.clone()));
    }
    catalog
}

pub struct Engine {
    runtime: tokio::runtime::Runtime,
    client: EdgeTtsClient,
}

impl Engine {
    pub fn new() -> Result<Self, String> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("无法初始化在线朗读运行时：{error}"))?;
        let client = EdgeTtsClient::builder()
            .ws_warmup(false)
            .ws_pool_size(1)
            .connect_timeout(Duration::from_secs(15))
            .receive_timeout(Duration::from_secs(120))
            .build()
            .map_err(|error| format!("无法初始化 Edge 在线朗读：{error}"))?;
        Ok(Self { runtime, client })
    }

    pub fn synthesize(
        &self,
        text: &str,
        voice: &str,
        speed: f32,
        progress: &Progress,
    ) -> Result<Vec<f32>, String> {
        progress.ensure_running()?;
        if !valid_voice(voice) {
            return Err("请选择有效的 Edge 在线音色".into());
        }
        let text = text.trim();
        if text.is_empty() {
            return Err("合成文本为空".into());
        }
        let speed = if speed.is_finite() {
            speed.clamp(0.5, 2.0)
        } else {
            1.0
        };
        let percent = ((speed - 1.0) * 100.0).round() as i32;
        let options = SpeakOptions {
            voice: voice.into(),
            rate: format!("{percent:+}%"),
            output_format: "audio-24khz-48kbitrate-mono-mp3".into(),
            boundary: Boundary::Sentence,
            ..SpeakOptions::default()
        };
        let response = self.runtime.block_on(async {
            let cancelled = async {
                loop {
                    if let Err(error) = progress.ensure_running() {
                        return error;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            tokio::select! {
                error = cancelled => Err(error),
                response = tokio::time::timeout(SYNTHESIS_TIMEOUT, self.client.synthesize(text, options)) => {
                    response.map_err(|_| "Edge 在线朗读超时".to_owned())?
                        .map_err(|error| format!("Edge 在线朗读失败：{error}"))
                }
            }
        })?;
        progress.ensure_running()?;
        decode_mp3(response.audio, progress)
    }
}

fn valid_voice(voice: &str) -> bool {
    voice.len() <= 96
        && voice.split('-').count() >= 3
        && voice
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

fn decode_mp3(
    bytes: impl AsRef<[u8]> + Send + Sync + 'static,
    progress: &Progress,
) -> Result<Vec<f32>, String> {
    let audio = Decoder::new_mp3(Cursor::new(bytes))
        .map_err(|error| format!("无法解码 Edge 音频：{error}"))?;
    let mono = UniformSourceIterator::new(
        audio,
        NonZeroU16::MIN,
        NonZeroU32::new(SAMPLE_RATE).unwrap(),
    );
    let limit = SAMPLE_RATE as usize * script::MAX_SECONDS as usize;
    let mut samples = Vec::new();
    for (i, sample) in mono.take(limit + 1).enumerate() {
        if i % 4096 == 0 {
            progress.ensure_running()?;
        }
        samples.push(sample);
    }
    if samples.is_empty() || samples.len() > limit {
        return Err("Edge 返回的音频为空或超出时长限制".into());
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_search_accepts_names_locale_and_category() {
        let voices = fallback_voices();
        assert!(
            voices
                .iter()
                .any(|voice| voice.matches(VoiceCategory::ZhFemale, "xiaoxiao"))
        );
        assert!(
            voices
                .iter()
                .any(|voice| voice.matches(VoiceCategory::English, "en-us"))
        );
        assert!(
            !voices
                .iter()
                .any(|voice| voice.matches(VoiceCategory::ZhMale, "xiaoxiao"))
        );
        assert!(!valid_voice("zh-CN-XiaoxiaoNeural'><voice"));
    }

    #[test]
    #[ignore = "requires access to the public Microsoft Edge Read Aloud service"]
    fn synthesizes_anonymous_online_sample() {
        let catalog = voice_catalog();
        assert!(catalog.online);
        assert!(catalog.voices.len() > 20);
        assert!(
            catalog
                .voices
                .iter()
                .any(|voice| voice.name == DEFAULT_VOICE)
        );
        let workspace = tempfile::tempdir().unwrap();
        let progress = Progress::default();
        let session =
            super::super::Session::load(super::super::Model::Edge, workspace.path(), &progress)
                .unwrap();
        let script =
            super::super::parse(super::super::Format::Txt, "A synthetic narration test.").unwrap();
        let output = session
            .synthesize(script.clone(), DEFAULT_VOICE, None, &progress)
            .unwrap();
        assert_eq!(output.rate, SAMPLE_RATE);
        assert!(output.duration > Duration::from_millis(250));
        let samples = super::super::wave::read_generated(
            &output.file,
            SAMPLE_RATE,
            SAMPLE_RATE as usize * 30,
        )
        .unwrap();
        assert!(samples.iter().any(|&sample| sample.abs() > 0.01));

        progress.cancel();
        assert!(
            session
                .synthesize(script, DEFAULT_VOICE, None, &progress)
                .is_err()
        );
        assert!(output.file.is_file());
    }
}
