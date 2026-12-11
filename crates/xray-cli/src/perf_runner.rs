use std::process::Command;

/// Parsed hardware PMU counters from Linux `perf stat -x ,`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PerfCounters {
    pub cycles: Option<u64>,
    pub instructions: Option<u64>,
    pub l1d_load_misses: Option<u64>,
    pub llc_load_misses: Option<u64>,
    pub branch_misses: Option<u64>,
}

/// Parses CSV lines produced by `perf stat -x , -e cycles,instructions,L1-dcache-load-misses,LLC-load-misses,branch-misses`.
#[must_use]
pub fn parse_perf_stat_csv(stderr_csv: &str) -> PerfCounters {
    let mut out = PerfCounters::default();
    for line in stderr_csv.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split(',').collect();
        if cols.len() < 3 {
            continue;
        }
        let Ok(val) = cols[0].trim().parse::<u64>() else {
            // Handles `<not supported>` or `<not counted>`.
            continue;
        };
        let event = cols[2].trim();
        if event.starts_with("cycles") {
            out.cycles = Some(val);
        } else if event.starts_with("instructions") {
            out.instructions = Some(val);
        } else if event.starts_with("L1-dcache-load-misses") {
            out.l1d_load_misses = Some(val);
        } else if event.starts_with("LLC-load-misses") {
            out.llc_load_misses = Some(val);
        } else if event.starts_with("branch-misses") {
            out.branch_misses = Some(val);
        }
    }
    out
}

/// Runs `perf stat` on Linux hosts; returns `None` cleanly on macOS or when `perf` is unavailable.
pub fn run_perf_stat_if_supported(args: &[&str]) -> Option<Result<PerfCounters, String>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let check = Command::new("perf").arg("--version").output().ok()?;
    if !check.status.success() {
        return None;
    }

    let mut cmd = Command::new("perf");
    cmd.args([
        "stat",
        "-x",
        ",",
        "-e",
        "cycles,instructions,L1-dcache-load-misses,LLC-load-misses,branch-misses",
        "--",
    ]);
    cmd.args(args);

    match cmd.output() {
        Ok(out) if out.status.success() => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            Some(Ok(parse_perf_stat_csv(&stderr)))
        }
        Ok(out) => Some(Err(String::from_utf8_lossy(&out.stderr).into_owned())),
        Err(e) => Some(Err(format!("perf exec error: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_perf_csv_including_not_supported_entries() {
        let sample = "\
1234567,,cycles,1000000,100.00,,
2468012,,instructions,1000000,100.00,2.00,insn per cycle
45120,,L1-dcache-load-misses,1000000,100.00,,
<not supported>,,LLC-load-misses,0,100.00,,
9812,,branch-misses,1000000,100.00,,
";
        let parsed = parse_perf_stat_csv(sample);
        assert_eq!(parsed.cycles, Some(1_234_567));
        assert_eq!(parsed.instructions, Some(2_468_012));
        assert_eq!(parsed.l1d_load_misses, Some(45_120));
        assert_eq!(parsed.llc_load_misses, None);
        assert_eq!(parsed.branch_misses, Some(9_812));
    }
}
