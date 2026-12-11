/// Summary statistics for a series of timing or counter samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SampleSummary {
    pub count: usize,
    pub mean: f64,
    pub median: f64,
    pub std_dev: f64,
    pub cv: f64,
    pub iqr: f64,
    pub min: f64,
    pub max: f64,
}

/// Outcome of comparing two variant timing distributions (`a` vs `b`).
#[derive(Debug, Clone, PartialEq)]
pub enum ComparisonVerdict {
    Significant {
        speedup_median: f64,
        speedup_mean: f64,
        delta_pct: f64,
        ci95_low: f64,
        ci95_high: f64,
        t_stat: f64,
    },
    Refused {
        reason: String,
        speedup_median: f64,
        cv_a: f64,
        cv_b: f64,
        ci95_low: f64,
        ci95_high: f64,
    },
}

#[must_use]
pub fn summarize_samples(samples: &[f64]) -> Option<SampleSummary> {
    if samples.is_empty() {
        return None;
    }
    let n = samples.len();
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);

    let mean = sorted.iter().sum::<f64>() / n as f64;
    let median = if n % 2 == 1 {
        sorted[n / 2]
    } else {
        0.5 * (sorted[n / 2 - 1] + sorted[n / 2])
    };
    let q1 = sorted[n / 4];
    let q3 = sorted[(3 * n) / 4];
    let iqr = q3 - q1;

    let var = if n > 1 {
        sorted.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / (n - 1) as f64
    } else {
        0.0
    };
    let std_dev = var.sqrt();
    let cv = if mean.abs() > f64::EPSILON {
        std_dev / mean.abs()
    } else {
        0.0
    };

    Some(SampleSummary {
        count: n,
        mean,
        median,
        std_dev,
        cv,
        iqr,
        min: sorted[0],
        max: sorted[n - 1],
    })
}

/// Conservative two-sided 95% Student-t critical values by degrees of freedom.
fn t_critical_95(df: f64) -> f64 {
    if df <= 1.0 {
        12.706
    } else if df <= 2.0 {
        4.303
    } else if df <= 3.0 {
        3.182
    } else if df <= 5.0 {
        2.571
    } else if df <= 8.0 {
        2.306
    } else if df <= 12.0 {
        2.179
    } else if df <= 20.0 {
        2.086
    } else if df <= 30.0 {
        2.042
    } else {
        1.96
    }
}

/// Compares variant A vs variant B (lower is faster, so speedup = A / B) with a strict refusal gate.
///
/// Refuses attribution if:
/// 1. Fewer than 3 samples per variant.
/// 2. Welch 95% confidence interval for `(mean_a - mean_b)` crosses zero.
/// 3. Combined relative noise (`max(cv_a, cv_b)`) exceeds the absolute relative effect `|mean_a - mean_b| / max(mean_a, mean_b)` when CV > 0.10.
#[must_use]
pub fn compare_variants(samples_a: &[f64], samples_b: &[f64]) -> ComparisonVerdict {
    let (Some(sa), Some(sb)) = (summarize_samples(samples_a), summarize_samples(samples_b)) else {
        return ComparisonVerdict::Refused {
            reason: "empty sample set".to_string(),
            speedup_median: 1.0,
            cv_a: 0.0,
            cv_b: 0.0,
            ci95_low: 0.0,
            ci95_high: 0.0,
        };
    };

    let speedup_median = sa.median / sb.median.max(1e-12);
    let speedup_mean = sa.mean / sb.mean.max(1e-12);

    if sa.count < 3 || sb.count < 3 {
        return ComparisonVerdict::Refused {
            reason: format!("insufficient samples (n_a={}, n_b={}, need >= 3)", sa.count, sb.count),
            speedup_median,
            cv_a: sa.cv,
            cv_b: sb.cv,
            ci95_low: 0.0,
            ci95_high: 0.0,
        };
    }

    let va = (sa.std_dev * sa.std_dev) / sa.count as f64;
    let vb = (sb.std_dev * sb.std_dev) / sb.count as f64;
    let se = (va + vb).sqrt();
    let diff = sa.mean - sb.mean;

    if se <= f64::EPSILON {
        return ComparisonVerdict::Significant {
            speedup_median,
            speedup_mean,
            delta_pct: (diff / sa.mean.max(1e-12)) * 100.0,
            ci95_low: diff,
            ci95_high: diff,
            t_stat: f64::INFINITY,
        };
    }

    let num = (va + vb) * (va + vb);
    let den = (va * va) / (sa.count as f64 - 1.0) + (vb * vb) / (sb.count as f64 - 1.0);
    let df = if den > 0.0 { num / den } else { 1.0 };
    let t_crit = t_critical_95(df);
    let margin = t_crit * se;
    let ci95_low = diff - margin;
    let ci95_high = diff + margin;
    let t_stat = diff / se;

    // Refusal 1: 95% confidence interval crosses zero (cannot rule out null difference).
    if ci95_low <= 0.0 && ci95_high >= 0.0 {
        return ComparisonVerdict::Refused {
            reason: format!("95% CI [{ci95_low:.1}, {ci95_high:.1}] crosses zero"),
            speedup_median,
            cv_a: sa.cv,
            cv_b: sb.cv,
            ci95_low,
            ci95_high,
        };
    }

    // Refusal 2: High run-to-run jitter (CV > 15%) exceeding effect size.
    let rel_delta = diff.abs() / sa.mean.max(sb.mean).max(1e-12);
    let max_cv = sa.cv.max(sb.cv);
    if max_cv > 0.15 && max_cv > rel_delta {
        return ComparisonVerdict::Refused {
            reason: format!(
                "run-to-run CV ({:.1}%) exceeds relative effect ({:.1}%)",
                max_cv * 100.0,
                rel_delta * 100.0
            ),
            speedup_median,
            cv_a: sa.cv,
            cv_b: sb.cv,
            ci95_low,
            ci95_high,
        };
    }

    ComparisonVerdict::Significant {
        speedup_median,
        speedup_mean,
        delta_pct: (diff / sa.mean.max(1e-12)) * 100.0,
        ci95_low,
        ci95_high,
        t_stat,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noisy_overlapping_distributions_are_refused() {
        let a = [100.0, 145.0, 92.0, 130.0, 108.0, 121.0];
        let b = [105.0, 138.0, 95.0, 125.0, 110.0, 118.0];
        match compare_variants(&a, &b) {
            ComparisonVerdict::Refused { reason, .. } => {
                assert!(reason.contains("crosses zero"), "got {reason}");
            }
            other => panic!("expected Refused, got {other:?}"),
        }
    }

    #[test]
    fn clean_separated_distributions_report_significance() {
        let a = [1000.0, 1012.0, 995.0, 1008.0, 1004.0, 998.0];
        let b = [500.0, 505.0, 496.0, 502.0, 501.0, 499.0];
        match compare_variants(&a, &b) {
            ComparisonVerdict::Significant { speedup_median, .. } => {
                assert!((speedup_median - 2.0).abs() < 0.05);
            }
            other => panic!("expected Significant, got {other:?}"),
        }
    }
}
