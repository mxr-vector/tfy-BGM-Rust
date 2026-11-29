//! 旋律（chroma）指纹：跨版本以声搜声的精细复核。
//!
//! CLAP 声纹擅长判断"像不像"，但对同风格的不同曲目常常只差几个千分点；
//! 这里把音频压成 2 Hz × 12 音级的和声序列，逐帧去均值并归一化，
//! 再按调性旋转（移调）与线性变速做最长时间对齐，用平均相似度排序。
//! 同一首的不同版本（翻唱、伴奏、移调、变速）会得到明显高于无关曲目的分数。
//!
//! 序列以 u8 量化落盘：12 字节/帧，3 分钟曲目约 4 KB，2000 首约 8 MB。

use crate::dsp;

pub const CHROMA_DIM: usize = 12;
/// 每帧覆盖的时长（秒）。
pub const FRAME_SECONDS: f64 = 0.5;
/// 单次对齐最多使用的查询帧数（60 秒）；更长的查询按首/中/尾截取。
pub const MAX_QUERY_FRAMES: usize = 120;
const FFT_SIZE: usize = 2048;
const MIN_FREQUENCY: f64 = 60.0;
const MAX_FREQUENCY: f64 = 2_000.0;
/// 允许的线性速度比例：翻唱/重制常有几 % 的整体速度差。
pub const SLOPES: [f32; 5] = [1.0, 0.92, 0.96, 1.04, 1.08];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChromaMatch {
    /// 对齐路径上的平均相似度，范围约 `[-1, 1]`。
    pub score: f32,
    /// 查询第一帧对应到曲目的帧序号。
    pub offset_frames: usize,
    /// 最佳调性旋转（半音数）。
    pub rotation: usize,
    /// 最佳速度比例。
    pub slope: f32,
}

impl ChromaMatch {
    pub fn offset_seconds(&self) -> f64 {
        self.offset_frames as f64 * FRAME_SECONDS
    }
}

/// 计算 2 Hz 的 chroma 序列；返回 `帧数 × 12` 个量化字节。
pub fn sequence(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let hop = (sample_rate as f64 * FRAME_SECONDS).round() as usize;
    if hop == 0 || samples.len() < FFT_SIZE {
        return Vec::new();
    }
    let window = dsp::hann_periodic(FFT_SIZE);
    let mut bands = Vec::new();
    for bin in 1..FFT_SIZE / 2 {
        let frequency = bin as f64 * sample_rate as f64 / FFT_SIZE as f64;
        if !(MIN_FREQUENCY..=MAX_FREQUENCY).contains(&frequency) {
            continue;
        }
        let midi = 69.0 + 12.0 * (frequency / 440.0).log2();
        bands.push((bin, (midi.round() as i32).rem_euclid(12) as usize));
    }
    if bands.is_empty() {
        return Vec::new();
    }

    let frames = (samples.len() - FFT_SIZE) / hop + 1;
    let mut output = Vec::with_capacity(frames * CHROMA_DIM);
    let mut real = vec![0.0_f64; FFT_SIZE];
    let mut imaginary = vec![0.0_f64; FFT_SIZE];
    for frame in 0..frames {
        let start = frame * hop;
        for index in 0..FFT_SIZE {
            real[index] = samples[start + index] as f64 * window[index];
            imaginary[index] = 0.0;
        }
        dsp::fft(&mut real, &mut imaginary);
        let mut energy = [0.0_f64; CHROMA_DIM];
        for &(bin, pitch_class) in &bands {
            energy[pitch_class] += (real[bin] * real[bin] + imaginary[bin] * imaginary[bin]).sqrt();
        }
        let mean = energy.iter().sum::<f64>() / CHROMA_DIM as f64;
        let mut frame_values = [0.0_f32; CHROMA_DIM];
        let mut norm = 0.0_f64;
        for (slot, value) in frame_values.iter_mut().zip(energy) {
            let centered = value - mean;
            *slot = centered as f32;
            norm += centered * centered;
        }
        if norm > 1e-12 {
            let scale = norm.sqrt() as f32;
            for value in &mut frame_values {
                *value /= scale;
            }
        }
        for value in frame_values {
            output.push(quantize(value));
        }
    }
    output
}

fn quantize(value: f32) -> u8 {
    ((value + 1.0) * 127.5).round().clamp(0.0, 255.0) as u8
}

fn dequantize(value: u8) -> f32 {
    value as f32 / 127.5 - 1.0
}

fn frames(bytes: &[u8]) -> Option<Vec<[f32; CHROMA_DIM]>> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(CHROMA_DIM) {
        return None;
    }
    Some(
        bytes
            .as_chunks::<CHROMA_DIM>()
            .0
            .iter()
            .map(|chunk| {
                let mut frame = [0.0_f32; CHROMA_DIM];
                for (slot, value) in frame.iter_mut().zip(chunk) {
                    *slot = dequantize(*value);
                }
                frame
            })
            .collect(),
    )
}

/// 把长查询切成至多三个 60 秒窗口（首/中/尾），返回 `(起始帧, 帧切片)`。
pub fn query_segments(bytes: &[u8]) -> Vec<(usize, &[u8])> {
    let total = bytes.len() / CHROMA_DIM;
    if total == 0 || !bytes.len().is_multiple_of(CHROMA_DIM) {
        return Vec::new();
    }
    let size = MAX_QUERY_FRAMES.min(total);
    if total <= MAX_QUERY_FRAMES {
        return vec![(0, bytes)];
    }
    let starts = [0, (total - size) / 2, total - size];
    let mut segments = Vec::with_capacity(3);
    for start in starts {
        let from = start * CHROMA_DIM;
        let to = (start + size) * CHROMA_DIM;
        segments.push((start, &bytes[from..to]));
    }
    segments
}

/// 在曲目序列中寻找查询片段的最佳对齐（调性旋转 + 线性变速）。
pub fn match_sequence(query: &[u8], track: &[u8]) -> Option<ChromaMatch> {
    match_sequence_with(query, track, &SLOPES)
}

pub fn match_sequence_with(query: &[u8], track: &[u8], slopes: &[f32]) -> Option<ChromaMatch> {
    let query = frames(query)?;
    let track = frames(track)?;
    let query_len = query.len();
    let track_len = track.len();
    if query_len == 0 || track_len == 0 {
        return None;
    }
    let mut matrix = vec![0.0_f32; query_len * track_len];
    let mut best: Option<ChromaMatch> = None;
    for rotation in 0..CHROMA_DIM {
        for (query_index, source) in query.iter().enumerate() {
            for (track_index, target) in track.iter().enumerate() {
                let mut dot = 0.0_f32;
                for index in 0..CHROMA_DIM {
                    dot += source[(index + rotation) % CHROMA_DIM] * target[index];
                }
                matrix[query_index * track_len + track_index] = dot;
            }
        }
        for &slope in slopes {
            if !(slope.is_finite() && slope > 0.0) {
                continue;
            }
            // 曲目比查询短时只对齐能放进曲目的那部分查询帧。
            let fit = (((track_len - 1) as f32) / slope).floor() as usize + 1;
            let path_len = query_len.min(fit);
            if path_len == 0 {
                continue;
            }
            let span = ((path_len - 1) as f32 * slope).round() as usize;
            if span >= track_len {
                continue;
            }
            let offsets = track_len - span;
            for offset in 0..offsets {
                let mut sum = 0.0_f32;
                for query_index in 0..path_len {
                    let track_index = offset + (query_index as f32 * slope).round() as usize;
                    sum += matrix[query_index * track_len + track_index];
                }
                let score = sum / path_len as f32;
                if best.as_ref().is_none_or(|current| score > current.score) {
                    best = Some(ChromaMatch {
                        score,
                        offset_frames: offset,
                        rotation,
                        slope,
                    });
                }
            }
        }
    }
    best
}

/// 查询与曲目之间的最佳对齐（自动拆分长查询）。
pub fn match_best(query: &[u8], track: &[u8]) -> Option<(ChromaMatch, usize)> {
    let segments = query_segments(query);
    let mut best: Option<(ChromaMatch, usize)> = None;
    for (start, segment) in segments {
        if let Some(found) = match_sequence(segment, track)
            && best
                .as_ref()
                .is_none_or(|(current, _)| found.score > current.score)
        {
            best = Some((found, start));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic(frames: usize, seed: f32) -> Vec<[f32; 12]> {
        (0..frames)
            .map(|index| {
                let mut frame = [0.0_f32; 12];
                for (pitch, value) in frame.iter_mut().enumerate() {
                    let angle = seed + index as f32 * 0.23 + pitch as f32 * 0.7;
                    *value = angle.sin() + 0.3 * (angle * 2.3).cos();
                }
                let mean = frame.iter().sum::<f32>() / 12.0;
                let mut norm = 0.0;
                for value in &mut frame {
                    *value -= mean;
                    norm += *value * *value;
                }
                let scale = norm.sqrt().max(1e-6);
                for value in &mut frame {
                    *value /= scale;
                }
                frame
            })
            .collect()
    }

    fn noise(frames: usize, seed: u32) -> Vec<[f32; 12]> {
        let mut state = seed;
        (0..frames)
            .map(|_| {
                let mut frame = [0.0_f32; 12];
                for value in &mut frame {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    *value = (state >> 8) as f32 / 16_777_216.0 - 0.5;
                }
                let mean = frame.iter().sum::<f32>() / 12.0;
                let mut norm = 0.0;
                for value in &mut frame {
                    *value -= mean;
                    norm += *value * *value;
                }
                let scale = norm.sqrt().max(1e-6);
                for value in &mut frame {
                    *value /= scale;
                }
                frame
            })
            .collect()
    }

    fn encode(frames: &[[f32; 12]]) -> Vec<u8> {
        frames
            .iter()
            .flat_map(|frame| frame.iter().map(|value| quantize(*value)))
            .collect()
    }

    #[test]
    fn finds_a_transposed_and_resampled_copy() {
        let track = synthetic(240, 0.4);
        let track_bytes = encode(&track);
        // 查询取中间一段、整体移调 3 个半音，并轻微变速。
        let start = 60;
        let mut query = Vec::new();
        let mut position = 0.0_f32;
        while position < 90.0 && start + position as usize + 1 < track.len() {
            let frame = track[start + position as usize];
            let mut rotated = [0.0_f32; 12];
            for (pitch, value) in frame.iter().enumerate() {
                rotated[(pitch + 3) % 12] = *value;
            }
            query.push(rotated);
            position += 1.04;
        }
        let query_bytes = encode(&query);
        let found = match_sequence(&query_bytes, &track_bytes).unwrap();
        assert!(found.score > 0.9, "score={}", found.score);
        assert!(
            (found.offset_frames as i64 - start as i64).abs() <= 2,
            "offset={}",
            found.offset_frames
        );
        assert!(
            (found.rotation as i64 - 3).abs() <= 1 || found.rotation == 9,
            "rotation={}",
            found.rotation
        );
    }

    #[test]
    fn unrelated_sequences_score_low() {
        let left = encode(&noise(160, 7));
        let right = encode(&noise(160, 91_337));
        let found = match_sequence(&left, &right).unwrap();
        assert!(found.score < 0.35, "score={}", found.score);
    }

    #[test]
    fn short_tracks_are_handled() {
        let long = encode(&synthetic(200, 0.2));
        let short = encode(&synthetic(30, 0.2));
        assert!(match_sequence(&long, &short).is_some());
    }

    #[test]
    fn long_queries_are_split_into_segments() {
        let bytes = encode(&synthetic(400, 0.3));
        let segments = query_segments(&bytes);
        assert_eq!(segments.len(), 3);
        assert!(
            segments
                .iter()
                .all(|(_, segment)| segment.len() == MAX_QUERY_FRAMES * CHROMA_DIM)
        );
        assert_eq!(segments[0].0, 0);
        assert_eq!(segments[2].0, 400 - MAX_QUERY_FRAMES);
    }

    #[test]
    fn malformed_payloads_are_rejected() {
        assert!(match_sequence(&[], &[1, 2, 3]).is_none());
        assert!(match_sequence(&[1, 2], &[1, 2, 3]).is_none());
        assert!(query_segments(&[0; 11]).is_empty());
    }
}
