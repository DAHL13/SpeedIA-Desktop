use serde::{Deserialize, Serialize};

/// Computes the exact median of finite samples using `f64::total_cmp`.
pub fn compute_median(samples: &[f64]) -> Option<f64> {
    let mut clean: Vec<f64> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    if clean.is_empty() {
        return None;
    }
    clean.sort_by(f64::total_cmp);
    let mid = clean.len() / 2;
    if clean.len() % 2 == 1 {
        Some(clean[mid])
    } else {
        let a = clean[mid - 1];
        let b = clean[mid];
        Some(a / 2.0 + b / 2.0)
    }
}

/// Parsed single benchmark measurement combining prompt processing (pp) and generation (tg).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchMeasurement {
    pub pp_tokens_per_sec: f64,
    pub tg_tokens_per_sec: f64,
    pub pp_samples: Vec<f64>,
    pub tg_samples: Vec<f64>,
    pub repetitions: u32,
    pub n_prompt: u32,
    pub n_gen: u32,
    pub warmup_discarded: bool,
    pub elapsed_ms: u64,
    pub throttling_detected: bool,
    pub build_number: Option<u64>,
    pub build_commit: Option<String>,
    pub backends: Option<String>,
}

/// Categorized failure from a `llama-bench` invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BenchFailureKind {
    OutOfMemory { detail: String },
    Cancelled,
    Timeout,
    ProcessError { detail: String },
    InvalidOutput { detail: String },
}

impl std::fmt::Display for BenchFailureKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutOfMemory { detail } => write!(f, "out of memory: {detail}"),
            Self::Cancelled => f.write_str("benchmark cancelled"),
            Self::Timeout => f.write_str("benchmark timed out"),
            Self::ProcessError { detail } => write!(f, "llama-bench error: {detail}"),
            Self::InvalidOutput { detail } => write!(f, "invalid llama-bench output: {detail}"),
        }
    }
}

/// Detects out-of-memory errors across CPU, Vulkan, CUDA, ROCm, SYCL, and Metal outputs.
pub fn is_oom_output(stderr: &str, stdout: &str) -> bool {
    let combined = format!("{stderr}\n{stdout}").to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "out of memory",
        "outofdevicememory",
        "vk_error_out_of_device_memory",
        "vk_error_out_of_host_memory",
        "cudaerrormemoryallocation",
        "cuda error: out of memory",
        "hipoutofmemory",
        "failed to allocate",
        "memory allocation failed",
        "std::bad_alloc",
        "bad_alloc",
        "insufficient memory",
        "cannot allocate",
        "not enough memory",
    ];
    PATTERNS.iter().any(|p| combined.contains(p))
}

#[derive(Debug, Deserialize)]
struct RawBenchRow {
    #[serde(default)]
    build_commit: Option<String>,
    #[serde(default)]
    build_number: Option<u64>,
    #[serde(default)]
    backends: Option<String>,
    #[serde(default)]
    n_prompt: u32,
    #[serde(default)]
    n_gen: u32,
    #[serde(default)]
    avg_ts: f64,
    #[serde(default)]
    samples_ts: Vec<f64>,
}

/// Parses `llama-bench -o json` (or JSONL) stdout into a [`BenchMeasurement`] using medians.
pub fn parse_llama_bench_json(stdout: &str) -> Result<BenchMeasurement, BenchFailureKind> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err(BenchFailureKind::InvalidOutput {
            detail: "llama-bench produced empty stdout".to_owned(),
        });
    }

    let rows = extract_bench_rows(trimmed)?;

    let pp_row = rows
        .iter()
        .find(|r| r.n_prompt > 0 && r.n_gen == 0)
        .ok_or_else(|| BenchFailureKind::InvalidOutput {
            detail: "missing prompt-processing (pp) row in llama-bench output".to_owned(),
        })?;

    let tg_row = rows
        .iter()
        .find(|r| r.n_gen > 0 && r.n_prompt == 0)
        .ok_or_else(|| BenchFailureKind::InvalidOutput {
            detail: "missing token-generation (tg) row in llama-bench output".to_owned(),
        })?;

    let pp_samples: Vec<f64> = pp_row
        .samples_ts
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    let tg_samples: Vec<f64> = tg_row
        .samples_ts
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();

    let pp_tokens_per_sec = compute_median(&pp_samples)
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| (pp_row.avg_ts.is_finite() && pp_row.avg_ts > 0.0).then_some(pp_row.avg_ts))
        .ok_or_else(|| BenchFailureKind::InvalidOutput {
            detail: "pp measurement had no positive finite tok/s value".to_owned(),
        })?;

    let tg_tokens_per_sec = compute_median(&tg_samples)
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| (tg_row.avg_ts.is_finite() && tg_row.avg_ts > 0.0).then_some(tg_row.avg_ts))
        .ok_or_else(|| BenchFailureKind::InvalidOutput {
            detail: "tg measurement had no positive finite tok/s value".to_owned(),
        })?;

    let throttling_detected = tg_samples.len() >= 2
        && tg_samples
            .last()
            .zip(tg_samples.first())
            .is_some_and(|(last, first)| *first > 0.0 && *last < *first * 0.90);

    let repetitions = u32::try_from(tg_samples.len().max(pp_samples.len()))
        .unwrap_or(1)
        .max(1);

    Ok(BenchMeasurement {
        pp_tokens_per_sec,
        tg_tokens_per_sec,
        pp_samples,
        tg_samples,
        repetitions,
        n_prompt: pp_row.n_prompt,
        n_gen: tg_row.n_gen,
        warmup_discarded: true,
        elapsed_ms: 0,
        throttling_detected,
        build_number: tg_row.build_number.or(pp_row.build_number),
        build_commit: tg_row
            .build_commit
            .clone()
            .or_else(|| pp_row.build_commit.clone()),
        backends: tg_row.backends.clone().or_else(|| pp_row.backends.clone()),
    })
}

fn extract_bench_rows(trimmed: &str) -> Result<Vec<RawBenchRow>, BenchFailureKind> {
    // 1. Scan every `[` candidate for a complete JSON array of RawBenchRow using streaming
    //    deserialization so bracketed log lines before/after the array or `samples_ts: [...]`
    //    inside JSONL lines never corrupt parsing.
    for (idx, _) in trimmed.match_indices('[') {
        let mut stream =
            serde_json::Deserializer::from_str(&trimmed[idx..]).into_iter::<Vec<RawBenchRow>>();
        if let Some(Ok(rows)) = stream.next()
            && !rows.is_empty()
            && rows.iter().any(|r| r.n_prompt > 0 || r.n_gen > 0)
        {
            return Ok(rows);
        }
    }

    // 2. Fall back to JSONL (one or more JSON objects per line).
    let mut parsed_lines = Vec::new();
    for line in trimmed.lines() {
        let l = line.trim();
        if !l.starts_with('{') {
            continue;
        }
        let stream = serde_json::Deserializer::from_str(l).into_iter::<RawBenchRow>();
        for item in stream {
            match item {
                Ok(row) if row.n_prompt > 0 || row.n_gen > 0 => parsed_lines.push(row),
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }
    if parsed_lines.is_empty() {
        return Err(BenchFailureKind::InvalidOutput {
            detail: "no valid JSON or JSONL rows found in llama-bench stdout".to_owned(),
        });
    }
    Ok(parsed_lines)
}
