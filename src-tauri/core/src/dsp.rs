//! 共享 DSP 基元：FFT、窗函数与 slaney mel 滤波器组。
//!
//! 这些函数只依赖 `std`，供音频指纹、调性估计与 CLAP 前处理共用，
//! 避免同一套 FFT / 滤波器逻辑在多个模块里各写一份。

/// 原地基 2 Cooley–Tukey FFT；`real.len()` 必须是 2 的幂。
pub(crate) fn fft(real: &mut [f64], imaginary: &mut [f64]) {
    let length = real.len();
    let mut reversed = 0;
    for index in 1..length {
        let mut bit = length >> 1;
        while reversed & bit != 0 {
            reversed ^= bit;
            bit >>= 1;
        }
        reversed ^= bit;
        if index < reversed {
            real.swap(index, reversed);
            imaginary.swap(index, reversed);
        }
    }
    let mut size = 2;
    while size <= length {
        let angle = -2.0 * std::f64::consts::PI / size as f64;
        let root_real = angle.cos();
        let root_imaginary = angle.sin();
        for start in (0..length).step_by(size) {
            let mut phase_real = 1.0;
            let mut phase_imaginary = 0.0;
            for offset in 0..size / 2 {
                let even = start + offset;
                let odd = even + size / 2;
                let odd_real = real[odd] * phase_real - imaginary[odd] * phase_imaginary;
                let odd_imaginary = real[odd] * phase_imaginary + imaginary[odd] * phase_real;
                real[odd] = real[even] - odd_real;
                imaginary[odd] = imaginary[even] - odd_imaginary;
                real[even] += odd_real;
                imaginary[even] += odd_imaginary;
                let next_real = phase_real * root_real - phase_imaginary * root_imaginary;
                phase_imaginary = phase_real * root_imaginary + phase_imaginary * root_real;
                phase_real = next_real;
            }
        }
        size <<= 1;
    }
}

/// periodic Hann（与 `torch.hann_window(periodic=True)` / numpy `hanning(N+1)[:-1]` 一致）。
pub(crate) fn hann_periodic(length: usize) -> Vec<f64> {
    (0..length)
        .map(|index| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * index as f64 / length as f64).cos())
        .collect()
}

fn hz_to_mel_slaney(frequency: f64) -> f64 {
    const MIN_LOG_HZ: f64 = 1_000.0;
    const MIN_LOG_MEL: f64 = 15.0;
    if frequency < MIN_LOG_HZ {
        3.0 * frequency / 200.0
    } else {
        MIN_LOG_MEL + (frequency / MIN_LOG_HZ).ln() / ((6.4_f64).ln() / 27.0)
    }
}

fn mel_to_hz_slaney(mel: f64) -> f64 {
    const MIN_LOG_HZ: f64 = 1_000.0;
    const MIN_LOG_MEL: f64 = 15.0;
    if mel < MIN_LOG_MEL {
        200.0 * mel / 3.0
    } else {
        MIN_LOG_HZ * (((6.4_f64).ln() / 27.0) * (mel - MIN_LOG_MEL)).exp()
    }
}

/// librosa / HF `mel_scale="slaney", norm="slaney"` 的三角滤波器组。
///
/// 返回 `num_bins × num_mels` 的扁平矩阵（行优先），与 HF `mel_filter_bank` 一致。
pub(crate) fn slaney_mel_filterbank(
    num_bins: usize,
    num_mels: usize,
    min_frequency: f64,
    max_frequency: f64,
    sample_rate: u32,
) -> Vec<f64> {
    let mel_min = hz_to_mel_slaney(min_frequency);
    let mel_max = hz_to_mel_slaney(max_frequency);
    let mut filter_freqs = Vec::with_capacity(num_mels + 2);
    for index in 0..num_mels + 2 {
        let ratio = index as f64 / (num_mels + 1) as f64;
        filter_freqs.push(mel_to_hz_slaney(mel_min + (mel_max - mel_min) * ratio));
    }
    let mut filters = vec![0.0; num_bins * num_mels];
    for bin in 0..num_bins {
        let frequency = sample_rate as f64 / 2.0 * bin as f64 / (num_bins - 1) as f64;
        for mel in 0..num_mels {
            let left = filter_freqs[mel];
            let center = filter_freqs[mel + 1];
            let right = filter_freqs[mel + 2];
            let lower = (frequency - left) / (center - left);
            let upper = (right - frequency) / (right - center);
            let weight = lower.min(upper).max(0.0);
            let enorm = 2.0 / (right - left);
            filters[bin * num_mels + mel] = weight * enorm;
        }
    }
    filters
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_finds_a_sine_bin() {
        let size = 1024;
        let mut real: Vec<f64> = (0..size)
            .map(|index| (2.0 * std::f64::consts::PI * 64.0 * index as f64 / size as f64).sin())
            .collect();
        let mut imaginary = vec![0.0; size];
        fft(&mut real, &mut imaginary);
        let magnitudes: Vec<f64> = (0..size / 2)
            .map(|bin| real[bin] * real[bin] + imaginary[bin] * imaginary[bin])
            .collect();
        let peak = magnitudes
            .iter()
            .enumerate()
            .max_by(|left, right| left.1.total_cmp(right.1))
            .map(|(bin, _)| bin)
            .unwrap();
        assert_eq!(peak, 64);
    }

    #[test]
    fn slaney_filters_cover_the_requested_range() {
        let filters = slaney_mel_filterbank(513, 64, 50.0, 14_000.0, 48_000);
        assert_eq!(filters.len(), 513 * 64);
        // 每根滤波器都应至少有一个非零权重。
        for mel in 0..64 {
            assert!(
                (0..513).any(|bin| filters[bin * 64 + mel] > 0.0),
                "mel {mel} is all zero"
            );
        }
    }
}
