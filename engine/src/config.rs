use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The shared settings GUI config. The web worker uses the same file as the
/// desktop app so rebuild commands and runtime preferences stay in one place.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebConfig {
    #[serde(default)]
    pub flake_path: Option<String>,
    #[serde(default)]
    pub terminal_command: Option<String>,
    #[serde(default = "default_rebuild_command")]
    pub rebuild_command: Option<String>,
    #[serde(default)]
    pub recent_flake_paths: Vec<String>,
    #[serde(default = "default_true")]
    pub live_apply: bool,
    #[serde(default, skip_serializing)]
    pub reload_mango_on_rebuild: bool,
    #[serde(default, skip_serializing)]
    pub reload_dms_on_rebuild: bool,
    #[serde(default)]
    pub expand_details_by_default: bool,
    #[serde(default)]
    pub auto_git_sync: bool,
    #[serde(default)]
    pub environment_reload_command: Option<String>,
    #[serde(default)]
    pub show_splash_on_reload: bool,
    #[serde(default = "default_splash_start")]
    pub splash_start_command: Option<String>,
    #[serde(default = "default_splash_end")]
    pub splash_end_command: Option<String>,
    #[serde(default)]
    pub view_mode: Option<String>,
    #[serde(default = "default_theme")]
    pub theme: Option<String>,
}

fn default_true() -> bool {
    true
}

fn default_rebuild_command() -> Option<String> {
    Some("ojuny rebuild".to_string())
}

fn default_splash_start() -> Option<String> {
    Some("ojuny-login-splash-start".to_string())
}

fn default_splash_end() -> Option<String> {
    Some("ojuny-login-splash-stop".to_string())
}

fn default_theme() -> Option<String> {
    Some("tokyo-night-storm".to_string())
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            flake_path: None,
            terminal_command: None,
            rebuild_command: default_rebuild_command(),
            recent_flake_paths: Vec::new(),
            live_apply: true,
            reload_mango_on_rebuild: false,
            reload_dms_on_rebuild: false,
            expand_details_by_default: false,
            auto_git_sync: false,
            environment_reload_command: None,
            show_splash_on_reload: false,
            splash_start_command: default_splash_start(),
            splash_end_command: default_splash_end(),
            view_mode: None,
            theme: default_theme(),
        }
    }
}

impl WebConfig {
    pub fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".config"));
        base.join("nix-settings-gui").join("config.json")
    }

    pub fn load() -> Self {
        let system = read_json(PathBuf::from("/etc/nix-settings-gui/integration.json"));
        let user = read_json(Self::path());
        let mut value = merge_json(system, user);
        let mut config: Self = serde_json::from_value(value.take()).unwrap_or_default();
        config.normalize();
        if config.flake_path.is_none() {
            config.flake_path = system_flake_path();
        }
        config
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create config dir: {error}"))?;
        }
        let mut value = read_json(&path).unwrap_or_else(|| Value::Object(Map::new()));
        if let Value::Object(map) = &mut value {
            map.remove("reload_mango_on_rebuild");
            map.remove("reload_dms_on_rebuild");
        }
        let own = serde_json::to_value(self).map_err(|error| error.to_string())?;
        merge_value(&mut value, own);
        let json = serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?;
        std::fs::write(&path, json).map_err(|error| format!("cannot write config: {error}"))
    }

    pub fn remember(&mut self, flake: &str) {
        self.flake_path = Some(flake.to_string());
        self.recent_flake_paths.retain(|path| path != flake);
        self.recent_flake_paths.insert(0, flake.to_string());
        self.recent_flake_paths.truncate(10);
    }

    /// The command the browser sends to the interactive terminal. It runs the
    /// rebuild, then the environment reload and optional splash only when the
    /// rebuild exits successfully. It leaves the shell alive afterwards.
    pub fn terminal_rebuild_command(&self) -> Result<String, String> {
        let rebuild = self
            .rebuild_command
            .clone()
            .filter(|command| !command.trim().is_empty())
            .ok_or_else(|| "no rebuild command configured".to_string())?;
        let mut on_success = Vec::new();
        if self.show_splash_on_reload {
            if let Some(command) = clean_ref(&self.splash_start_command) {
                on_success.push(command.to_string());
            }
        }
        if let Some(command) = clean_ref(&self.environment_reload_command) {
            on_success.push(command.to_string());
        }
        if self.show_splash_on_reload {
            if let Some(command) = clean_ref(&self.splash_end_command) {
                on_success.push("sleep 5".to_string());
                on_success.push(command.to_string());
            }
        }
        if on_success.is_empty() {
            return Ok(rebuild);
        }
        Ok(format!(
            "build_status=0; {rebuild} || build_status=$?; if [ \"$build_status\" = 0 ]; then {}; fi; printf 'rebuild exit status: %s\\n' \"$build_status\"; (exit \"$build_status\")",
            on_success.join("; ")
        ))
    }

    fn normalize(&mut self) {
        self.terminal_command = clean(self.terminal_command.take());
        self.rebuild_command = clean(self.rebuild_command.take());
        self.environment_reload_command = clean(self.environment_reload_command.take());
        self.splash_start_command = clean(self.splash_start_command.take());
        self.splash_end_command = clean(self.splash_end_command.take());
        self.view_mode = clean(self.view_mode.take());
        self.theme = clean(self.theme.take());
        if self.environment_reload_command.is_none() {
            let mut commands = Vec::new();
            if self.reload_mango_on_rebuild {
                commands.push("mmsg dispatch reload_config".to_string());
            }
            if self.reload_dms_on_rebuild {
                commands
                    .push("dms kill && mmsg dispatch spawn_shell,dms run --session".to_string());
            }
            if !commands.is_empty() {
                self.environment_reload_command = Some(commands.join(" && "));
            }
        }
    }
}

fn clean(value: Option<String>) -> Option<String> {
    value.and_then(|value| {
        let trimmed = value.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    })
}

fn clean_ref(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|value| !value.trim().is_empty())
}

fn read_json(path: impl AsRef<std::path::Path>) -> Option<Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

fn merge_json(base: Option<Value>, overlay: Option<Value>) -> Value {
    let mut value = base.unwrap_or_else(|| Value::Object(Map::new()));
    if let Some(overlay) = overlay {
        merge_value(&mut value, overlay);
    }
    value
}

fn merge_value(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Object(base_map), Value::Object(overlay_map)) => {
            for (key, value) in overlay_map {
                match base_map.get_mut(&key) {
                    Some(base_value) => merge_value(base_value, value),
                    None => {
                        base_map.insert(key, value);
                    }
                }
            }
        }
        (base, overlay) => *base = overlay,
    }
}

fn system_flake_path() -> Option<String> {
    let text = std::fs::read_to_string("/etc/ojuny/flake-path").ok()?;
    let path = text.trim();
    if path.is_empty() || !PathBuf::from(path).join("flake.nix").is_file() {
        return None;
    }
    Some(path.to_string())
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_enable_live_apply() {
        let config = WebConfig::default();
        assert!(config.live_apply);
        assert!(!config.auto_git_sync);
        assert_eq!(config.rebuild_command.as_deref(), Some("ojuny rebuild"));
        assert_eq!(config.theme.as_deref(), Some("tokyo-night-storm"));
    }

    #[test]
    fn missing_auto_git_sync_deserializes_to_off() {
        let config: WebConfig = serde_json::from_str("{}").unwrap();
        assert!(!config.auto_git_sync);
    }

    #[test]
    fn remembers_unique_recents() {
        let mut config = WebConfig::default();
        config.remember("/tmp/a");
        config.remember("/tmp/b");
        config.remember("/tmp/a");
        assert_eq!(config.recent_flake_paths, vec!["/tmp/a", "/tmp/b"]);
    }

    #[test]
    fn migrates_legacy_reload_switches() {
        let mut config = WebConfig {
            reload_mango_on_rebuild: true,
            reload_dms_on_rebuild: true,
            ..WebConfig::default()
        };
        config.normalize();
        assert_eq!(
            config.environment_reload_command.as_deref(),
            Some("mmsg dispatch reload_config && dms kill && mmsg dispatch spawn_shell,dms run --session")
        );
    }

    #[test]
    fn terminal_command_runs_reload_only_on_success() {
        let config = WebConfig {
            rebuild_command: Some("true".to_string()),
            environment_reload_command: Some("echo reload".to_string()),
            show_splash_on_reload: true,
            splash_start_command: Some("echo start".to_string()),
            splash_end_command: Some("echo end".to_string()),
            ..WebConfig::default()
        };
        let command = config.terminal_rebuild_command().unwrap();
        assert!(command.contains("if [ \"$build_status\" = 0 ]"));
        assert!(command.contains("echo start"));
        assert!(command.contains("echo reload"));
        assert!(command.contains("sleep 5"));
        assert!(command.contains("echo end"));
        assert!(!command.contains("exit \"$build_status\"\n"));
    }

    #[test]
    fn merges_nested_config_values() {
        let base = serde_json::json!({"a": {"b": 1, "c": 2}});
        let overlay = serde_json::json!({"a": {"b": 3}});
        let merged = merge_json(Some(base), Some(overlay));
        assert_eq!(merged["a"]["b"], 3);
        assert_eq!(merged["a"]["c"], 2);
    }
}
