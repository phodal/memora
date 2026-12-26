//! Int8 scalar quantization for 1024-dimensional unit embeddings.
use memora_model::DIM;

#[derive(Clone, Debug)]
pub struct Quantized {
    pub scale: f32,
    pub values: [i8; DIM],
}

pub fn quantize(vector: &[f32]) -> Quantized {
    let mut peak = 0.0f32;
    for &value in vector.iter().take(DIM) {
        peak = peak.max(value.abs());
    }
    let scale = if peak > 0. { peak / 127. } else { 1. };
    let mut values = [0i8; DIM];
    for (slot, &value) in values.iter_mut().zip(vector.iter()) {
        *slot = (value / scale).round().clamp(-127., 127.) as i8;
    }
    Quantized { scale, values }
}

pub fn dot_i8(query: &Quantized, row: &Quantized) -> f32 {
    let mut sum = 0i32;
    for (a, b) in query.values.iter().zip(row.values.iter()) {
        sum += i32::from(*a) * i32::from(*b);
    }
    (sum as f32) * query.scale * row.scale
}

#[cfg(test)]
pub fn cosine_approx(query: &[f32], row: &Quantized) -> f32 {
    let q = quantize(query);
    dot_i8(&q, row).clamp(-1., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(seed: u64) -> Vec<f32> {
        let mut values = (0..DIM)
            .map(|i| {
                let x = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(i as u64 + 1)
                    .wrapping_mul(1442695040888963407);
                ((x >> 40) as f32 / ((1u32 << 24) as f32)) * 2. - 1.
            })
            .collect::<Vec<_>>();
        let norm = values.iter().map(|x| x * x).sum::<f32>().sqrt();
        for value in &mut values {
            *value /= norm;
        }
        values
    }

    #[test]
    fn int8_cosine_tracks_fp32_on_unit_vectors() {
        let query = unit(7);
        let mut max_err = 0.0f32;
        for seed in 1..40 {
            let row = unit(seed);
            let exact = query.iter().zip(&row).map(|(a, b)| a * b).sum::<f32>();
            let approx = cosine_approx(&query, &quantize(&row));
            max_err = max_err.max((exact - approx).abs());
        }
        assert!(max_err < 0.03, "max int8 cosine error {max_err}");
    }
}
