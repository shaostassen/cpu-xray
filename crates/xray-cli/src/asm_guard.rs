#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AsmFunctionProfile {
    pub name: String,
    pub total_insns: usize,
    pub mem_ops: usize,
    pub simd_ops: usize,
    pub cond_branches: usize,
    pub cmov_csel_ops: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriftStatus {
    Clean,
    Warning(Vec<String>),
    Refused(String),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DriftExpectations {
    pub expect_mem_ops: bool,
    pub expect_cond_branch: bool,
    pub allow_simd_asymmetry: bool,
}

/// Extracts the raw instruction lines for `symbol_name` from emitted assembly text.
pub fn extract_asm_function_text(asm_text: &str, symbol_name: &str, max_lines: usize) -> Vec<String> {
    let mut in_fn = false;
    let mut lines = Vec::new();
    let target_macho = format!("_{symbol_name}:");
    let target_elf = format!("{symbol_name}:");

    for raw_line in asm_text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !in_fn {
            if trimmed.starts_with(&target_macho) || trimmed.starts_with(&target_elf) {
                in_fn = true;
                lines.push(trimmed.to_string());
            }
            continue;
        }
        if trimmed.starts_with(".cfi_endproc") || trimmed.starts_with(".size") {
            break;
        }
        if trimmed.starts_with('.') || trimmed.starts_with(';') || trimmed.starts_with("//") || trimmed.starts_with('#') {
            continue;
        }
        let code_only = strip_comment(trimmed).trim();
        if !code_only.starts_with('L') && code_only.ends_with(':') {
            break;
        }
        lines.push(trimmed.to_string());
        if lines.len() >= max_lines {
            break;
        }
    }
    lines
}

/// Parses assembly emitted by `clang -O2/-O3 -S` (Apple arm64 or Linux x86_64) for `symbol_name`.
pub fn analyze_asm_function(asm_text: &str, symbol_name: &str) -> Option<AsmFunctionProfile> {
    let mut in_fn = false;
    let mut profile = AsmFunctionProfile {
        name: symbol_name.to_string(),
        ..AsmFunctionProfile::default()
    };

    let target_macho = format!("_{symbol_name}:");
    let target_elf = format!("{symbol_name}:");

    for raw_line in asm_text.lines() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        if !in_fn {
            if line == target_macho || line == target_elf {
                in_fn = true;
            }
            continue;
        }

        // Stop at end-of-function directives or the next top-level symbol label.
        if line.starts_with(".cfi_endproc") || line.starts_with(".size") {
            break;
        }
        if line.ends_with(':') && !line.starts_with('.') && !line.starts_with("L") {
            break;
        }
        if line.starts_with('.') {
            continue;
        }

        profile.total_insns += 1;
        classify_instruction(line, &mut profile);
    }

    if in_fn { Some(profile) } else { None }
}

fn strip_comment(line: &str) -> &str {
    // Arm64 clang uses `//` or `;`, x86_64 uses `#`.
    let mut end = line.len();
    for marker in ["//", ";", "#"] {
        if let Some(pos) = line.find(marker) {
            end = end.min(pos);
        }
    }
    &line[..end]
}

fn classify_instruction(line: &str, profile: &mut AsmFunctionProfile) {
    let mut parts = line.split_whitespace();
    let Some(raw_mnemonic) = parts.next() else {
        return;
    };
    let mnemonic = raw_mnemonic.to_ascii_lowercase();
    let operands = line[raw_mnemonic.len()..].to_ascii_lowercase();

    // Memory ops: arm64 brackets `[...]`, or x86_64 `(...)` memory addressing excluding `lea`.
    let is_arm_mem = operands.contains('[')
        && (mnemonic.starts_with("ld") || mnemonic.starts_with("st"));
    let is_x86_mem = operands.contains('(')
        && !mnemonic.starts_with("lea")
        && !mnemonic.starts_with("call")
        && !mnemonic.starts_with("jmp");
    if is_arm_mem || is_x86_mem {
        profile.mem_ops += 1;
    }

    // SIMD / vector instructions (arm64 NEON `.4s`/`.2d`/`q`-reg/fmla or x86 xmm/ymm/zmm).
    let lower_line = line.to_ascii_lowercase();
    if lower_line.contains(".4s")
        || lower_line.contains(".2d")
        || lower_line.contains(".8h")
        || lower_line.contains(".16b")
        || operands.contains("xmm")
        || operands.contains("ymm")
        || operands.contains("zmm")
        || mnemonic.starts_with("fmla")
        || mnemonic.starts_with("vp")
    {
        profile.simd_ops += 1;
    }

    // Conditional branches (arm64 `b.eq`, `cbz`, `cbnz`, `tbz`, `tbnz`; x86 `j*` except `jmp`).
    if mnemonic.starts_with("b.")
        || matches!(
            mnemonic.as_str(),
            "cbz" | "cbnz" | "tbz" | "tbnz"
        )
        || (mnemonic.starts_with('j') && mnemonic != "jmp" && mnemonic != "jmpq")
    {
        profile.cond_branches += 1;
    }

    // Branchless conditional moves / selects (`csel`, `cset`, `csinc`, `csinv`, `cmov*`, `set*`).
    if mnemonic.starts_with("csel")
        || mnemonic.starts_with("cset")
        || mnemonic.starts_with("csinc")
        || mnemonic.starts_with("csinv")
        || mnemonic.starts_with("cmov")
    {
        profile.cmov_csel_ops += 1;
    }
}

/// Evaluates whether emitted assembly for variants A & B matches benchmark assumptions.
pub fn evaluate_codegen_drift(
    a: &AsmFunctionProfile,
    b: &AsmFunctionProfile,
    expect: DriftExpectations,
) -> DriftStatus {
    if a.total_insns <= 3 || b.total_insns <= 3 {
        return DriftStatus::Refused(format!(
            "dead-code elimination suspected ({}={} insns, {}={} insns)",
            a.name, a.total_insns, b.name, b.total_insns
        ));
    }

    if expect.expect_mem_ops && (a.mem_ops == 0 || b.mem_ops == 0) {
        return DriftStatus::Refused(format!(
            "memory kernel emitted zero memory ops ({}={}, {}={})",
            a.name, a.mem_ops, b.name, b.mem_ops
        ));
    }

    if expect.expect_cond_branch {
        for fn_prof in [a, b] {
            // A loop kernel always has >= 1 loop-backedge branch; if cmov/csel is present and
            // cond_branches <= 1, the inner data-dependent `if` collapsed into a branchless select.
            if fn_prof.cmov_csel_ops > 0 && fn_prof.cond_branches <= 1 {
                return DriftStatus::Refused(format!(
                    "{} collapsed conditional branch to branchless select ({} cond_branches, {} cmov/csel ops)",
                    fn_prof.name, fn_prof.cond_branches, fn_prof.cmov_csel_ops
                ));
            }
            if fn_prof.cond_branches == 0 {
                return DriftStatus::Refused(format!(
                    "{} emitted zero conditional branches",
                    fn_prof.name
                ));
            }
        }
    }

    let mut warnings = Vec::new();
    let a_simd = a.simd_ops > 0;
    let b_simd = b.simd_ops > 0;
    if !expect.allow_simd_asymmetry && a_simd != b_simd {
        warnings.push(format!(
            "asymmetric SIMD vectorization ({}={} simd ops, {}={} simd ops)",
            a.name, a.simd_ops, b.name, b.simd_ops
        ));
    }

    if warnings.is_empty() {
        DriftStatus::Clean
    } else {
        DriftStatus::Warning(warnings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_dce_stub_and_refuses() {
        let asm = r#"
_variant_a:
    mov w0, #0
    ret
.cfi_endproc
_variant_b:
    ldr x0, [x0]
    add x0, x0, #1
    str x0, [x1]
    ret
.cfi_endproc
"#;
        let a = analyze_asm_function(asm, "variant_a").unwrap();
        let b = analyze_asm_function(asm, "variant_b").unwrap();
        assert_eq!(a.total_insns, 2);
        assert!(matches!(
            evaluate_codegen_drift(&a, &b, DriftExpectations { expect_mem_ops: true, ..Default::default() }),
            DriftStatus::Refused(_)
        ));
    }

    #[test]
    fn detects_arm64_csel_collapse_on_branch_kernel() {
        let loop_with_collapsed_if = r#"
_branch_sum:
    ldr w8, [x0], #4
    cmp w8, #128
    add x9, x1, x8
    csel x1, x9, x1, ge
    subs x2, x2, #1
    b.ne _branch_sum
    ret
.cfi_endproc
"#;
        let p_loop = analyze_asm_function(loop_with_collapsed_if, "branch_sum").unwrap();
        assert_eq!(p_loop.mem_ops, 1);
        assert_eq!(p_loop.cmov_csel_ops, 1);
        assert_eq!(p_loop.cond_branches, 1);
        assert!(matches!(
            evaluate_codegen_drift(
                &p_loop,
                &p_loop,
                DriftExpectations {
                    expect_cond_branch: true,
                    ..Default::default()
                }
            ),
            DriftStatus::Refused(_)
        ));
    }

    #[test]
    fn flags_asymmetric_simd_vectorization_warning() {
        let asm = r#"
_aos_loop:
    ldr d0, [x0]
    ldr d1, [x0, #24]
    fadd d0, d0, d1
    ret
.cfi_endproc
_soa_loop:
    ldr q0, [x0]
    ldr q1, [x1]
    fadd.2d v0, v0, v1
    ret
.cfi_endproc
"#;
        let a = analyze_asm_function(asm, "aos_loop").unwrap();
        let b = analyze_asm_function(asm, "soa_loop").unwrap();
        assert_eq!(a.simd_ops, 0);
        assert_eq!(b.simd_ops, 1);
        assert!(matches!(
            evaluate_codegen_drift(&a, &b, DriftExpectations { expect_mem_ops: true, ..Default::default() }),
            DriftStatus::Warning(_)
        ));
    }

    #[test]
    fn extract_asm_skips_bb_comments_and_captures_body() {
        let asm = r#"
_kernel_variant_a: ; @kernel_variant_a
    .cfi_startproc
; %bb.0:
    cbz x2, LBB0_1
    ldr x0, [x1]
    ret
.cfi_endproc
"#;
        let extracted = extract_asm_function_text(asm, "kernel_variant_a", 32);
        assert_eq!(extracted.len(), 4);
        assert!(extracted[1].contains("cbz"));
        assert!(extracted[2].contains("ldr"));
    }
}
