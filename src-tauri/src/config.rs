use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

mod llm;
pub use llm::{LlmConfig, LlmConnection, LlmProvider};

#[derive(Deserialize, Serialize, Clone)]
pub struct Config {
    pub output: String,
    pub clip_notify: bool,
    pub post_notify: bool,
    #[serde(default)]
    pub llm: LlmConfig,
    #[serde(default)]
    pub mcp_enabled: bool,
    #[serde(default = "default_mcp_port")]
    pub mcp_port: u16,
    #[serde(skip)]
    pub config_path: String,
}

pub const DEFAULT_MCP_PORT: u16 = 18763;

fn default_mcp_port() -> u16 {
    DEFAULT_MCP_PORT
}

fn read_settings(path: &str) -> Result<Option<toml::Table>, String> {
    match std::fs::read_to_string(path) {
        Ok(content) => toml::from_str(&content)
            .map(Some)
            .map_err(|error| format!("Invalid config {path}: {}", error.message())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Failed to read config {path}: {error}")),
    }
}

impl Config {
    pub fn load(config_path: &Path, default_output: &Path) -> Result<Self, String> {
        let config_path_str = config_path
            .to_str()
            .ok_or_else(|| format!("Config path is not valid UTF-8: {}", config_path.display()))?
            .to_string();
        if let Some(settings) = read_settings(&config_path_str)? {
            let mut config: Config = settings.try_into().map_err(|error| {
                format!("Invalid config {config_path_str}: {}", error.message())
            })?;
            config.config_path = config_path_str;
            config.llm.normalize();
            return Ok(config);
        }

        if let Some(dir_path) = config_path.parent() {
            std::fs::create_dir_all(dir_path)
                .map_err(|error| format!("Failed to create config dir: {error}"))?;
        }
        let config = Config {
            output: default_output.to_string_lossy().into_owned(),
            clip_notify: true,
            post_notify: true,
            llm: LlmConfig::default(),
            mcp_enabled: false,
            mcp_port: DEFAULT_MCP_PORT,
            config_path: config_path_str,
        };
        config.try_save()?;
        Ok(config)
    }

    pub fn redacted(mut self) -> Self {
        self.llm = self.llm.redacted();
        self
    }

    pub fn set_llm_config(
        &mut self,
        provider: String,
        endpoint: Option<String>,
        api_key: Option<String>,
        model: String,
    ) -> Result<(), String> {
        let mut next = self.clone();
        next.llm = self.llm.with_settings(provider, endpoint, api_key, model)?;
        next.try_save()?;
        *self = next;
        Ok(())
    }

    pub fn try_save(&self) -> Result<(), String> {
        self.try_save_with(|pending, path| pending.persist(path))
    }

    fn try_save_with(
        &self,
        persist: impl FnOnce(
            tempfile::NamedTempFile,
            &Path,
        ) -> Result<std::fs::File, tempfile::PersistError>,
    ) -> Result<(), String> {
        // Only the active settings enter Config or desktop IPC. Preserve unused
        // keys on disk so editing a preference does not erase older data.
        let mut settings = read_settings(&self.config_path)?.unwrap_or_default();
        settings.extend(
            toml::Table::try_from(self)
                .map_err(|error| format!("Failed to serialize config: {error}"))?,
        );
        let content = toml::to_string(&settings)
            .map_err(|error| format!("Failed to serialize config: {error}"))?;
        // Follow existing symlinks and replace the file only after a complete
        // write, so a failed settings change cannot truncate the old config.
        let path = std::fs::canonicalize(&self.config_path)
            .unwrap_or_else(|_| PathBuf::from(&self.config_path));
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let failure = |error| format!("Failed to save config {}: {error}", self.config_path);
        let mut pending = tempfile::NamedTempFile::new_in(parent).map_err(failure)?;
        pending.write_all(content.as_bytes()).map_err(failure)?;
        if let Ok(metadata) = std::fs::metadata(&path) {
            pending
                .as_file()
                .set_permissions(metadata.permissions())
                .map_err(failure)?;
        }
        pending.as_file().sync_all().map_err(failure)?;
        persist(pending, &path)
            .map(|_| ())
            .map_err(|error| failure(error.error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_unused_settings_only_on_disk() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let original = r#"
output = "original"
clip_notify = false
post_notify = true
cache = "old-recordings"
openai_api_key = "old-transcription-key"

[transcribe.tencent]
secret_key = "old-cloud-key"

[llm]
provider = "openai"
endpoint = "https://example.test/v1/"
api_key = "cover-key"
model = "cover-model"
"#;
        std::fs::write(&path, original).unwrap();
        let mut config = Config::load(&path, directory.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert_eq!(config.llm.provider, "custom");
        assert_eq!(config.llm.endpoint, "https://example.test/v1");
        config.clip_notify = true;
        config.try_save().unwrap();

        let saved: toml::Table = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["cache"].as_str(), Some("old-recordings"));
        assert_eq!(
            saved["openai_api_key"].as_str(),
            Some("old-transcription-key")
        );
        assert_eq!(
            saved["transcribe"]["tencent"]["secret_key"].as_str(),
            Some("old-cloud-key")
        );
        assert_eq!(saved["llm"]["api_key"].as_str(), Some("cover-key"));
        let view = serde_json::to_value(Config::load(&path, directory.path()).unwrap().redacted())
            .unwrap();
        assert_eq!(view["clip_notify"], true);
        assert_eq!(view["llm"]["api_key_configured"], true);
        assert!(view["llm"].get("api_key").is_none());
        for key in ["cache", "openai_api_key", "transcribe", "config_path"] {
            assert!(view.get(key).is_none(), "{key}");
        }
    }

    #[test]
    fn a_broken_config_is_never_replaced_with_defaults() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let config = Config::load(&path, directory.path()).unwrap();
        let broken = "output = [";
        std::fs::write(&path, broken).unwrap();
        assert!(Config::load(&path, directory.path()).is_err());
        assert!(config.try_save().is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    }

    #[test]
    fn mcp_is_disabled_for_existing_and_new_configs() {
        let mut old: toml::Table = toml::from_str(include_str!("../config.example.toml")).unwrap();
        old.remove("mcp_enabled");
        old.remove("mcp_port");
        let old: Config = old.try_into().unwrap();
        assert!(!old.mcp_enabled);
        assert_eq!(old.mcp_port, DEFAULT_MCP_PORT);
        let directory = tempfile::tempdir().unwrap();
        let config = Config::load(&directory.path().join("config.toml"), directory.path()).unwrap();
        assert!(!config.mcp_enabled);
        assert_eq!(config.mcp_port, DEFAULT_MCP_PORT);
    }

    #[test]
    fn mcp_setting_persists_and_save_failures_are_reported() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let mut config = Config::load(&path, directory.path()).unwrap();
        config.mcp_enabled = true;
        config.mcp_port = 18764;
        config.try_save().unwrap();
        let reloaded = Config::load(&path, directory.path()).unwrap();
        assert!(reloaded.mcp_enabled);
        assert_eq!(reloaded.mcp_port, 18764);
        config.config_path = directory.path().to_string_lossy().into_owned();
        assert!(config.try_save().is_err());
    }

    #[test]
    fn failed_replacements_preserve_the_original_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let mut config = Config::load(&path, directory.path()).unwrap();
        let original = std::fs::read(&path).unwrap();
        config.mcp_enabled = true;
        config.mcp_port = 19763;
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::ResourceBusy] {
            assert!(config
                .try_save_with(|pending, _| Err(tempfile::PersistError {
                    error: io::Error::from(kind),
                    file: pending,
                }))
                .is_err());
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
        let saved = Config::load(&path, directory.path()).unwrap();
        assert!(!saved.mcp_enabled);
        assert_eq!(saved.mcp_port, DEFAULT_MCP_PORT);
    }
}
