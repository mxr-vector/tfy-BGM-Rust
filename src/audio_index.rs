//! 本地指纹索引、片段匹配、跨版本声纹召回和重复文件候选。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::BufReader;
use std::num::{NonZeroU16, NonZeroU32};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::SystemTime;

use bgm_core::audio_embedding::{self, EMBEDDING_DIM};
use bgm_core::chroma;
use rodio::{Decoder, buffer::SamplesBuffer, source::UniformSourceIterator};
use serde::{Deserialize, Serialize};

use crate::sound_embedding::{MODEL_ID, SoundEmbedding};

const VERSION: u8 = 3;
const RATE: u32 = 11_025;
const WINDOW: usize = 2048;
const HOP: usize = 1024;
const BANDS: usize = 17;
const MAX_FRAMES: usize = RATE as usize * 30 * 60 / HOP;
const QUERY_FRAMES: usize = RATE as usize * 30 / HOP;
const MIN_HITS: usize = 12;
/// 声纹粗排保留的候选数：旋律复核只在这批候选里做，避免全库对齐。
const EMBEDDING_RECALL_LIMIT: usize = 24;
/// 声纹召回的最低余弦：低于此值不进入候选池。
const EMBEDDING_FLOOR: f64 = 0.5;
/// 相似候选的最低展示分数：低于此值的对齐结果没有参考意义。
const SIMILAR_FLOOR: f64 = 0.15;

/// 索引里的大数组按 Base64 落盘，避免 JSON 数值数组把缓存撑到数百 MB。
mod codec {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    fn encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let triple = ((chunk[0] as u32) << 16)
                | ((chunk.get(1).copied().unwrap_or(0) as u32) << 8)
                | chunk.get(2).copied().unwrap_or(0) as u32;
            out.push(ALPHABET[(triple >> 18) as usize & 63] as char);
            out.push(ALPHABET[(triple >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 {
                ALPHABET[(triple >> 6) as usize & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[triple as usize & 63] as char
            } else {
                '='
            });
        }
        out
    }

    fn decode(text: &str) -> Result<Vec<u8>, &'static str> {
        let mut out = Vec::with_capacity(text.len() / 4 * 3);
        let mut accumulator = 0_u32;
        let mut bits = 0_u32;
        for byte in text.bytes() {
            if byte == b'=' || byte.is_ascii_whitespace() {
                continue;
            }
            let value = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return Err("索引缓存包含非法 Base64 字符"),
            } as u32;
            accumulator = (accumulator << 6) | value;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((accumulator >> bits) as u8);
                accumulator &= (1 << bits) - 1;
            }
        }
        Ok(out)
    }

    /// 旋律指纹：每帧 12 个量化字节，整体 Base64。
    pub mod chroma {
        use super::{decode, encode};
        use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

        pub fn serialize<S>(value: &[u8], serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            serializer.serialize_str(&encode(value))
        }

        pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
        where
            D: Deserializer<'de>,
        {
            let text = String::deserialize(deserializer)?;
            decode(&text).map_err(D::Error::custom)
        }
    }

    /// 声纹向量：每个分量 4 字节小端 f32，整体 Base64。
    pub mod embedding {
        use super::{decode, encode};
        use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

        pub fn serialize<S>(value: &[f32], serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            let mut bytes = Vec::with_capacity(value.len() * 4);
            for component in value {
                bytes.extend_from_slice(&component.to_le_bytes());
            }
            serializer.serialize_str(&encode(&bytes))
        }

        pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<f32>, D::Error>
        where
            D: Deserializer<'de>,
        {
            let text = String::deserialize(deserializer)?;
            let bytes = decode(&text).map_err(D::Error::custom)?;
            if bytes.len() % 4 != 0 {
                return Err(D::Error::custom("索引声纹长度不是 4 的倍数"));
            }
            Ok(bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk))
                .collect())
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    pub limit: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            limit: 10,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedRoot {
    pub folder_id: String,
    pub path: PathBuf,
    pub legacy_key: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FileId {
    #[serde(default)]
    pub folder_id: String,
    pub category: String,
    pub name: String,
    #[serde(default)]
    pub song_key: String,
}

impl FileId {
    pub fn key(&self) -> String {
        if !self.song_key.is_empty() {
            return self.song_key.clone();
        }
        let stem = Path::new(&self.name)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(&self.name);
        format!("{}/{stem}", self.category)
    }

    pub fn path(&self, root: &Path) -> PathBuf {
        if self.category == crate::library::UNCATEGORIZED_CATEGORY_ID {
            root.join(&self.name)
        } else {
            root.join(&self.category).join(&self.name)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileVersion {
    bytes: u64,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    inode: u64,
}

impl FileVersion {
    pub fn read(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let meta = fs::symlink_metadata(path)
            .ok()
            .filter(|meta| meta.is_file())?;
        Some(Self {
            bytes: meta.len(),
            created: meta.created().ok(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            inode: meta.ino(),
        })
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Item {
    file: FileId,
    version: FileVersion,
    frames: Vec<u32>,
    error: Option<String>,
    /// 2 Hz × 12 音级的旋律指纹（量化字节），用于跨版本精细复核。
    #[serde(with = "codec::chroma", default)]
    chroma: Vec<u8>,
    /// 生成声纹所用的模型标识；`None` 表示尚未生成跨版本特征。
    #[serde(default)]
    embedding_model: Option<String>,
    /// 每个声纹窗口在曲目内的起点（毫秒），与 `embeddings` 的窗口顺序一致。
    #[serde(default)]
    embedding_offsets_ms: Vec<u32>,
    /// 多窗声纹向量，按窗口顺序拼接；每窗固定 `EMBEDDING_DIM` 维。
    #[serde(with = "codec::embedding", default)]
    embeddings: Vec<f32>,
}

impl Item {
    /// 当前条目是否带有指定模型生成、维度完整的跨版本声纹。
    fn has_embeddings_for(&self, model: &str) -> bool {
        self.error.is_none()
            && self.embedding_model.as_deref() == Some(model)
            && !self.embedding_offsets_ms.is_empty()
            && self.embeddings.len() == self.embedding_offsets_ms.len() * EMBEDDING_DIM
    }

    /// 逐窗遍历声纹：`(窗口起点毫秒, 512 维向量)`。
    fn embedding_windows(&self) -> impl Iterator<Item = (u32, &[f32])> + '_ {
        self.embedding_offsets_ms.iter().copied().zip(
            self.embeddings
                .as_chunks::<EMBEDDING_DIM>()
                .0
                .iter()
                .map(|chunk| &chunk[..]),
        )
    }

    fn has_chroma(&self) -> bool {
        self.error.is_none()
            && !self.chroma.is_empty()
            && self.chroma.len().is_multiple_of(chroma::CHROMA_DIM)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Index {
    version: u8,
    pub root: PathBuf,
    #[serde(default)]
    pub roots: Vec<IndexedRoot>,
    items: Vec<Item>,
    warnings: Vec<String>,
}

impl Index {
    pub fn file_path(&self, file: &FileId) -> Option<PathBuf> {
        let root = if file.folder_id.is_empty() {
            self.roots
                .first()
                .map(|entry| entry.path.as_path())
                .unwrap_or(self.root.as_path())
        } else {
            self.roots
                .iter()
                .find(|entry| entry.folder_id == file.folder_id)
                .map(|entry| entry.path.as_path())?
        };
        Some(file.path(root))
    }

    pub fn available(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.error.is_none())
            .count()
    }

    pub fn failures(&self) -> usize {
        self.items.len() - self.available() + self.warnings.len()
    }

    pub fn failures_preview(&self) -> Vec<String> {
        self.warnings
            .iter()
            .cloned()
            .chain(self.items.iter().filter_map(|item| {
                item.error
                    .as_ref()
                    .map(|error| format!("{}：{error}", item.file.name))
            }))
            .take(10)
            .collect()
    }

    #[cfg(test)]
    pub fn load(path: &Path, root: &Path) -> Option<Self> {
        let file = File::open(path).ok()?;
        let index: Self = serde_json::from_reader(BufReader::new(file)).ok()?;
        (index.version == VERSION && index.root == root).then_some(index)
    }

    pub fn load_many(path: &Path, roots: &[IndexedRoot]) -> Option<Self> {
        let file = File::open(path).ok()?;
        let index: Self = serde_json::from_reader(BufReader::new(file)).ok()?;
        (index.version == VERSION && index.roots == roots).then_some(index)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        bgm_core::persist::write_json(path, self).map_err(|error| error.to_string())
    }

    pub fn duplicates(&self, visible: &HashSet<FileId>) -> Vec<DuplicateGroup> {
        let mut groups = HashMap::<String, Vec<usize>>::new();
        let mut audio = HashMap::<&[u32], Vec<usize>>::new();
        let mut eligible = Vec::new();
        for (position, item) in self.items.iter().enumerate() {
            groups.entry(item.file.key()).or_default().push(position);
            if item.frames.len() >= MIN_HITS {
                audio.entry(&item.frames).or_default().push(position);
                eligible.push(position);
            }
        }
        let mut parent: Vec<usize> = (0..self.items.len()).collect();
        let mut pair_scores = Vec::<(usize, usize, u8)>::new();
        for group in groups.values().chain(audio.values()) {
            if let Some((&first, rest)) = group.split_first() {
                for &other in rest {
                    union(&mut parent, first, other);
                }
            }
        }
        for i in 0..eligible.len() {
            for j in (i + 1)..eligible.len() {
                let left = eligible[i];
                let right = eligible[j];
                if representative(&mut parent, left) == representative(&mut parent, right) {
                    continue;
                }
                let a = &self.items[left].frames;
                let b = &self.items[right].frames;
                let (shorter, longer) = if a.len() <= b.len() { (a, b) } else { (b, a) };
                if let Some((score, _)) = similarity(shorter, longer)
                    && score >= 85
                {
                    union(&mut parent, left, right);
                    pair_scores.push((left, right, score));
                }
            }
        }
        let mut merged = HashMap::<usize, Vec<usize>>::new();
        for position in 0..self.items.len() {
            merged
                .entry(representative(&mut parent, position))
                .or_default()
                .push(position);
        }
        let mut duplicates: Vec<DuplicateGroup> = merged
            .into_values()
            .filter(|positions| positions.len() > 1)
            .map(|positions| {
                let root = representative(&mut parent, positions[0]);
                let sim = pair_scores
                    .iter()
                    .filter(|(left, _, _)| representative(&mut parent, *left) == root)
                    .map(|(_, _, score)| *score)
                    .min()
                    .unwrap_or(100);
                let mut files: Vec<_> = positions
                    .into_iter()
                    .map(|idx| {
                        let item = &self.items[idx];
                        (item.file.clone(), item.version)
                    })
                    .collect();
                files.sort_by(|(a, _), (b, _)| {
                    visible.contains(b).cmp(&visible.contains(a)).then(a.cmp(b))
                });
                DuplicateGroup {
                    similarity: sim,
                    files,
                }
            })
            .collect();
        duplicates.sort_by(|a, b| {
            b.similarity
                .cmp(&a.similarity)
                .then(a.files[0].0.cmp(&b.files[0].0))
        });
        duplicates
    }

    pub fn search(
        &self,
        query: Query,
        limit: usize,
        cancelled: &AtomicBool,
        embedding: Option<&SoundEmbedding>,
    ) -> Result<SearchOutcome, String> {
        let limit = limit.clamp(1, 50);
        // 两路检索各自独立：短录音可能没有可辨认的指纹，但声纹前处理仍能生成向量。
        // 一路失败不能吞掉另一路的结果，只有两路都不可用才报错。
        let mut warnings = Vec::new();
        let mut hits = Vec::new();
        let mut fingerprint_error: Option<String> = None;
        let mut query_chroma: Vec<u8> = Vec::new();
        match analyze_query(&query, cancelled) {
            Ok((frames, chroma)) => {
                query_chroma = chroma;
                if frames.iter().filter(|&&frame| frame != 0).count() < MIN_HITS {
                    let error = "音频片段太短或缺少可辨认的声音".to_owned();
                    warnings.push(format!("同一录音的指纹匹配不可用：{error}"));
                    fingerprint_error = Some(error);
                } else {
                    for item in &self.items {
                        if cancelled.load(Ordering::Relaxed) {
                            return Err("已取消音频搜索".into());
                        }
                        if let Some((score, offset_seconds)) = similarity(&frames, &item.frames) {
                            hits.push(Hit {
                                file: item.file.clone(),
                                kind: MatchKind::Recording,
                                score,
                                similarity: 0.0,
                                offset_seconds,
                            });
                        }
                    }
                    hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.file.cmp(&b.file)));
                    hits.truncate(limit);
                }
            }
            Err(error) => {
                warnings.push(format!("同一录音的指纹匹配不可用：{error}"));
                fingerprint_error = Some(error);
            }
        }

        let mut embedding_usable = false;
        match embedding.filter(|embedding| embedding.ready()) {
            Some(embedding) => {
                if self
                    .items
                    .iter()
                    .any(|item| item.has_embeddings_for(MODEL_ID))
                {
                    let vectors = match &query {
                        Query::File(path) => embedding.embed_query(path),
                        Query::Recording { rate, mono } => embedding.embed_recording(*rate, mono),
                    };
                    match vectors {
                        Ok(vectors) => {
                            embedding_usable = true;
                            let exclude = match &query {
                                Query::File(path) => Some(path.as_path()),
                                Query::Recording { .. } => None,
                            };
                            let similar = self.search_by_embedding(
                                &vectors,
                                &query_chroma,
                                exclude,
                                limit,
                                cancelled,
                            );
                            let mut seen: HashSet<FileId> =
                                hits.iter().map(|hit| hit.file.clone()).collect();
                            for hit in similar {
                                if seen.insert(hit.file.clone()) {
                                    hits.push(hit);
                                }
                            }
                            hits.truncate(limit);
                        }
                        Err(error) => warnings.push(format!("跨版本声纹检索失败：{error}")),
                    }
                } else {
                    warnings.push("声纹尚未生成，请先在以声搜声面板更新音频索引".to_owned());
                }
            }
            None => warnings.push("跨版本声纹模型未就绪，本次仅匹配同一录音".to_owned()),
        }
        if !embedding_usable && let Some(error) = fingerprint_error {
            return Err(format!(
                "无法识别查询音频（录音指纹与声纹检索均不可用）：{error}"
            ));
        }
        Ok(SearchOutcome { hits, warnings })
    }

    /// 跨版本检索：CLAP 声纹召回 + 旋律对齐复核。
    ///
    /// CLAP 负责「像不像」的粗筛，但对同风格的不同曲目分辨力不足；
    /// 候选池内的曲目再用 2 Hz 和声序列按调性与速度对齐，用对齐分数排序。
    fn search_by_embedding(
        &self,
        query: &[Vec<f32>],
        query_chroma: &[u8],
        exclude: Option<&Path>,
        limit: usize,
        cancelled: &AtomicBool,
    ) -> Vec<Hit> {
        if query.is_empty() || query.iter().any(|vector| vector.len() != EMBEDDING_DIM) {
            return Vec::new();
        }
        let mut candidates: Vec<(usize, f64, u32)> = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            if cancelled.load(Ordering::Relaxed) {
                return Vec::new();
            }
            if !item.has_embeddings_for(MODEL_ID) {
                continue;
            }
            if let Some(exclude) = exclude
                && self.file_path(&item.file).as_deref() == Some(exclude)
            {
                continue;
            }
            let mut best = f64::NEG_INFINITY;
            let mut best_offset = 0_u32;
            for (offset, stored) in item.embedding_windows() {
                for vector in query {
                    let score = audio_embedding::cosine(vector, stored) as f64;
                    if score > best {
                        best = score;
                        best_offset = offset;
                    }
                }
            }
            if best >= EMBEDDING_FLOOR {
                candidates.push((index, best, best_offset));
            }
        }
        candidates.sort_by(|left, right| right.1.total_cmp(&left.1));
        candidates.truncate(EMBEDDING_RECALL_LIMIT.max(limit));

        let chroma_query = (!query_chroma.is_empty()).then_some(query_chroma);
        let rerank = chroma_query.is_some()
            && candidates
                .iter()
                .any(|(index, _, _)| self.items[*index].has_chroma());
        let mut matches: Vec<Hit> = Vec::new();
        for (index, clap, clap_offset) in candidates {
            let item = &self.items[index];
            let aligned = chroma_query
                .filter(|_| item.has_chroma())
                .and_then(|bytes| chroma::match_best(bytes, &item.chroma).map(|(found, _)| found));
            if let Some(found) = aligned {
                matches.push(Hit {
                    file: item.file.clone(),
                    kind: MatchKind::Similar,
                    score: 0,
                    similarity: found.score.max(0.0),
                    offset_seconds: found.offset_seconds(),
                });
            } else if !rerank {
                matches.push(Hit {
                    file: item.file.clone(),
                    kind: MatchKind::Similar,
                    score: 0,
                    similarity: clap as f32,
                    offset_seconds: clap_offset as f64 / 1000.0,
                });
            }
        }
        matches.retain(|matched| f64::from(matched.similarity) >= SIMILAR_FLOOR);
        matches.sort_by(|left, right| {
            right
                .similarity
                .total_cmp(&left.similarity)
                .then_with(|| left.file.cmp(&right.file))
        });
        matches.truncate(limit);
        matches
    }

    /// 缺少当前模型声纹的条目：`(文件, 绝对路径)`。
    pub fn embedding_candidates(&self, model: &str) -> Vec<(FileId, PathBuf)> {
        self.items
            .iter()
            .filter(|item| item.error.is_none() && !item.frames.is_empty())
            .filter(|item| !item.has_embeddings_for(model))
            .filter_map(|item| {
                let path = self.file_path(&item.file)?;
                Some((item.file.clone(), path))
            })
            .collect()
    }

    /// 写回已生成的声纹；返回实际写入的曲目数。
    ///
    /// 任一窗口维度不完整时整首跳过，避免把半成品索引带进检索。
    pub fn apply_embeddings(
        &mut self,
        model: &str,
        results: Vec<(FileId, Vec<(u32, Vec<f32>)>)>,
    ) -> usize {
        let mut applied = 0;
        for (file, windows) in results {
            let Some(item) = self.items.iter_mut().find(|item| item.file == file) else {
                continue;
            };
            if item.error.is_some()
                || windows.is_empty()
                || windows
                    .iter()
                    .any(|(_, vector)| vector.len() != EMBEDDING_DIM)
            {
                continue;
            }
            item.embedding_model = Some(model.to_owned());
            item.embedding_offsets_ms = windows.iter().map(|(offset, _)| *offset).collect();
            item.embeddings = windows.into_iter().flat_map(|(_, vector)| vector).collect();
            applied += 1;
        }
        applied
    }

    /// `(已生成声纹的曲目数, 可生成声纹的曲目数)`。
    pub fn embedding_counts(&self, model: &str) -> (usize, usize) {
        let eligible = self
            .items
            .iter()
            .filter(|item| item.error.is_none() && !item.frames.is_empty())
            .count();
        let embedded = self
            .items
            .iter()
            .filter(|item| item.has_embeddings_for(model))
            .count();
        (embedded, eligible)
    }

    /// 缺少当前模型声纹的曲目数。
    pub fn embedding_pending(&self, model: &str) -> usize {
        self.items
            .iter()
            .filter(|item| item.error.is_none() && !item.frames.is_empty())
            .filter(|item| !item.has_embeddings_for(model))
            .count()
    }
}

fn union(parents: &mut [usize], left: usize, right: usize) {
    let left = representative(parents, left);
    let right = representative(parents, right);
    if left != right {
        parents[right] = left;
    }
}

fn representative(parents: &mut [usize], mut index: usize) -> usize {
    while parents[index] != index {
        parents[index] = parents[parents[index]];
        index = parents[index];
    }
    index
}

#[derive(Clone, Debug)]
pub struct DuplicateGroup {
    pub similarity: u8,
    pub files: Vec<(FileId, FileVersion)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchKind {
    /// 同一次录音的指纹命中。
    Recording,
    /// 跨版本声纹召回并经旋律对齐的候选。
    Similar,
}

pub struct Hit {
    pub file: FileId,
    pub kind: MatchKind,
    /// 指纹重合度（0–100），仅同一录音有效。
    pub score: u8,
    /// 旋律对齐相似度（0–1），仅相似版本有效。
    pub similarity: f32,
    pub offset_seconds: f64,
}

/// 两路检索的结果与告警：一路不可用时另一路照常返回。
pub struct SearchOutcome {
    pub hits: Vec<Hit>,
    pub warnings: Vec<String>,
}

pub enum Query {
    File(PathBuf),
    Recording { rate: NonZeroU32, mono: Vec<f32> },
}

#[derive(Default)]
pub struct Progress {
    pub complete: AtomicUsize,
    pub total: AtomicUsize,
    pub cancelled: AtomicBool,
}

#[cfg(test)]
pub fn refresh(
    root: PathBuf,
    categories: &[String],
    previous: Option<&Index>,
    retry: bool,
    progress: &Progress,
) -> Result<Option<Index>, String> {
    let single = vec![IndexedRoot {
        folder_id: String::new(),
        path: root,
        legacy_key: true,
    }];
    refresh_many(&single, categories, previous, retry, progress)
}

pub fn refresh_many(
    roots: &[IndexedRoot],
    categories: &[String],
    previous: Option<&Index>,
    retry: bool,
    progress: &Progress,
) -> Result<Option<Index>, String> {
    if roots.is_empty() {
        return Ok(None);
    }
    let canonical_roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| fs::canonicalize(&root.path).ok())
        .collect();
    let canonical_set: HashSet<PathBuf> = canonical_roots.iter().cloned().collect();
    let category_set: HashSet<&str> = categories.iter().map(String::as_str).collect();
    let mut seen_files = HashSet::new();
    let mut files: Vec<(FileId, FileVersion, PathBuf)> = Vec::new();
    let mut warnings = Vec::new();

    for root in roots {
        let canonical = match fs::canonicalize(&root.path) {
            Ok(canonical) => canonical,
            Err(error) => {
                warnings.push(format!("{}：{error}", root.path.display()));
                continue;
            }
        };
        for category in categories {
            let dir = root.path.join(category);
            if fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_symlink()) {
                warnings.push(format!("{category}：音频索引跳过符号链接分类目录"));
                continue;
            }
            let real = match fs::canonicalize(&dir) {
                Ok(real) if real.parent() == Some(canonical.as_path()) => real,
                Ok(_) => {
                    warnings.push(format!("{category}：分类目录位于曲库之外"));
                    continue;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    warnings.push(format!("{category}：{error}"));
                    continue;
                }
            };
            if real != canonical && canonical_set.contains(&real) {
                continue;
            }
            if let Ok(entries) = fs::read_dir(&real) {
                for entry in entries {
                    let entry = match entry {
                        Ok(entry) => entry,
                        Err(error) => {
                            warnings.push(format!("{category}：{error}"));
                            continue;
                        }
                    };
                    let Ok(name) = entry.file_name().into_string() else {
                        continue;
                    };
                    if !bgm_core::library::has_audio_extension(&name) {
                        continue;
                    }
                    let path = entry.path();
                    let Ok(real_file) = fs::canonicalize(&path) else {
                        continue;
                    };
                    if !seen_files.insert(real_file) {
                        continue;
                    }
                    if let Some(version) = FileVersion::read(&path) {
                        let stem = Path::new(&name)
                            .file_stem()
                            .and_then(|stem| stem.to_str())
                            .unwrap_or(&name);
                        let song_key = if root.legacy_key {
                            format!("{category}/{stem}")
                        } else {
                            crate::library::folder_category_key(&root.folder_id, category, stem)
                        };
                        files.push((
                            FileId {
                                folder_id: root.folder_id.clone(),
                                category: category.clone(),
                                name,
                                song_key,
                            },
                            version,
                            path,
                        ));
                    }
                }
            }
        }

        if !root.legacy_key {
            collect_uncategorized_index_files(
                &root.path,
                &root.path,
                &canonical,
                &root.folder_id,
                &category_set,
                &canonical_set,
                &mut seen_files,
                &mut files,
                &mut warnings,
            );
        }
    }

    files.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));
    let old = previous
        .filter(|index| index.roots == roots)
        .map_or(&[][..], |index| index.items.as_slice());
    if previous.is_some_and(|index| index.roots == roots && index.warnings == warnings)
        && old.len() == files.len()
        && old.iter().zip(&files).all(|(item, (file, version, _))| {
            item.file == *file && item.version == *version && (!retry || item.error.is_none())
        })
    {
        return Ok(None);
    }

    let cached: HashMap<_, _> = old.iter().map(|item| (&item.file, item)).collect();
    progress.total.store(files.len(), Ordering::Relaxed);
    let mut items = Vec::with_capacity(files.len());
    for (file, version, path) in files {
        if progress.cancelled.load(Ordering::Relaxed) {
            return Err("已取消索引".into());
        }
        let item = match cached.get(&file) {
            Some(item) if item.version == version && (!retry || item.error.is_none()) => {
                (*item).clone()
            }
            _ => {
                let result = analyze_file(&path, MAX_FRAMES, &progress.cancelled).and_then(
                    |(frames, chroma)| {
                        if FileVersion::read(&path) != Some(version) {
                            return Err("文件在扫描时发生变化".into());
                        }
                        Ok((frames, chroma))
                    },
                );
                match result {
                    Ok((frames, chroma)) => Item {
                        file,
                        version,
                        frames,
                        error: None,
                        chroma,
                        embedding_model: None,
                        embedding_offsets_ms: Vec::new(),
                        embeddings: Vec::new(),
                    },
                    Err(error) => Item {
                        file,
                        version,
                        frames: Vec::new(),
                        error: Some(error),
                        chroma: Vec::new(),
                        embedding_model: None,
                        embedding_offsets_ms: Vec::new(),
                        embeddings: Vec::new(),
                    },
                }
            }
        };
        items.push(item);
        progress.complete.store(items.len(), Ordering::Relaxed);
    }
    if progress.cancelled.load(Ordering::Relaxed) {
        return Err("已取消索引".into());
    }
    Ok(Some(Index {
        version: VERSION,
        root: roots
            .first()
            .map(|entry| entry.path.clone())
            .unwrap_or_default(),
        roots: roots.to_vec(),
        items,
        warnings,
    }))
}

#[allow(clippy::too_many_arguments)]
fn collect_uncategorized_index_files(
    base: &Path,
    dir: &Path,
    base_canonical: &Path,
    folder_id: &str,
    categories: &HashSet<&str>,
    other_roots: &HashSet<PathBuf>,
    seen_files: &mut HashSet<PathBuf>,
    out: &mut Vec<(FileId, FileVersion, PathBuf)>,
    warnings: &mut Vec<String>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            warnings.push(format!("{}：{error}", dir.display()));
            return;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if dir == base && categories.contains(name.as_str()) {
                continue;
            }
            if let Ok(real) = fs::canonicalize(&path)
                && real != base_canonical
                && !other_roots.contains(&real)
            {
                collect_uncategorized_index_files(
                    base,
                    &path,
                    base_canonical,
                    folder_id,
                    categories,
                    other_roots,
                    seen_files,
                    out,
                    warnings,
                );
            }
        } else if meta.is_file() && bgm_core::library::has_audio_extension(&name) {
            let Ok(real_file) = fs::canonicalize(&path) else {
                continue;
            };
            if !seen_files.insert(real_file) {
                continue;
            }
            if let Some(version) = FileVersion::read(&path)
                && let Ok(rel) = path.strip_prefix(base)
                && let Some(rel_str) = rel.to_str()
            {
                let rel_no_ext = rel.with_extension("");
                let rel_stem = rel_no_ext.to_string_lossy().replace('\\', "/");
                let song_key = crate::library::folder_uncategorized_key(folder_id, &rel_stem);
                out.push((
                    FileId {
                        folder_id: folder_id.to_owned(),
                        category: crate::library::UNCATEGORIZED_CATEGORY_ID.to_owned(),
                        name: rel_str.replace('\\', "/"),
                        song_key,
                    },
                    version,
                    path,
                ));
            }
        }
    }
}

fn sample_rate() -> NonZeroU32 {
    NonZeroU32::new(RATE).unwrap()
}

/// 解码整段音频为 11 025 Hz 单声道采样；`cap` 限制最大采样数。
fn decode_samples(
    path: &Path,
    cap: Option<usize>,
    cancelled: &AtomicBool,
) -> Result<Vec<f32>, String> {
    let file = File::open(path).map_err(|error| format!("无法打开音频：{error}"))?;
    let source = Decoder::try_from(file).map_err(|error| format!("无法解码音频：{error}"))?;
    let mut samples = Vec::new();
    for sample in UniformSourceIterator::new(source, NonZeroU16::MIN, sample_rate()) {
        if samples.len() % 65_536 == 0 && cancelled.load(Ordering::Relaxed) {
            return Err("已取消音频分析".into());
        }
        samples.push(sample);
        if cap.is_some_and(|cap| samples.len() >= cap) {
            break;
        }
    }
    if samples.is_empty() {
        return Err("未找到可分析的音频".into());
    }
    Ok(samples)
}

/// 一次解码同时产出指纹与旋律指纹。
fn analyze_file(
    path: &Path,
    limit: usize,
    cancelled: &AtomicBool,
) -> Result<(Vec<u32>, Vec<u8>), String> {
    let samples = decode_samples(path, Some(limit * HOP), cancelled)?;
    let frames = fingerprint(samples.iter().copied(), limit, cancelled)?;
    Ok((frames, chroma::sequence(&samples, RATE)))
}

fn analyze_query(query: &Query, cancelled: &AtomicBool) -> Result<(Vec<u32>, Vec<u8>), String> {
    let samples = match query {
        Query::File(path) => decode_samples(path, None, cancelled)?,
        Query::Recording { rate, mono } => {
            let source = SamplesBuffer::new(NonZeroU16::MIN, *rate, mono.clone());
            UniformSourceIterator::new(source, NonZeroU16::MIN, sample_rate()).collect()
        }
    };
    let frames = fingerprint(samples.iter().copied(), QUERY_FRAMES, cancelled)?;
    Ok((frames, chroma::sequence(&samples, RATE)))
}

fn fingerprint(
    mut samples: impl Iterator<Item = f32>,
    limit: usize,
    cancelled: &AtomicBool,
) -> Result<Vec<u32>, String> {
    let taper: [f32; WINDOW] = std::array::from_fn(|i| {
        0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos()
    });
    let twiddles: [(f32, f32); WINDOW / 2] = std::array::from_fn(|i| {
        let (sin, cos) = (-std::f32::consts::TAU * i as f32 / WINDOW as f32).sin_cos();
        (cos, sin)
    });
    let edges: [usize; BANDS + 1] = std::array::from_fn(|i| {
        (14.0_f32 * 58.0_f32.powf(i as f32 / BANDS as f32)).round() as usize
    });
    let mut mono = [0.0; WINDOW];
    let mut bins = [(0.0, 0.0); WINDOW];
    let mut previous = [0.0; BANDS];
    let mut frames = Vec::new();
    for slot in &mut mono[..HOP] {
        *slot = samples.next().unwrap_or_default();
    }
    while frames.len() < limit {
        if cancelled.load(Ordering::Relaxed) {
            return Err("已取消音频分析".into());
        }
        let mut read = 0;
        for slot in &mut mono[HOP..] {
            let sample = samples.next();
            read += usize::from(sample.is_some());
            *slot = sample.filter(|value| value.is_finite()).unwrap_or_default();
        }
        if read == 0 {
            break;
        }
        for (i, (&sample, &window)) in mono.iter().zip(&taper).enumerate() {
            let target = i.reverse_bits() >> (usize::BITS - WINDOW.ilog2());
            bins[target] = (sample * window, 0.0);
        }
        for power in 1..=WINDOW.ilog2() {
            let span = 1 << power;
            for chunk in bins.chunks_exact_mut(span) {
                let (left, right) = chunk.split_at_mut(span / 2);
                for (i, (a, b)) in left.iter_mut().zip(right).enumerate() {
                    let (cos, sin) = twiddles[i * WINDOW / span];
                    let re = b.0 * cos - b.1 * sin;
                    let im = b.0 * sin + b.1 * cos;
                    *b = (a.0 - re, a.1 - im);
                    *a = (a.0 + re, a.1 + im);
                }
            }
        }
        let energy: [f32; BANDS] = std::array::from_fn(|i| {
            bins[edges[i]..edges[i + 1]]
                .iter()
                .map(|(re, im)| re * re + im * im)
                .sum::<f32>()
        });
        let mut code = 0;
        if energy.iter().sum::<f32>() > 0.003 {
            let bands = energy.map(|value| (value + 1e-6).ln());
            for i in 0..BANDS - 1 {
                let difference = bands[i] - bands[i + 1];
                let old = previous[i] - previous[i + 1];
                code |= u32::from(difference > 0.0) << i;
                code |= u32::from(difference > old) << (i + 16);
            }
            previous = bands;
        }
        frames.push(code);
        mono.copy_within(HOP.., 0);
    }
    if frames.iter().all(|&value| value == 0) {
        return Err("未找到可分析的音频".into());
    }
    Ok(frames)
}

fn similarity(query: &[u32], candidate: &[u32]) -> Option<(u8, f64)> {
    let active: Vec<_> = query
        .iter()
        .enumerate()
        .filter(|(_, code)| **code != 0)
        .collect();
    let stride = (active.len() / 36).max(1);
    let mut best = 0u32;
    let mut best_offset = 0isize;
    for offset in
        -(query.len() as isize - MIN_HITS as isize)..=candidate.len() as isize - MIN_HITS as isize
    {
        let mut bits = 0;
        let mut compared = 0;
        for &(i, &code) in active.iter().step_by(stride) {
            let pos = (i as isize + offset) as usize;
            if let Some(&other) = candidate.get(pos).filter(|&&other| other != 0) {
                bits += (code ^ other).count_ones();
                compared += 1;
            }
        }
        if compared * 4 >= active.len().div_ceil(stride) * 3
            && bits * 100 <= 29 * compared as u32 * 32
        {
            let (bits, count) = active
                .iter()
                .filter_map(|&(i, &code)| {
                    candidate
                        .get((i as isize + offset) as usize)
                        .filter(|&&other| other != 0)
                        .map(|&other| (code ^ other).count_ones())
                })
                .fold((0, 0), |(bits, count), distance| {
                    (bits + distance, count + 1)
                });
            if count >= MIN_HITS as u32 && count as usize * 4 >= active.len() * 3 {
                let score = 100 - bits * 100 / (32 * count);
                if score > best {
                    best = score;
                    best_offset = offset;
                }
            }
        }
    }
    (best >= 74).then(|| {
        let seconds = (best_offset.max(0) as f64) * (HOP as f64 / RATE as f64);
        (best as u8, seconds)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic(seconds: usize, seed: u64) -> Vec<f32> {
        let mut rng = fastrand::Rng::with_seed(seed);
        let phrase = (0..seconds * 10)
            .map(|_| std::array::from_fn::<f32, 4, _>(|_| rng.u32(180..3500) as f32))
            .collect::<Vec<_>>();
        (0..seconds * RATE as usize)
            .map(|i| {
                let time = i as f32 / RATE as f32;
                let notes = phrase[(i * 10 / RATE as usize).min(phrase.len() - 1)];
                notes
                    .into_iter()
                    .enumerate()
                    .map(|(i, frequency)| {
                        (std::f32::consts::TAU * frequency * time).sin() * (0.2 / (i + 1) as f32)
                    })
                    .sum()
            })
            .collect()
    }

    #[test]
    fn audio_index_matches_offset_and_gain_and_rejects_unrelated_audio() {
        let samples = synthetic(13, 10);
        let different = synthetic(13, 20);
        let cancelled = AtomicBool::new(false);
        let analyze =
            |samples: Vec<f32>| fingerprint(samples.into_iter(), MAX_FRAMES, &cancelled).unwrap();
        let start = RATE as usize * 4 + 310;
        let query = samples[start..start + RATE as usize * 5]
            .iter()
            .map(|sample| *sample * 0.31)
            .collect::<Vec<_>>();
        let query = analyze(query);
        let matched = similarity(&query, &analyze(samples)).unwrap();
        assert!(matched.0 >= 82);
        assert!((matched.1 - 4.0).abs() < 0.6, "offset={}", matched.1);
        assert!(similarity(&query, &analyze(different)).is_none());
    }

    #[test]
    fn indexes_hidden_copies_and_does_not_load_a_cache_for_another_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let dir = root.join("epic");
        let other_dir = root.join("gufeng");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&other_dir).unwrap();
        let source = synthetic(6, 12);
        let scaled: Vec<f32> = source.iter().map(|s| s * 0.6).collect();
        crate::library::tts::write_wave(&dir.join("same.wav"), RATE, &source, false).unwrap();
        fs::copy(dir.join("same.wav"), dir.join("same.mp3")).unwrap();
        crate::library::tts::write_wave(&other_dir.join("renamed_copy.wav"), RATE, &scaled, false)
            .unwrap();
        let groups = [String::from("epic"), String::from("gufeng")];
        let progress = Progress::default();
        let index = refresh(root.clone(), &groups, None, false, &progress)
            .unwrap()
            .unwrap();
        let selected = FileId {
            folder_id: String::new(),
            category: "epic".into(),
            name: "same.wav".into(),
            song_key: "epic/same".into(),
        };
        let duplicates = index.duplicates(&HashSet::from([selected.clone()]));
        assert_eq!(duplicates.len(), 1);
        assert_eq!(duplicates[0].files[0].0, selected);
        assert_eq!(duplicates[0].files.len(), 3);
        assert!(duplicates[0].similarity >= 85);
        let cache = temp.path().join("index.json");
        index.save(&cache).unwrap();
        assert!(Index::load(&cache, &root).is_some());
        assert!(Index::load(&cache, &temp.path().join("other")).is_none());
        assert!(
            refresh(root, &groups, Some(&index), false, &Progress::default())
                .unwrap()
                .is_none()
        );
    }

    fn library_with_two_tracks() -> (tempfile::TempDir, PathBuf, Vec<f32>, Vec<f32>) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let dir = root.join("epic");
        fs::create_dir_all(&dir).unwrap();
        let first = synthetic(12, 31);
        let second = synthetic(12, 47);
        crate::library::tts::write_wave(&dir.join("a.wav"), RATE, &first, false).unwrap();
        crate::library::tts::write_wave(&dir.join("b.wav"), RATE, &second, false).unwrap();
        (temp, root, first, second)
    }

    #[test]
    fn index_cache_round_trips_chroma_and_embeddings() {
        let (temp, root, _, _) = library_with_two_tracks();
        let groups = [String::from("epic")];
        let mut index = refresh(root.clone(), &groups, None, false, &Progress::default())
            .unwrap()
            .unwrap();
        assert!(index.items.iter().all(|item| item.has_chroma()));
        assert_eq!(index.embedding_pending(MODEL_ID), 2);

        let fake: Vec<(u32, Vec<f32>)> = (0..4)
            .map(|window| {
                let mut vector = vec![0.0_f32; EMBEDDING_DIM];
                vector[window] = 1.0;
                (window as u32 * 1000, vector)
            })
            .collect();
        let applied = index.apply_embeddings(
            MODEL_ID,
            index
                .embedding_candidates(MODEL_ID)
                .into_iter()
                .map(|(file, _)| (file, fake.clone()))
                .collect(),
        );
        assert_eq!(applied, 2);
        assert_eq!(index.embedding_counts(MODEL_ID), (2, 2));
        assert_eq!(index.embedding_pending(MODEL_ID), 0);

        let cache = temp.path().join("index.json");
        index.save(&cache).unwrap();
        let roots = vec![IndexedRoot {
            folder_id: String::new(),
            path: root.clone(),
            legacy_key: true,
        }];
        let loaded = Index::load_many(&cache, &roots).unwrap();
        assert_eq!(loaded.items.len(), 2);
        for (before, after) in index.items.iter().zip(&loaded.items) {
            assert_eq!(before.chroma, after.chroma);
            assert_eq!(before.embeddings, after.embeddings);
            assert_eq!(before.embedding_offsets_ms, after.embedding_offsets_ms);
            assert_eq!(before.embedding_model, after.embedding_model);
        }
    }

    #[test]
    fn embedding_plan_apply_and_search_rank_the_same_track_first() {
        let (_temp, root, first, _) = library_with_two_tracks();
        let groups = [String::from("epic")];
        let mut index = refresh(root.clone(), &groups, None, false, &Progress::default())
            .unwrap()
            .unwrap();
        let embedding = SoundEmbedding::new();
        assert!(embedding.ready(), "{:?}", embedding.status());

        let results: Vec<_> = index
            .embedding_candidates(MODEL_ID)
            .into_iter()
            .map(|(file, path)| (file, embedding.embed_track(&path).unwrap()))
            .collect();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|(_, windows)| windows.len() == 4));
        assert_eq!(index.apply_embeddings(MODEL_ID, results), 2);

        let query = embedding.embed_query(&root.join("epic/a.wav")).unwrap();
        assert!(!query.is_empty());
        let cancelled = AtomicBool::new(false);
        let hits = index.search_by_embedding(
            &query,
            &chroma::sequence(&first, RATE),
            None,
            10,
            &cancelled,
        );
        assert!(!hits.is_empty());
        assert_eq!(hits[0].file.name, "a.wav");
        assert_eq!(hits[0].kind, MatchKind::Similar);
        assert!(
            hits[0].similarity > 0.5,
            "similarity={}",
            hits[0].similarity
        );
    }

    #[test]
    fn search_merges_fingerprint_hits_and_reports_missing_embeddings() {
        let (_temp, root, _, _) = library_with_two_tracks();
        let groups = [String::from("epic")];
        let index = refresh(root.clone(), &groups, None, false, &Progress::default())
            .unwrap()
            .unwrap();
        let cancelled = AtomicBool::new(false);
        let query = Query::File(root.join("epic/a.wav"));

        let embedding = SoundEmbedding::new();
        let outcome = index
            .search(query, 10, &cancelled, Some(&embedding))
            .unwrap();
        assert!(
            outcome
                .hits
                .iter()
                .any(|hit| hit.kind == MatchKind::Recording && hit.file.name == "a.wav")
        );
        assert!(
            outcome
                .warnings
                .iter()
                .any(|warning| warning.contains("声纹尚未生成"))
        );

        let outcome = index
            .search(Query::File(root.join("epic/a.wav")), 10, &cancelled, None)
            .unwrap();
        assert!(
            outcome
                .warnings
                .iter()
                .any(|warning| warning.contains("跨版本声纹模型未就绪"))
        );
    }
}
