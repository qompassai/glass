//! Render/compute capability layer: what this machine can actually
//! drive, and which backend serves which platform.
//!
//! The Owner's rule: leverage the platform's real stack — Mesa /
//! Vulkan, OpenGL, OpenCL, CUDA, OpenVINO — by *capability detection
//! at runtime*, never by hard dependency. A phone has no CUDA; a
//! Windows box may have no OpenVINO. Detection here is therefore
//! evidence-based: a backend is `detected` only when its runtime
//! library (or device node) is present on this host, and the report
//! carries the evidence path. The per-platform preference matrix is
//! design data, encoded once here and rendered by the TUI, the GUI,
//! and the agent card, so the three can never drift apart.

use serde::Serialize;

/// One backend's runtime verdict on this host.
#[derive(Debug, Clone, Serialize)]
pub struct BackendReport {
    /// Backend name, e.g. "vulkan".
    pub backend: &'static str,
    /// What the backend is for, in one line.
    pub role: &'static str,
    /// True only on positive evidence found on this host.
    pub detected: bool,
    /// The path or fact that proves presence (or "not found").
    pub evidence: String,
}

/// The ordered backend preference for one target platform.
#[derive(Debug, Clone, Serialize)]
pub struct PlatformPlan {
    /// Target triple family, e.g. "linux-aarch64".
    pub platform: &'static str,
    /// Backends in preference order; first detected wins at runtime.
    pub preferred: &'static [&'static str],
    /// The honest constraint that shapes this platform's plan.
    pub note: &'static str,
}

/// Library file names probed per backend on unix hosts.
#[cfg(unix)]
fn lib_candidates(backend: &str) -> &'static [&'static str] {
    match backend {
        "vulkan" => &["libvulkan.so.1"],
        "opengl" => &["libGL.so.1", "libOpenGL.so.0"],
        "opengl-es" => &["libGLESv2.so.2"],
        "opencl" => &["libOpenCL.so.1"],
        "cuda" => &["libcuda.so.1"],
        "openvino" => &["libopenvino.so", "libopenvino.so.1"],
        _ => &[],
    }
}

/// Directory prefixes searched for a runtime library, in order.
#[cfg(unix)]
const LIB_DIRS: &[&str] = &[
    "/usr/lib",
    "/usr/lib64",
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib/aarch64-linux-gnu",
    "/usr/local/lib",
    "/opt/intel/openvino/runtime/lib/intel64",
];

/// First existing path for `file` under the known prefixes.
#[cfg(unix)]
fn find_lib(file: &str) -> Option<String> {
    for dir in LIB_DIRS {
        let candidate = format!("{dir}/{file}");
        if std::path::Path::new(&candidate).exists() {
            return Some(candidate);
        }
    }
    // LD_LIBRARY_PATH is evidence too: an operator-staged runtime.
    if let Ok(paths) = std::env::var("LD_LIBRARY_PATH") {
        for dir in paths.split(':') {
            if dir.is_empty() {
                continue;
            }
            let candidate = format!("{dir}/{file}");
            if std::path::Path::new(&candidate).exists() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Probe one backend on this host and return its evidence-based row.
fn probe(backend: &'static str, role: &'static str) -> BackendReport {
    #[cfg(unix)]
    {
        for file in lib_candidates(backend) {
            if let Some(path) = find_lib(file) {
                return BackendReport {
                    backend,
                    role,
                    detected: true,
                    evidence: path,
                };
            }
        }
        // Device-node evidence where a library name is not the proof.
        let node = match backend {
            "mesa" => Some("/dev/dri"),
            "cuda" => Some("/dev/nvidiactl"),
            _ => None,
        };
        if let Some(path) = node {
            if std::path::Path::new(path).exists() {
                return BackendReport {
                    backend,
                    role,
                    detected: true,
                    evidence: path.to_string(),
                };
            }
        }
        BackendReport {
            backend,
            role,
            detected: false,
            evidence: "not found on this host".to_string(),
        }
    }
    #[cfg(not(unix))]
    {
        // On Windows the runtimes ship as DLLs beside the app or in
        // System32; the probe searches PATH entries for the DLL name.
        let dll = match backend {
            "vulkan" => "vulkan-1.dll",
            "opengl" => "opengl32.dll",
            "opencl" => "OpenCL.dll",
            "cuda" => "nvcuda.dll",
            "openvino" => "openvino.dll",
            _ => "",
        };
        let mut evidence = "not found on this host".to_string();
        let mut detected = false;
        if !dll.is_empty() {
            if let Ok(paths) = std::env::var("PATH") {
                for dir in paths.split(';') {
                    let candidate = format!("{dir}\\{dll}");
                    if std::path::Path::new(&candidate).exists() {
                        evidence = candidate;
                        detected = true;
                        break;
                    }
                }
            }
        }
        BackendReport {
            backend,
            role,
            detected,
            evidence,
        }
    }
}

/// The full capability report for this host: every backend the design
/// knows, probed, plus the platform this binary was built for.
pub fn detect() -> Vec<BackendReport> {
    vec![
        probe("vulkan", "primary GPU render/compute (Mesa or vendor ICD)"),
        probe(
            "mesa",
            "open GPU driver stack (device nodes under /dev/dri)",
        ),
        probe("opengl", "desktop GL render path"),
        probe("opengl-es", "embedded/mobile GL render path"),
        probe("opencl", "cross-vendor GPU compute"),
        probe("cuda", "NVIDIA GPU compute (never present on phones)"),
        probe("openvino", "Intel CPU/iGPU/NPU inference"),
    ]
}

/// The platform this binary was compiled for, as a matrix key.
pub fn this_platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("windows", "x86_64") => "windows-x86_64",
        ("windows", "aarch64") => "windows-aarch64",
        ("android", "aarch64") => "android-aarch64",
        ("android", "x86_64") => "android-x86_64",
        _ => "unknown",
    }
}

/// The design matrix: which backend serves which platform, and why.
/// This is the census the Owner asked the design to carry — encoded
/// as data so every face renders the same table.
pub fn platform_matrix() -> Vec<PlatformPlan> {
    vec![
        PlatformPlan {
            platform: "linux-x86_64",
            preferred: &["vulkan", "opengl", "opencl", "cuda", "openvino"],
            note: "Wayland-native GUI; Mesa ICD on open drivers, vendor ICD + CUDA on NVIDIA hosts.",
        },
        PlatformPlan {
            platform: "linux-aarch64",
            preferred: &["vulkan", "opengl-es", "opencl", "openvino"],
            note: "Mesa (Panfrost/Asahi-class) is the GPU route; no CUDA exists on this arch.",
        },
        PlatformPlan {
            platform: "windows-x86_64",
            preferred: &["vulkan", "opengl", "cuda", "opencl", "openvino"],
            note: "Vendor Vulkan ICD first; CUDA where NVIDIA is present; OpenVINO on Intel.",
        },
        PlatformPlan {
            platform: "windows-aarch64",
            preferred: &["vulkan", "opengl", "opencl", "openvino"],
            note: "Qualcomm/ARM ICDs; no CUDA; OpenGL via the platform GL or translation layer.",
        },
        PlatformPlan {
            platform: "android-aarch64",
            preferred: &["vulkan", "opengl-es", "opencl"],
            note: "Phone stack: Vulkan + GLES only; OpenCL is vendor-dependent and often restricted; CUDA never.",
        },
        PlatformPlan {
            platform: "android-x86_64",
            preferred: &["vulkan", "opengl-es", "opencl"],
            note: "Emulator/Chromebook-class devices; same shape as android-aarch64.",
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_covers_every_commissioned_platform() {
        let matrix = platform_matrix();
        for want in [
            "linux-x86_64",
            "linux-aarch64",
            "windows-x86_64",
            "windows-aarch64",
            "android-aarch64",
            "android-x86_64",
        ] {
            assert!(
                matrix.iter().any(|p| p.platform == want),
                "matrix is missing {want}"
            );
        }
    }

    #[test]
    fn no_android_plan_names_cuda() {
        // Adversarial: the degradation rule is structural — a plan
        // that named CUDA for a phone would be a design defect, and
        // this test is the fence.
        for plan in platform_matrix() {
            if plan.platform.starts_with("android") {
                assert!(
                    !plan.preferred.contains(&"cuda"),
                    "{} must not prefer cuda",
                    plan.platform
                );
            }
        }
    }

    #[test]
    fn every_plan_prefers_vulkan_first() {
        for plan in platform_matrix() {
            assert_eq!(plan.preferred.first(), Some(&"vulkan"), "{}", plan.platform);
        }
    }

    #[test]
    fn detect_returns_all_backends_with_evidence() {
        let rows = detect();
        assert_eq!(rows.len(), 7);
        for row in &rows {
            assert!(!row.evidence.is_empty(), "{} lacks evidence", row.backend);
        }
    }
}
