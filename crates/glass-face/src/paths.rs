//! Path resolution: the XDG fleet standard (Owner, 2026-12-08).
//!
//! Fleet MCPs and apps resolve four path classes — runtime, config,
//! data, cache — through this one layer, never through ad-hoc home
//! paths. The rules, in order:
//!
//! 1. **Explicit user configuration wins**: a `GLASS_FACE_<CLASS>_DIR`
//!    environment override names the directory outright.
//! 2. **Per-user platform default**: literal XDG on Linux (the
//!    `XDG_*` variables honoured when set, the spec's per-user
//!    fallbacks when not); the platform equivalent elsewhere —
//!    per-user `%APPDATA%` / `%LOCALAPPDATA%` on Windows, the app's
//!    per-app directories on Android.
//! 3. **Rootless by default**: no resolution ever lands in a
//!    system-wide location by default. The rootfull surface (XDG
//!    system dirs, `%ProgramData%`) is reported only when the
//!    operator opts in with `GLASS_FACE_ROOTFULL=1`, and even then it
//!    is *reported*, never silently used.

use serde::Serialize;

/// Application subdirectory appended to every class base.
pub const APP_DIR: &str = "glass-face";

/// The four path classes of the standard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PathClass {
    /// Ephemeral per-session files (sockets, pid files).
    Runtime,
    /// Operator-editable configuration.
    Config,
    /// Durable per-user data.
    Data,
    /// Disposable, regenerable files.
    Cache,
}

/// The resolved locations for one platform, as served by every face.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedPaths {
    /// Platform key, matching `caps::this_platform`.
    pub platform: &'static str,
    /// Runtime class directory, when the platform has one.
    pub runtime: Option<String>,
    /// Config class directory.
    pub config: String,
    /// Data class directory.
    pub data: String,
    /// Cache class directory.
    pub cache: String,
    /// True when the rootfull opt-in is engaged for this process.
    pub rootfull_opt_in: bool,
    /// System-wide directories, named only under the opt-in.
    pub system_dirs: Option<Vec<String>>,
    /// How each class was decided, for the operator reading the report.
    pub basis: String,
}

/// An environment reader, abstracted so resolution is unit-testable
/// without mutating the process environment.
pub trait Env {
    /// Read one variable.
    fn get(&self, key: &str) -> Option<String>;
}

/// The process environment.
pub struct ProcessEnv;

impl Env for ProcessEnv {
    fn get(&self, key: &str) -> Option<String> {
        std::env::var(key).ok().filter(|v| !v.is_empty())
    }
}

fn join(base: &str, leaf: &str) -> String {
    let base = base.trim_end_matches(['/', '\\']);
    format!("{base}/{leaf}")
}

fn home(env: &dyn Env) -> String {
    env.get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .unwrap_or_else(|| ".".to_string())
}

/// Resolve one class on Linux: override, then the XDG variable,
/// then the spec's per-user fallback.
fn linux_class(env: &dyn Env, class: PathClass) -> Option<String> {
    let (override_key, xdg_key, fallback) = match class {
        PathClass::Runtime => (
            "GLASS_FACE_RUNTIME_DIR",
            "XDG_RUNTIME_DIR",
            env.get("UID").map(|uid| format!("/run/user/{uid}")),
        ),
        PathClass::Config => (
            "GLASS_FACE_CONFIG_DIR",
            "XDG_CONFIG_HOME",
            Some(join(&home(env), ".config")),
        ),
        PathClass::Data => (
            "GLASS_FACE_DATA_DIR",
            "XDG_DATA_HOME",
            Some(join(&home(env), ".local/share")),
        ),
        PathClass::Cache => (
            "GLASS_FACE_CACHE_DIR",
            "XDG_CACHE_HOME",
            Some(join(&home(env), ".cache")),
        ),
    };
    if let Some(dir) = env.get(override_key) {
        return Some(dir);
    }
    if let Some(dir) = env.get(xdg_key) {
        return Some(join(&dir, APP_DIR));
    }
    fallback.map(|base| join(&base, APP_DIR))
}

/// Resolve one class on Windows: override, then per-user AppData.
/// Config roams (`%APPDATA%`); data/cache/runtime are machine-local
/// (`%LOCALAPPDATA%`), matching the platform's own convention.
fn windows_class(env: &dyn Env, class: PathClass) -> Option<String> {
    let override_key = match class {
        PathClass::Runtime => "GLASS_FACE_RUNTIME_DIR",
        PathClass::Config => "GLASS_FACE_CONFIG_DIR",
        PathClass::Data => "GLASS_FACE_DATA_DIR",
        PathClass::Cache => "GLASS_FACE_CACHE_DIR",
    };
    if let Some(dir) = env.get(override_key) {
        return Some(dir);
    }
    let local = env.get("LOCALAPPDATA")?;
    match class {
        PathClass::Config => env
            .get("APPDATA")
            .map(|base| join(&base.replace('\\', "/"), APP_DIR)),
        PathClass::Data => Some(join(&local.replace('\\', "/"), APP_DIR)),
        PathClass::Cache => Some(join(&join(&local.replace('\\', "/"), APP_DIR), "cache")),
        PathClass::Runtime => Some(join(&join(&local.replace('\\', "/"), APP_DIR), "runtime")),
    }
}

/// Resolve one class on Android: the per-app directories are granted
/// by the OS to the embedding app, which passes them in through the
/// environment (`GLASS_FACE_<CLASS>_DIR`, set from the app's
/// `filesDir` / `cacheDir` / `noBackupFilesDir`). Without an embedding
/// app (a shell binary in the app sandbox), the fallback is the
/// XDG-shaped tree under the sandbox home — still per-app, still
/// rootless, never a shared-storage path.
fn android_class(env: &dyn Env, class: PathClass) -> Option<String> {
    let override_key = match class {
        PathClass::Runtime => "GLASS_FACE_RUNTIME_DIR",
        PathClass::Config => "GLASS_FACE_CONFIG_DIR",
        PathClass::Data => "GLASS_FACE_DATA_DIR",
        PathClass::Cache => "GLASS_FACE_CACHE_DIR",
    };
    if let Some(dir) = env.get(override_key) {
        return Some(dir);
    }
    let home = home(env);
    match class {
        PathClass::Cache => Some(join(&join(&home, ".cache"), APP_DIR)),
        PathClass::Runtime => Some(join(&join(&home, ".cache"), APP_DIR)),
        PathClass::Config => Some(join(&join(&home, ".config"), APP_DIR)),
        PathClass::Data => Some(join(&join(&home, ".local/share"), APP_DIR)),
    }
}

/// Resolve all four classes for the platform this binary runs on.
pub fn resolve(env: &dyn Env) -> ResolvedPaths {
    let platform = crate::caps::this_platform();
    let class_fn: fn(&dyn Env, PathClass) -> Option<String> = if platform.starts_with("windows") {
        windows_class
    } else if platform.starts_with("android") {
        android_class
    } else {
        linux_class
    };
    let rootfull_opt_in = env.get("GLASS_FACE_ROOTFULL").as_deref() == Some("1");
    let system_dirs = if rootfull_opt_in {
        if platform.starts_with("windows") {
            env.get("ProgramData")
                .map(|pd| vec![join(&pd.replace('\\', "/"), APP_DIR)])
        } else if platform.starts_with("android") {
            // Android has no per-user-visible system class for an app;
            // the opt-in reports that honestly rather than inventing one.
            Some(vec![])
        } else {
            let config_dirs = env
                .get("XDG_CONFIG_DIRS")
                .unwrap_or_else(|| "/etc/xdg".to_string());
            let data_dirs = env
                .get("XDG_DATA_DIRS")
                .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
            let mut dirs: Vec<String> = config_dirs
                .split(':')
                .chain(data_dirs.split(':'))
                .filter(|d| !d.is_empty())
                .map(|d| join(d, APP_DIR))
                .collect();
            dirs.sort();
            dirs.dedup();
            Some(dirs)
        }
    } else {
        None
    };
    ResolvedPaths {
        platform,
        runtime: class_fn(env, PathClass::Runtime),
        config: class_fn(env, PathClass::Config).unwrap_or_default(),
        data: class_fn(env, PathClass::Data).unwrap_or_default(),
        cache: class_fn(env, PathClass::Cache).unwrap_or_default(),
        rootfull_opt_in,
        system_dirs,
        basis: if platform.starts_with("windows") {
            "per-user AppData (%APPDATA% roaming config, %LOCALAPPDATA% data/cache/runtime); rootless by default, %ProgramData% only under GLASS_FACE_ROOTFULL=1".to_string()
        } else if platform.starts_with("android") {
            "per-app directories granted by the OS to the embedding app (passed via GLASS_FACE_*_DIR); rootless by default, no system class exists for an app".to_string()
        } else {
            "XDG Base Directory: env vars honoured, spec per-user fallbacks otherwise; rootless by default, XDG system dirs only under GLASS_FACE_ROOTFULL=1".to_string()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct MapEnv(HashMap<String, String>);
    impl Env for MapEnv {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
    }

    fn env_of(pairs: &[(&str, &str)]) -> MapEnv {
        MapEnv(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
    }

    #[test]
    fn linux_honours_xdg_env_over_fallbacks() {
        let env = env_of(&[
            ("HOME", "/home/tester"),
            ("XDG_CONFIG_HOME", "/mnt/cfg"),
            ("XDG_DATA_HOME", "/mnt/data"),
            ("XDG_CACHE_HOME", "/mnt/cache"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]);
        assert_eq!(
            linux_class(&env, PathClass::Config).unwrap(),
            "/mnt/cfg/glass-face"
        );
        assert_eq!(
            linux_class(&env, PathClass::Data).unwrap(),
            "/mnt/data/glass-face"
        );
        assert_eq!(
            linux_class(&env, PathClass::Cache).unwrap(),
            "/mnt/cache/glass-face"
        );
        assert_eq!(
            linux_class(&env, PathClass::Runtime).unwrap(),
            "/run/user/1000/glass-face"
        );
    }

    #[test]
    fn linux_falls_back_to_spec_per_user_paths() {
        let env = env_of(&[("HOME", "/home/tester"), ("UID", "1000")]);
        assert_eq!(
            linux_class(&env, PathClass::Config).unwrap(),
            "/home/tester/.config/glass-face"
        );
        assert_eq!(
            linux_class(&env, PathClass::Data).unwrap(),
            "/home/tester/.local/share/glass-face"
        );
        assert_eq!(
            linux_class(&env, PathClass::Cache).unwrap(),
            "/home/tester/.cache/glass-face"
        );
        assert_eq!(
            linux_class(&env, PathClass::Runtime).unwrap(),
            "/run/user/1000/glass-face"
        );
    }

    #[test]
    fn explicit_override_beats_xdg_env() {
        let env = env_of(&[
            ("HOME", "/home/tester"),
            ("XDG_CONFIG_HOME", "/mnt/cfg"),
            ("GLASS_FACE_CONFIG_DIR", "/operator/chosen"),
        ]);
        assert_eq!(
            linux_class(&env, PathClass::Config).unwrap(),
            "/operator/chosen"
        );
    }

    #[test]
    fn rootfull_is_opt_in_only() {
        // Adversarial: with no opt-in, no system directory is even
        // named; a stray XDG_CONFIG_DIRS must not leak one in.
        let env = env_of(&[("HOME", "/home/tester"), ("XDG_CONFIG_DIRS", "/etc/xdg")]);
        let resolved = resolve(&env);
        assert!(!resolved.rootfull_opt_in);
        assert!(resolved.system_dirs.is_none());
        assert!(!resolved.config.starts_with("/etc"));
        let opted = env_of(&[
            ("HOME", "/home/tester"),
            ("XDG_CONFIG_DIRS", "/etc/xdg"),
            ("GLASS_FACE_ROOTFULL", "1"),
        ]);
        let resolved = resolve(&opted);
        assert!(resolved.rootfull_opt_in);
        let dirs = resolved.system_dirs.expect("opt-in names system dirs");
        assert!(dirs.iter().any(|d| d == "/etc/xdg/glass-face"));
        // And the per-user defaults do not move under the opt-in.
        assert_eq!(resolved.config, "/home/tester/.config/glass-face");
    }

    #[test]
    fn windows_maps_to_per_user_appdata() {
        let env = env_of(&[
            ("APPDATA", "C:\\Users\\tester\\AppData\\Roaming"),
            ("LOCALAPPDATA", "C:\\Users\\tester\\AppData\\Local"),
        ]);
        assert_eq!(
            windows_class(&env, PathClass::Config).unwrap(),
            "C:/Users/tester/AppData/Roaming/glass-face"
        );
        assert_eq!(
            windows_class(&env, PathClass::Cache).unwrap(),
            "C:/Users/tester/AppData/Local/glass-face/cache"
        );
    }
}
