//! Config file layer: `<resolved config dir>/glass-face.toml`.
//!
//! Keys: `default_host`, `default_workdir`, `a2a_bind`.
//! Precedence: flag/tool argument > config file > compiled default.
//! A missing or unparseable file yields compiled defaults.

use serde::Deserialize;

/// The settings the config file may carry (all optional).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct FileConfig {
    /// Default probe host when no host argument is given.
    pub default_host: Option<String>,
    /// Default probe workdir when no workdir argument is given.
    pub default_workdir: Option<String>,
    /// Default A2A bind when no `--bind` flag is given.
    pub a2a_bind: Option<String>,
}

/// Load the config file from the resolved config directory.
pub fn load() -> FileConfig {
    let dir = crate::paths::resolve(&crate::paths::ProcessEnv).config;
    load_from(&std::path::Path::new(&dir).join("glass-face.toml"))
}

/// Load and parse one config file path; failures yield defaults.
pub fn load_from(path: &std::path::Path) -> FileConfig {
    std::fs::read_to_string(path).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_keys() {
        let dir = std::env::temp_dir().join(format!("glass-face-cfg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("glass-face.toml");
        std::fs::write(&path, "default_host = \"10.0.0.9\"\ndefault_workdir = \"/srv/glass\"\na2a_bind = \"127.0.0.1:9999\"\n").expect("write");
        let cfg = load_from(&path);
        assert_eq!(cfg.default_host.as_deref(), Some("10.0.0.9"));
        assert_eq!(cfg.default_workdir.as_deref(), Some("/srv/glass"));
        assert_eq!(cfg.a2a_bind.as_deref(), Some("127.0.0.1:9999"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_yields_defaults() {
        let cfg = load_from(std::path::Path::new("/nonexistent/glass-face.toml"));
        assert!(cfg.default_host.is_none() && cfg.default_workdir.is_none() && cfg.a2a_bind.is_none());
    }
}
