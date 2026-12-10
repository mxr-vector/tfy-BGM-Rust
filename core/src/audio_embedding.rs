//! CLAP HTSAT 的音频前处理与向量工具（不依赖 ONNX）。
//!
//! 前处理与 HF `ClapFeatureExtractor` 的 `truncation="rand_trunc"` 分支保持一致：
//! 48 kHz 单声道、10 秒窗、periodic Hann、center reflect、power=2、
//! 64 维 slaney mel、floor 1e-10、dB 转换；输出按时间在前（1001 × 64）。
//! 模型内部的 BatchNorm 负责后续归一化，这里不重复做逐样本标准化。

use std::sync::OnceLock;

use crate::dsp;

pub const SAMPLE_RATE: u32 = 48_000;
pub const WINDOW_SAMPLES: usize = 480_000;
pub const WINDOW_SECONDS: f64 = WINDOW_SAMPLES as f64 / SAMPLE_RATE as f64;
pub const N_FFT: usize = 1024;
pub const HOP_LENGTH: usize = 480;
pub const MEL_BINS: usize = 64;
pub const FREQUENCY_BINS: usize = N_FFT / 2 + 1;
pub const FRAMES: usize = 1001;
pub const EMBEDDING_DIM: usize = 512;
pub const MIN_FREQUENCY: f64 = 50.0;
pub const MAX_FREQUENCY: f64 = 14_000.0;

/// 把任意长度的采样整理成恰好 10 秒：超长截前 10 秒，短则重复并截断。
///
/// 与 HF `ClapFeatureExtractor` 的 `repeatpad` 一致：整段重复到超过窗口后再截断，
/// 末尾不留静音。补零会让短片段（尤其 5–7 秒的麦克风查询）留下大段静音帧，
/// 把 CLAP 向量拉离整段音乐的曲库窗口。
pub fn fit_window(samples: &[f32]) -> Vec<f32> {
    let mut window = Vec::with_capacity(WINDOW_SAMPLES);
    if samples.is_empty() {
        window.resize(WINDOW_SAMPLES, 0.0);
        return window;
    }
    if samples.len() >= WINDOW_SAMPLES {
        window.extend_from_slice(&samples[..WINDOW_SAMPLES]);
        return window;
    }
    let repeats = WINDOW_SAMPLES / samples.len() + 1;
    for _ in 0..repeats {
        window.extend_from_slice(samples);
    }
    window.truncate(WINDOW_SAMPLES);
    window
}

fn hann() -> &'static [f64] {
    static HANN: OnceLock<Vec<f64>> = OnceLock::new();
    HANN.get_or_init(|| dsp::hann_periodic(N_FFT))
}

fn mel_filters() -> &'static [f64] {
    static FILTERS: OnceLock<Vec<f64>> = OnceLock::new();
    FILTERS.get_or_init(|| {
        dsp::slaney_mel_filterbank(
            FREQUENCY_BINS,
            MEL_BINS,
            MIN_FREQUENCY,
            MAX_FREQUENCY,
            SAMPLE_RATE,
        )
    })
}

fn reflect_index(index: isize, length: usize) -> usize {
    let length = length as isize;
    if length <= 1 {
        return 0;
    }
    let index = if index < 0 { -index } else { index };
    let index = if index >= length {
        2 * length - 2 - index
    } else {
        index
    };
    index.clamp(0, length - 1) as usize
}

/// 计算 10 秒窗的 log-mel：返回 `FRAMES × MEL_BINS` 的扁平矩阵（时间在前）。
pub fn logmel(samples: &[f32]) -> Vec<f32> {
    let waveform = fit_window(samples);
    let window = hann();
    let filters = mel_filters();
    let padding = N_FFT / 2;
    let mut output = vec![0.0_f32; FRAMES * MEL_BINS];
    let mut real = vec![0.0_f64; N_FFT];
    let mut imaginary = vec![0.0_f64; N_FFT];
    let mut power = vec![0.0_f64; FREQUENCY_BINS];
    for frame in 0..FRAMES {
        for offset in 0..N_FFT {
            let index = frame as isize * HOP_LENGTH as isize + offset as isize - padding as isize;
            real[offset] = waveform[reflect_index(index, waveform.len())] as f64 * window[offset];
            imaginary[offset] = 0.0;
        }
        dsp::fft(&mut real, &mut imaginary);
        for (bin, value) in power.iter_mut().enumerate() {
            *value = real[bin] * real[bin] + imaginary[bin] * imaginary[bin];
        }
        for mel in 0..MEL_BINS {
            let mut energy = 0.0;
            for (bin, value) in power.iter().enumerate() {
                energy += filters[bin * MEL_BINS + mel] * value;
            }
            output[frame * MEL_BINS + mel] = (10.0 * energy.max(1e-10).log10()) as f32;
        }
    }
    output
}

pub fn normalize_l2(vector: &mut [f32]) {
    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm > 1e-12 {
        for value in vector {
            *value /= norm;
        }
    }
}

pub fn cosine(left: &[f32], right: &[f32]) -> f32 {
    let mut dot = 0.0_f32;
    let mut left_norm = 0.0_f32;
    let mut right_norm = 0.0_f32;
    for (a, b) in left.iter().zip(right) {
        dot += a * b;
        left_norm += a * a;
        right_norm += b * b;
    }
    if left_norm <= 1e-12 || right_norm <= 1e-12 {
        return 0.0;
    }
    dot / (left_norm.sqrt() * right_norm.sqrt())
}

/// 为时长选择 10 秒窗的起点（毫秒）。
///
/// 长曲在有效区间内均匀取 `count` 个位置；短于一个窗口的曲目只取起点 0。
pub fn window_offsets_ms(duration_ms: u32, count: usize) -> Vec<u32> {
    const WINDOW_MS: u32 = (WINDOW_SECONDS * 1000.0) as u32;
    if duration_ms == 0 {
        return vec![0];
    }
    if duration_ms <= WINDOW_MS {
        return vec![0];
    }
    let count = count.max(1) as u64;
    let span = (duration_ms - WINDOW_MS) as u64;
    (0..count)
        .map(|index| ((span * (2 * index + 1)) / (2 * count)) as u32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(frequency: f64, seconds: f64) -> Vec<f32> {
        let samples = (SAMPLE_RATE as f64 * seconds) as usize;
        (0..samples)
            .map(|index| {
                (2.0 * std::f64::consts::PI * frequency * index as f64 / SAMPLE_RATE as f64).sin()
                    as f32
            })
            .collect()
    }

    #[test]
    fn fit_window_repeats_short_audio_and_crops_long_audio() {
        assert_eq!(fit_window(&[]).len(), WINDOW_SAMPLES);
        assert_eq!(fit_window(&[0.5; 240_000]).len(), WINDOW_SAMPLES);
        assert_eq!(fit_window(&[0.5; 600_000]).len(), WINDOW_SAMPLES);
        let repeated = fit_window(&[0.25; 240_000]);
        assert!((repeated[0] - 0.25).abs() < 1e-6);
        assert!((repeated[WINDOW_SAMPLES - 1] - 0.25).abs() < 1e-6);
        // 长度不能整除窗口时也要重复到最后一帧，而不是补零。
        let uneven = fit_window(&[0.5; 300_000]);
        assert!((uneven[WINDOW_SAMPLES - 1] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn silence_becomes_minus_100_db() {
        let features = logmel(&[0.0; 12_000]);
        assert_eq!(features.len(), FRAMES * MEL_BINS);
        let min = features.iter().cloned().fold(f32::INFINITY, f32::min);
        let max = features.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        assert!((min + 100.0).abs() < 1e-3, "{min}");
        assert!((max + 100.0).abs() < 1e-3, "{max}");
    }

    #[test]
    fn sine_energy_lands_in_the_expected_mel_band() {
        let features = logmel(&sine(440.0, 0.25));
        let mut means = vec![0.0_f32; MEL_BINS];
        for frame in 0..FRAMES {
            for mel in 0..MEL_BINS {
                means[mel] += features[frame * MEL_BINS + mel];
            }
        }
        let peak = means
            .iter()
            .enumerate()
            .max_by(|left, right| left.1.total_cmp(right.1))
            .map(|(mel, _)| mel)
            .unwrap();

        // 440 Hz 落在 FFT bin 9 附近；用滤波器组本身推出期望的 mel 序号。
        let filters = dsp::slaney_mel_filterbank(
            FREQUENCY_BINS,
            MEL_BINS,
            MIN_FREQUENCY,
            MAX_FREQUENCY,
            SAMPLE_RATE,
        );
        let expected = (0..MEL_BINS)
            .max_by(|left, right| {
                let left_weight = filters[9 * MEL_BINS + left] + filters[10 * MEL_BINS + left];
                let right_weight = filters[9 * MEL_BINS + right] + filters[10 * MEL_BINS + right];
                left_weight.total_cmp(&right_weight)
            })
            .unwrap();
        assert_eq!(peak, expected);
    }

    #[test]
    fn cosine_handles_parallel_and_orthogonal_vectors() {
        assert!((cosine(&[1.0, 0.0], &[2.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
    }

    #[test]
    fn window_offsets_stay_inside_the_track() {
        assert_eq!(window_offsets_ms(5_000, 4), vec![0]);
        assert_eq!(window_offsets_ms(0, 4), vec![0]);
        let offsets = window_offsets_ms(60_000, 4);
        assert_eq!(offsets.len(), 4);
        assert!(offsets.iter().all(|offset| *offset <= 50_000));
        assert!(offsets.windows(2).all(|pair| pair[0] < pair[1]));
    }
}
