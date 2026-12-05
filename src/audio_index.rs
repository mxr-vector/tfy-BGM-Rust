//! 本地指纹索引、片段匹配和重复文件候选。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::BufReader;
use std::num::{NonZeroU16, NonZeroU32};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::SystemTime;

use bgm_core::{audio_embedding, chroma};
use rodio::{Decoder, buffer::SamplesBuffer, source::UniformSourceIterator};
use serde::{Deserialize, Serialize};

mod embedding;

pub(crate) const EMBEDDING_DIR_NAME: &str = "sound-embedding";
pub(crate) const EMBEDDING_RUNTIME_MISSING: &str = "跨版本识别需要安装通用推理库";

const VERSION: u8 = 2;
const RATE: u32 = 11_025;
const WINDOW: usize = 2048;
const HOP: usize = 1024;
const BANDS: usize = 17;
const MAX_FRAMES: usize = RATE as usize * 30 * 60 / HOP;
const QUERY_FRAMES: usize = RATE as usize * 30 / HOP;
const MIN_HITS: usize = 12;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    features: Option<embedding::Features>,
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

    pub fn embedded(&self) -> usize {
        self.items
            .iter()
            .filter(|item| {
                item.features
                    .as_ref()
                    .is_some_and(embedding::Features::current)
            })
            .count()
    }

    pub fn complete_embeddings(&mut self, progress: &Progress) -> Result<usize, String> {
        let analyzer = embedding::Analyzer::discover()?;
        embedding::ensure_running(&progress.cancelled)?;
        analyzer.prepare()?;
        let files: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                item.error.is_none()
                    && !item
                        .features
                        .as_ref()
                        .is_some_and(embedding::Features::current)
            })
            .filter_map(|(position, item)| self.file_path(&item.file).map(|path| (position, path)))
            .collect();
        progress.total.store(files.len(), Ordering::Relaxed);
        let mut completed = 0;
        let mut first_error = None;
        for (done, (position, path)) in files.iter().enumerate() {
            embedding::ensure_running(&progress.cancelled)?;
            let item = &mut self.items[*position];
            if FileVersion::read(path) == Some(item.version) {
                match analyzer.track(path, &progress.cancelled) {
                    Ok(features) if FileVersion::read(path) == Some(item.version) => {
                        item.features = Some(features);
                        completed += 1;
                    }
                    Ok(_) => {}
                    Err(error) if first_error.is_none() => {
                        first_error = Some(format!("{}：{error}", item.file.name));
                    }
                    Err(_) => {}
                }
            }
            progress.complete.store(done + 1, Ordering::Relaxed);
        }
        embedding::ensure_running(&progress.cancelled)?;
        if completed == 0
            && let Some(error) = first_error
        {
            return Err(error);
        }
        Ok(completed)
    }

    pub fn search(
        &self,
        query: Query,
        limit: usize,
        cancelled: &AtomicBool,
    ) -> Result<SearchResult, String> {
        self.search_with(query, limit, cancelled, |query, cancelled| {
            embedding::Analyzer::discover().and_then(|analyzer| analyzer.query(query, cancelled))
        })
    }

    fn search_with(
        &self,
        query: Query,
        limit: usize,
        cancelled: &AtomicBool,
        analyze_query: impl FnOnce(&Query, &AtomicBool) -> Result<embedding::Features, String>,
    ) -> Result<SearchResult, String> {
        let limit = limit.clamp(1, 50);
        let query_path = match &query {
            Query::File(path) => fs::canonicalize(path).ok(),
            Query::Recording { .. } => None,
        };
        let own_file = |file: &FileId| {
            query_path.as_ref().is_some_and(|query_path| {
                self.file_path(file)
                    .and_then(|path| path.canonicalize().ok())
                    .as_ref()
                    == Some(query_path)
            })
        };
        let exact = self.search_recording(&query, limit, &own_file, cancelled);
        if self.embedded() == 0 || exact.as_ref().is_ok_and(|hits| hits.len() == limit) {
            return exact.map(|hits| SearchResult {
                hits,
                warning: None,
            });
        }
        match analyze_query(&query, cancelled) {
            Ok(features) => {
                let mut hits = exact.unwrap_or_default();
                let seen: HashSet<_> = hits.iter().map(|hit| hit.file.clone()).collect();
                let similar = self.search_versions(
                    &features,
                    |file| own_file(file) || seen.contains(file),
                    limit,
                    cancelled,
                )?;
                hits.extend(similar.into_iter().take(limit - hits.len()));
                Ok(SearchResult {
                    hits,
                    warning: None,
                })
            }
            Err(error) => {
                embedding::ensure_running(cancelled)?;
                exact.map(|hits| SearchResult {
                    hits,
                    warning: Some(format!("跨版本识别暂不可用：{error}")),
                })
            }
        }
    }

    fn search_versions(
        &self,
        query: &embedding::Features,
        exclude: impl Fn(&FileId) -> bool,
        limit: usize,
        cancelled: &AtomicBool,
    ) -> Result<Vec<Hit>, String> {
        let mut candidates = Vec::new();
        for item in &self.items {
            embedding::ensure_running(cancelled)?;
            let Some(features) = item.features.as_ref().filter(|features| features.current())
            else {
                continue;
            };
            if exclude(&item.file) {
                continue;
            }
            let best = features
                .windows
                .iter()
                .map(|(offset, vector)| {
                    let score = query
                        .windows
                        .iter()
                        .map(|(_, audio)| audio_embedding::cosine(audio, vector))
                        .max_by(f32::total_cmp)
                        .unwrap_or(0.);
                    (score, *offset)
                })
                .max_by(|left, right| left.0.total_cmp(&right.0));
            if let Some((score, offset)) = best
                && score >= 0.5
            {
                candidates.push((item, features, score, offset));
            }
        }
        candidates.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.file.cmp(&b.0.file)));
        candidates.truncate(24.max(limit));
        let rerank = !query.chroma.is_empty()
            && candidates
                .iter()
                .any(|(_, features, _, _)| !features.chroma.is_empty());
        let mut hits = Vec::new();
        for (item, features, cosine, offset) in candidates {
            embedding::ensure_running(cancelled)?;
            let (score, offset_seconds) = match chroma::match_best(&query.chroma, &features.chroma)
            {
                Some((found, _)) => (found.score, found.offset_seconds()),
                None if !rerank => (cosine, f64::from(offset) / 1000.),
                None => continue,
            };
            if score >= 0.15 {
                hits.push(Hit {
                    file: item.file.clone(),
                    score: (score.clamp(0., 1.) * 100.).round() as u8,
                    offset_seconds,
                    similar_version: true,
                });
            }
        }
        hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.file.cmp(&b.file)));
        Ok(hits)
    }

    fn search_recording(
        &self,
        query: &Query,
        limit: usize,
        exclude: impl Fn(&FileId) -> bool,
        cancelled: &AtomicBool,
    ) -> Result<Vec<Hit>, String> {
        let frames = match query {
            Query::File(path) => file_fingerprint(path, QUERY_FRAMES, cancelled)?,
            Query::Recording { rate, mono } => {
                let source = SamplesBuffer::new(NonZeroU16::MIN, *rate, mono.clone());
                fingerprint(
                    UniformSourceIterator::new(source, NonZeroU16::MIN, sample_rate()),
                    QUERY_FRAMES,
                    cancelled,
                )?
            }
        };
        if frames.iter().filter(|&&frame| frame != 0).count() < MIN_HITS {
            return Err("音频片段太短或缺少可辨认的声音".into());
        }
        let mut hits = Vec::new();
        for item in &self.items {
            if cancelled.load(Ordering::Relaxed) {
                return Err("已取消音频搜索".into());
            }
            if !exclude(&item.file)
                && let Some((score, offset_seconds)) = similarity(&frames, &item.frames)
            {
                hits.push(Hit {
                    file: item.file.clone(),
                    score,
                    offset_seconds,
                    similar_version: false,
                });
            }
        }
        hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.file.cmp(&b.file)));
        hits.truncate(limit.clamp(1, 50));
        Ok(hits)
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

pub struct Hit {
    pub file: FileId,
    pub score: u8,
    pub offset_seconds: f64,
    pub similar_version: bool,
}

pub struct SearchResult {
    pub hits: Vec<Hit>,
    pub warning: Option<String>,
}

pub fn embedding_availability() -> Result<(), String> {
    embedding::Analyzer::discover().map(drop)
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
                let result =
                    file_fingerprint(&path, MAX_FRAMES, &progress.cancelled).and_then(|frames| {
                        if FileVersion::read(&path) != Some(version) {
                            return Err("文件在扫描时发生变化".into());
                        }
                        Ok(frames)
                    });
                match result {
                    Ok(frames) => Item {
                        file,
                        version,
                        frames,
                        error: None,
                        features: None,
                    },
                    Err(error) => Item {
                        file,
                        version,
                        frames: Vec::new(),
                        error: Some(error),
                        features: None,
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

fn file_fingerprint(path: &Path, limit: usize, cancelled: &AtomicBool) -> Result<Vec<u32>, String> {
    let file = File::open(path).map_err(|error| format!("无法打开音频：{error}"))?;
    let source = Decoder::try_from(file).map_err(|error| format!("无法解码音频：{error}"))?;
    let samples = UniformSourceIterator::new(source, NonZeroU16::MIN, sample_rate());
    fingerprint(samples, limit, cancelled)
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
    #[ignore = "requires the bundled CLAP model and a compatible sherpa ONNX Runtime"]
    fn recognizes_a_transposed_fixture_with_real_clap_and_keeps_old_fingerprints() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let dir = root.join("epic");
        fs::create_dir_all(&dir).unwrap();
        let notes = [60_i32, 64, 67, 65, 72, 69, 62, 67, 71, 65, 64, 60];
        let arrange = |shift: i32, overtone: f32| -> Vec<f32> {
            (0..notes.len() * RATE as usize)
                .map(|frame| {
                    let time = (frame % RATE as usize) as f32 / RATE as f32;
                    let pitch = notes[frame / RATE as usize] + shift;
                    let frequency = 440. * 2_f32.powf((pitch - 69) as f32 / 12.);
                    let phase = std::f32::consts::TAU * frequency * time;
                    let envelope = (time * 40.).min(1.) * ((1. - time) * 20.).min(1.);
                    (phase.sin() * 0.28 + (phase * 2.).sin() * overtone) * envelope
                })
                .collect()
        };
        let m = crate::library::tts::write_wave;
        let reference = dir.join("fixture-original.wav");
        let exact = temp.path().join("exact.wav");
        let version = temp.path().join("different-key.wav");
        let original = arrange(0, 0.12);
        m(&reference, RATE, &original, false).unwrap();
        m(&exact, RATE, &original, false).unwrap();
        m(&version, RATE, &arrange(5, 0.2), false).unwrap();
        let groups = ["epic".into()];
        let progress = Progress::default();
        let mut index = refresh(root.clone(), &groups, None, false, &progress)
            .unwrap()
            .unwrap();
        let cache = temp.path().join("index.json");
        index.save(&cache).unwrap();
        assert!(!fs::read_to_string(&cache).unwrap().contains("\"features\""));
        assert_eq!(Index::load(&cache, &root).unwrap().embedded(), 0);
        let abort = Progress::default();
        abort.cancelled.store(true, Ordering::Relaxed);
        assert!(index.complete_embeddings(&abort).is_err());
        assert_eq!(index.embedded(), 0);
        assert_eq!(index.complete_embeddings(&progress).unwrap(), 1);
        index.save(&cache).unwrap();
        let index = Index::load(&cache, &root).unwrap();
        assert_eq!(index.embedded(), 1);
        let fallback = index
            .search_with(
                Query::File(exact.clone()),
                10,
                &progress.cancelled,
                |_, _| Err("测试运行库缺失".into()),
            )
            .unwrap();
        assert_eq!(fallback.hits[0].score, 100);
        assert!(!fallback.hits[0].similar_version);
        assert!(fallback.warning.unwrap().contains("测试运行库缺失"));
        let exact = index
            .search(Query::File(exact), 10, &progress.cancelled)
            .unwrap();
        assert_eq!(exact.hits.len(), 1);
        assert!(!exact.hits[0].similar_version);
        assert_eq!(exact.hits[0].score, 100);
        let recording = index
            .search(
                Query::Recording {
                    rate: sample_rate(),
                    mono: original,
                },
                10,
                &progress.cancelled,
            )
            .unwrap();
        assert!(recording.hits[0].score >= 82);
        assert!(!recording.hits[0].similar_version);

        let version = index
            .search(Query::File(version), 10, &progress.cancelled)
            .unwrap();
        assert_eq!(version.hits.len(), 1, "{:?}", version.warning);
        assert!(version.hits[0].similar_version);
        assert_eq!(version.hits[0].file.name, "fixture-original.wav");
        assert!(
            version.hits[0].score >= 60,
            "score={}",
            version.hits[0].score
        );
        assert!(
            index
                .search(Query::File(reference.clone()), 10, &progress.cancelled)
                .unwrap()
                .hits
                .is_empty()
        );
        m(&reference, RATE, &arrange(-3, 0.05), false).unwrap();
        let updated = refresh(root, &groups, Some(&index), false, &Progress::default())
            .unwrap()
            .unwrap();
        assert_eq!(updated.embedded(), 0);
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
}
