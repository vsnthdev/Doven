use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

const CONFIG_DIR_NAME: &str = ".Doven";
const LEGACY_CONFIG_DIR_NAME: &str = ".kubernetes-dashboard";
const LEGACY_CONFIG_FILE_NAME: &str = "config.yaml";
const CONFIG_FILE_NAME: &str = "config.toml";
const DEFAULT_NAMESPACE: &str = "all";
const DEFAULT_LOG_FONT_FAMILY: &str = "Menlo";
const DEFAULT_LOG_FONT_SIZE: u32 = 11;

/// Size preset for a service card. `Wide` spans two grid columns on one row;
/// `Large` is the focused "monitor closely" card spanning two columns and two
/// rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CardSize {
    #[default]
    Compact,
    Wide,
    Large,
}

impl CardSize {
    pub fn columns(self) -> usize {
        match self {
            Self::Compact => 1,
            Self::Wide | Self::Large => 2,
        }
    }

    pub fn rows(self) -> usize {
        match self {
            Self::Compact | Self::Wide => 1,
            Self::Large => 2,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Wide => "wide",
            Self::Large => "large",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "compact" | "small" | "s" => Some(Self::Compact),
            "wide" | "medium" | "m" => Some(Self::Wide),
            "large" | "focus" | "l" => Some(Self::Large),
            _ => None,
        }
    }
}

/// On-disk shape of `~/.Doven/config.toml`. Everything Doven remembers lives
/// in this single file.
#[derive(Debug, Default, Serialize, Deserialize)]
struct StoredConfig {
    #[serde(default = "default_namespace")]
    current_namespace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window_height: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    layout_locked: bool,
    #[serde(default = "default_log_font_family")]
    log_font_family: String,
    #[serde(default = "default_log_font_size")]
    log_font_size: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    card_order: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    card_sizes: BTreeMap<String, String>,
}

fn default_namespace() -> String {
    DEFAULT_NAMESPACE.to_string()
}

fn default_log_font_family() -> String {
    DEFAULT_LOG_FONT_FAMILY.to_string()
}

fn default_log_font_size() -> u32 {
    DEFAULT_LOG_FONT_SIZE
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone)]
pub struct Config {
    path: Option<PathBuf>,
    current_namespace: String,
    window_width: Option<u32>,
    window_height: Option<u32>,
    layout_locked: bool,
    log_font_family: String,
    log_font_size: u32,
    card_order: Vec<String>,
    card_sizes: BTreeMap<String, CardSize>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            path: None,
            current_namespace: DEFAULT_NAMESPACE.to_string(),
            window_width: None,
            window_height: None,
            layout_locked: false,
            log_font_family: DEFAULT_LOG_FONT_FAMILY.to_string(),
            log_font_size: DEFAULT_LOG_FONT_SIZE,
            card_order: Vec::new(),
            card_sizes: BTreeMap::new(),
        }
    }
}

impl Config {
    /// Loads `~/.Doven/config.toml` (using the platform home directory),
    /// migrating a legacy `config.yaml` when present and creating the file
    /// with defaults when missing.
    pub fn load_or_create() -> Self {
        match dirs::home_dir() {
            Some(home) => Self::load_or_create_in(&home),
            None => Self::default(),
        }
    }

    fn load_or_create_in(home: &Path) -> Self {
        let path = home.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME);
        let legacy_in_config_dir = home.join(CONFIG_DIR_NAME).join(LEGACY_CONFIG_FILE_NAME);
        if path.exists() {
            // config.toml is the single source of truth; drop any stale YAML
            // copy left behind by older builds.
            let _ = fs::remove_file(&legacy_in_config_dir);
            return Self::load_or_create_at(path);
        }

        let legacy_candidates = [
            legacy_in_config_dir,
            home.join(LEGACY_CONFIG_DIR_NAME)
                .join(LEGACY_CONFIG_FILE_NAME),
        ];
        for legacy in legacy_candidates {
            if let Ok(contents) = fs::read_to_string(&legacy) {
                let mut config = Config {
                    path: Some(path.clone()),
                    ..Self::default()
                };
                apply_legacy_yaml(&mut config, &contents);
                let _ = config.save();
                let _ = fs::remove_file(&legacy);
                return config;
            }
        }
        Self::load_or_create_at(path)
    }

    fn load_or_create_at(path: PathBuf) -> Self {
        let mut config = Self {
            path: Some(path),
            ..Self::default()
        };

        let existing = config
            .path
            .as_ref()
            .and_then(|path| fs::read_to_string(path).ok());
        match existing {
            Some(contents) => match toml::from_str::<StoredConfig>(&contents) {
                Ok(stored) => config.apply_stored(stored),
                Err(_) => {
                    let _ = config.save();
                }
            },
            None => {
                let _ = config.save();
            }
        }

        config
    }

    fn apply_stored(&mut self, stored: StoredConfig) {
        self.current_namespace = normalize_namespace(&stored.current_namespace);
        if let (Some(width), Some(height)) = (
            stored.window_width.filter(|dimension| *dimension > 0),
            stored.window_height.filter(|dimension| *dimension > 0),
        ) {
            self.window_width = Some(width);
            self.window_height = Some(height);
        }
        self.layout_locked = stored.layout_locked;
        self.set_log_font_family(&stored.log_font_family);
        if stored.log_font_size > 0 {
            self.set_log_font_size(stored.log_font_size as f32);
        }
        self.card_order = sanitize_card_order(stored.card_order);
        self.card_sizes = stored
            .card_sizes
            .into_iter()
            .filter_map(|(key, value)| {
                let key = key.trim();
                if key.is_empty() {
                    return None;
                }
                let size = CardSize::parse(&value)?;
                (size != CardSize::Compact).then(|| (key.to_string(), size))
            })
            .collect();
    }

    /// Returns `None` for the "all namespaces" view, or the saved namespace.
    pub fn current_filter(&self) -> Option<String> {
        if is_all(&self.current_namespace) {
            None
        } else {
            Some(self.current_namespace.clone())
        }
    }

    /// Last saved window size in logical pixels, when both dimensions exist.
    pub fn window_size(&self) -> Option<(f32, f32)> {
        match (self.window_width, self.window_height) {
            (Some(width), Some(height)) if width > 0 && height > 0 => {
                Some((width as f32, height as f32))
            }
            _ => None,
        }
    }

    pub fn set_namespace(&mut self, namespace: Option<&str>) {
        let namespace = namespace
            .map(str::trim)
            .filter(|namespace| !namespace.is_empty() && !is_all(namespace))
            .unwrap_or(DEFAULT_NAMESPACE);
        let file_missing = self.path.as_ref().is_some_and(|path| !path.exists());
        if self.current_namespace != namespace || file_missing {
            self.current_namespace = namespace.to_string();
            let _ = self.save();
        }
    }

    /// Updates the in-memory window size without writing to disk yet.
    /// Returns whether the stored size actually changed.
    pub fn set_window_size(&mut self, width: f32, height: f32) -> bool {
        let width = width.round().max(1.0) as u32;
        let height = height.round().max(1.0) as u32;
        let changed = self.window_width != Some(width) || self.window_height != Some(height);
        self.window_width = Some(width);
        self.window_height = Some(height);
        changed
    }

    /// Font family used to render log lines in the live logs window.
    pub fn log_font_family(&self) -> &str {
        &self.log_font_family
    }

    /// Updates the log font family. Returns whether it actually changed.
    pub fn set_log_font_family(&mut self, family: &str) -> bool {
        let family = family.trim();
        let family = if family.is_empty() {
            DEFAULT_LOG_FONT_FAMILY
        } else {
            family
        };
        if self.log_font_family == family {
            return false;
        }
        self.log_font_family = family.to_string();
        true
    }

    /// Font size in logical pixels used to render log lines.
    pub fn log_font_size(&self) -> f32 {
        self.log_font_size as f32
    }

    /// Updates the log font size (rounded / clamped to a usable range).
    /// Returns whether it actually changed.
    pub fn set_log_font_size(&mut self, size: f32) -> bool {
        let size = size.round().clamp(4.0, 96.0) as u32;
        if self.log_font_size == size {
            return false;
        }
        self.log_font_size = size;
        true
    }

    /// Whether the card layout controls (resize buttons, drag handle, corner
    /// resize grip) are hidden and layout edits are disabled.
    pub fn layout_locked(&self) -> bool {
        self.layout_locked
    }

    /// Updates the layout lock state. Returns whether it actually changed.
    pub fn set_layout_locked(&mut self, locked: bool) -> bool {
        if self.layout_locked == locked {
            return false;
        }
        self.layout_locked = locked;
        true
    }

    /// Saved service-card order, as `namespace/name` keys.
    pub fn card_order(&self) -> &[String] {
        &self.card_order
    }

    /// Replaces the saved card order. Returns whether it actually changed.
    pub fn set_card_order(&mut self, order: Vec<String>) -> bool {
        let sanitized = sanitize_card_order(order);
        if self.card_order == sanitized {
            return false;
        }
        self.card_order = sanitized;
        true
    }

    /// Size preset for a service card key (`namespace/name`).
    pub fn card_size(&self, key: &str) -> CardSize {
        self.card_sizes.get(key).copied().unwrap_or_default()
    }

    /// Updates a service card's size preset. Compact is the default and is not
    /// stored in the config file. Returns whether anything changed.
    pub fn set_card_size(&mut self, key: &str, size: CardSize) -> bool {
        let previous = self.card_size(key);
        if previous == size {
            return false;
        }
        if size == CardSize::Compact {
            self.card_sizes.remove(key);
        } else {
            self.card_sizes.insert(key.to_string(), size);
        }
        true
    }

    /// Writes the current config to disk immediately.
    pub fn save_now(&self) {
        let _ = self.save();
    }

    fn save(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let stored = StoredConfig {
            current_namespace: self.current_namespace.clone(),
            window_width: self.window_width,
            window_height: self.window_height,
            layout_locked: self.layout_locked,
            log_font_family: self.log_font_family.clone(),
            log_font_size: self.log_font_size,
            card_order: self.card_order.clone(),
            card_sizes: self
                .card_sizes
                .iter()
                .map(|(key, size)| (key.clone(), size.as_str().to_string()))
                .collect(),
        };
        let contents = toml::to_string(&stored)
            .unwrap_or_else(|_| format!("current_namespace = \"{}\"\n", self.current_namespace));
        fs::write(path, contents)
    }
}

fn is_all(namespace: &str) -> bool {
    namespace.eq_ignore_ascii_case(DEFAULT_NAMESPACE)
}

fn normalize_namespace(namespace: &str) -> String {
    let namespace = namespace.trim();
    if namespace.is_empty() || is_all(namespace) {
        DEFAULT_NAMESPACE.to_string()
    } else {
        namespace.to_string()
    }
}

fn sanitize_card_order(order: Vec<String>) -> Vec<String> {
    let mut sanitized = Vec::with_capacity(order.len());
    for key in order {
        let key = key.trim();
        if !key.is_empty() && !sanitized.iter().any(|existing| existing == key) {
            sanitized.push(key.to_string());
        }
    }
    sanitized
}

/// Best-effort parser for the old `config.yaml` files so existing settings
/// survive the move to `config.toml`.
fn apply_legacy_yaml(config: &mut Config, contents: &str) {
    if let Some(namespace) = legacy_yaml_value(contents, "current_namespace") {
        config.current_namespace = normalize_namespace(&namespace);
    }
    let width = legacy_yaml_value(contents, "window_width")
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| *value > 0);
    let height = legacy_yaml_value(contents, "window_height")
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| *value > 0);
    if let (Some(width), Some(height)) = (width, height) {
        config.window_width = Some(width);
        config.window_height = Some(height);
    }
}

fn legacy_yaml_value(contents: &str, key: &str) -> Option<String> {
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((line_key, value)) = line.split_once(':') else {
            continue;
        };
        if line_key.trim() != key {
            continue;
        }

        let mut value = value.trim();
        if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = &value[1..value.len() - 1];
        }
        return Some(value.trim().to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_home(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "doven-config-test-{}-{nanos}-{tag}",
            std::process::id()
        ))
    }

    fn temp_config_path(tag: &str) -> PathBuf {
        temp_home(tag).join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME)
    }

    fn cleanup(path: &PathBuf) {
        if let Some(dir) = path.parent().and_then(|parent| parent.parent()) {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn creates_config_with_toml_defaults() {
        let path = temp_config_path("default");
        cleanup(&path);

        let config = Config::load_or_create_at(path.clone());
        assert_eq!(config.current_filter(), None);
        assert_eq!(config.log_font_family(), "Menlo");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "current_namespace = \"all\"\nlog_font_family = \"Menlo\"\nlog_font_size = 11\n"
        );

        cleanup(&path);
    }

    #[test]
    fn persists_and_restores_selected_namespace() {
        let path = temp_config_path("persist");
        cleanup(&path);

        let mut config = Config::load_or_create_at(path.clone());
        config.set_namespace(Some("production"));
        assert_eq!(config.current_filter().as_deref(), Some("production"));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "current_namespace = \"production\"\nlog_font_family = \"Menlo\"\nlog_font_size = 11\n"
        );

        let reloaded = Config::load_or_create_at(path.clone());
        assert_eq!(reloaded.current_filter().as_deref(), Some("production"));

        let mut reloaded = reloaded;
        reloaded.set_namespace(None);
        assert_eq!(reloaded.current_filter(), None);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "current_namespace = \"all\"\nlog_font_family = \"Menlo\"\nlog_font_size = 11\n"
        );

        cleanup(&path);
    }

    #[test]
    fn reads_toml_and_recovers_from_invalid_file() {
        let path = temp_config_path("parse");
        cleanup(&path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "current_namespace = \"kube-system\"\n").unwrap();

        let config = Config::load_or_create_at(path.clone());
        assert_eq!(config.current_filter().as_deref(), Some("kube-system"));
        assert_eq!(config.window_size(), None);

        fs::write(&path, "not valid toml = [").unwrap();
        let config = Config::load_or_create_at(path.clone());
        assert_eq!(config.current_filter(), None);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "current_namespace = \"all\"\nlog_font_family = \"Menlo\"\nlog_font_size = 11\n"
        );

        cleanup(&path);
    }

    #[test]
    fn persists_and_restores_window_size() {
        let path = temp_config_path("window-size");
        cleanup(&path);

        let mut config = Config::load_or_create_at(path.clone());
        config.set_namespace(Some("production"));
        assert_eq!(config.window_size(), None);

        assert!(config.set_window_size(1180.4, 690.6));
        assert!(!config.set_window_size(1180.0, 691.0));
        assert_eq!(config.window_size(), Some((1180.0, 691.0)));
        // Updating the size is in-memory until explicitly saved.
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "current_namespace = \"production\"\nlog_font_family = \"Menlo\"\nlog_font_size = 11\n"
        );

        config.save_now();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "current_namespace = \"production\"\nwindow_width = 1180\nwindow_height = 691\nlog_font_family = \"Menlo\"\nlog_font_size = 11\n"
        );

        let reloaded = Config::load_or_create_at(path.clone());
        assert_eq!(reloaded.current_filter().as_deref(), Some("production"));
        assert_eq!(reloaded.window_size(), Some((1180.0, 691.0)));

        let mut reloaded = reloaded;
        reloaded.set_namespace(None);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "current_namespace = \"all\"\nwindow_width = 1180\nwindow_height = 691\nlog_font_family = \"Menlo\"\nlog_font_size = 11\n"
        );

        cleanup(&path);
    }

    #[test]
    fn ignores_invalid_or_partial_window_dimensions() {
        let path = temp_config_path("invalid-window-size");
        cleanup(&path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();

        for contents in [
            "current_namespace = \"all\"\nwindow_width = -1\nwindow_height = 700\n",
            "current_namespace = \"all\"\nwindow_width = 0\nwindow_height = 700\n",
            "current_namespace = \"all\"\nwindow_width = 900\n",
        ] {
            fs::write(&path, contents).unwrap();
            let config = Config::load_or_create_at(path.clone());
            assert_eq!(config.window_size(), None);
            assert_eq!(config.current_filter(), None);
        }

        cleanup(&path);
    }

    #[test]
    fn persists_card_order_and_sizes_in_single_toml_file() {
        let path = temp_config_path("cards");
        cleanup(&path);

        let mut config = Config::load_or_create_at(path.clone());
        assert_eq!(config.card_size("production/postgres"), CardSize::Compact);
        assert!(config.set_card_order(vec![
            "production/postgres".to_string(),
            "production/blitz".to_string(),
            "production/blitz".to_string(),
        ]));
        assert_eq!(
            config.card_order(),
            &[
                "production/postgres".to_string(),
                "production/blitz".to_string()
            ]
        );
        assert!(config.set_card_size("production/postgres", CardSize::Large));
        assert!(config.set_card_size("production/blitz", CardSize::Wide));
        assert!(!config.set_card_size("production/blitz", CardSize::Wide));
        config.save_now();

        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.contains("card_order = [\"production/postgres\", \"production/blitz\"]"));
        assert!(contents.contains("\"production/postgres\" = \"large\""));
        assert!(contents.contains("\"production/blitz\" = \"wide\""));

        let mut reloaded = Config::load_or_create_at(path.clone());
        assert_eq!(
            reloaded.card_order(),
            &[
                "production/postgres".to_string(),
                "production/blitz".to_string()
            ]
        );
        assert_eq!(reloaded.card_size("production/postgres"), CardSize::Large);
        assert_eq!(reloaded.card_size("production/blitz"), CardSize::Wide);

        // Returning a card to compact removes it from the file.
        assert!(reloaded.set_card_size("production/blitz", CardSize::Compact));
        reloaded.save_now();
        let contents = fs::read_to_string(&path).unwrap();
        assert!(!contents.contains("production/blitz\" = \"wide\""));
        let reloaded = Config::load_or_create_at(path.clone());
        assert_eq!(reloaded.card_size("production/blitz"), CardSize::Compact);

        cleanup(&path);
    }

    #[test]
    fn persists_layout_lock_in_single_toml_file() {
        let path = temp_config_path("layout-lock");
        cleanup(&path);

        let mut config = Config::load_or_create_at(path.clone());
        assert!(!config.layout_locked());
        assert!(config.set_layout_locked(true));
        assert!(!config.set_layout_locked(true));
        config.save_now();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "current_namespace = \"all\"\nlayout_locked = true\nlog_font_family = \"Menlo\"\nlog_font_size = 11\n"
        );

        let mut reloaded = Config::load_or_create_at(path.clone());
        assert!(reloaded.layout_locked());
        assert!(reloaded.set_layout_locked(false));
        reloaded.save_now();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "current_namespace = \"all\"\nlog_font_family = \"Menlo\"\nlog_font_size = 11\n"
        );

        cleanup(&path);
    }

    #[test]
    fn persists_log_font_family_in_single_toml_file() {
        let path = temp_config_path("log-font");
        cleanup(&path);

        let mut config = Config::load_or_create_at(path.clone());
        assert_eq!(config.log_font_family(), "Menlo");
        assert!(config.set_log_font_family("JetBrains Mono"));
        assert!(!config.set_log_font_family("JetBrains Mono"));
        config.save_now();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "current_namespace = \"all\"\nlog_font_family = \"JetBrains Mono\"\nlog_font_size = 11\n"
        );

        let mut reloaded = Config::load_or_create_at(path.clone());
        assert_eq!(reloaded.log_font_family(), "JetBrains Mono");
        assert!(reloaded.set_log_font_family("   "));
        assert_eq!(reloaded.log_font_family(), "Menlo");

        // Missing key falls back to the default.
        fs::write(&path, "current_namespace = \"all\"\n").unwrap();
        let config = Config::load_or_create_at(path.clone());
        assert_eq!(config.log_font_family(), "Menlo");

        cleanup(&path);
    }

    #[test]
    fn removes_stale_yaml_when_toml_already_exists() {
        let home = temp_home("stale-yaml");
        let _ = fs::remove_dir_all(&home);
        let config_dir = home.join(CONFIG_DIR_NAME);
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join(CONFIG_FILE_NAME),
            "current_namespace = \"production\"\n",
        )
        .unwrap();
        let stale_yaml = config_dir.join(LEGACY_CONFIG_FILE_NAME);
        fs::write(&stale_yaml, "    current_namespace: default\n").unwrap();

        let config = Config::load_or_create_in(&home);
        assert_eq!(config.current_filter().as_deref(), Some("production"));
        assert!(!stale_yaml.exists());

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn persists_log_font_size_in_single_toml_file() {
        let path = temp_config_path("log-font-size");
        cleanup(&path);

        let mut config = Config::load_or_create_at(path.clone());
        assert_eq!(config.log_font_size(), 11.0);
        assert!(config.set_log_font_size(14.0));
        assert!(!config.set_log_font_size(14.0));
        assert!(config.set_log_font_size(1000.0));
        assert_eq!(config.log_font_size(), 96.0);
        config.set_log_font_size(16.0);
        config.save_now();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("log_font_size = 16\n")
        );

        let reloaded = Config::load_or_create_at(path.clone());
        assert_eq!(reloaded.log_font_size(), 16.0);

        // Missing key falls back to the default size.
        fs::write(&path, "current_namespace = \"all\"\n").unwrap();
        let config = Config::load_or_create_at(path.clone());
        assert_eq!(config.log_font_size(), 11.0);

        cleanup(&path);
    }

    #[test]
    fn ignores_unknown_card_size_values() {
        let path = temp_config_path("unknown-size");
        cleanup(&path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "current_namespace = \"all\"\n\n[card_sizes]\n\"production/a\" = \"giant\"\n\"production/b\" = \"focus\"\n",
        )
        .unwrap();

        let config = Config::load_or_create_at(path.clone());
        assert_eq!(config.card_size("production/a"), CardSize::Compact);
        assert_eq!(config.card_size("production/b"), CardSize::Large);

        cleanup(&path);
    }

    #[test]
    fn migrates_legacy_yaml_config_to_toml() {
        for (tag, legacy_dir) in [
            ("legacy-yaml", CONFIG_DIR_NAME),
            ("legacy-k8s", LEGACY_CONFIG_DIR_NAME),
        ] {
            let home = temp_home(tag);
            let _ = fs::remove_dir_all(&home);
            let legacy_path = home.join(legacy_dir).join(LEGACY_CONFIG_FILE_NAME);
            fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
            let legacy_contents = "    current_namespace: production\n    window_width: 1116\n    window_height: 620\n";
            fs::write(&legacy_path, legacy_contents).unwrap();

            let config = Config::load_or_create_in(&home);
            assert_eq!(config.current_filter().as_deref(), Some("production"));
            assert_eq!(config.window_size(), Some((1116.0, 620.0)));
            let migrated_path = home.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME);
            assert!(migrated_path.exists());
            assert_eq!(
                fs::read_to_string(&migrated_path).unwrap(),
                "current_namespace = \"production\"\nwindow_width = 1116\nwindow_height = 620\nlog_font_family = \"Menlo\"\nlog_font_size = 11\n"
            );
            assert!(!legacy_path.exists(), "legacy yaml should be removed");

            let _ = fs::remove_dir_all(&home);
        }
    }
}
