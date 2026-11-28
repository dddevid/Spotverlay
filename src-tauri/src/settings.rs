use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

pub const DEFAULT_HTTP_PORT: u16 = 8765;

fn default_true() -> bool {
    true
}

fn default_position() -> String {
    "top-right".to_string()
}

fn default_animation() -> String {
    "fade".to_string()
}

fn default_http_port() -> u16 {
    DEFAULT_HTTP_PORT
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default = "default_true")]
    pub first_run: bool,
    #[serde(default)]
    pub always_on_top: bool,
    #[serde(default = "default_position")]
    pub position: String,
    #[serde(default = "default_animation")]
    pub animation: String,
    #[serde(default = "default_true")]
    pub desktop_overlay: bool,
    #[serde(default)]
    pub http_server_enabled: bool,
    #[serde(default = "default_http_port")]
    pub http_server_port: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            first_run: true,
            always_on_top: false,
            position: default_position(),
            animation: default_animation(),
            desktop_overlay: true,
            http_server_enabled: false,
            http_server_port: DEFAULT_HTTP_PORT,
        }
    }
}

impl Settings {
    pub fn normalize(&mut self) {
        if self.http_server_port == 0 {
            self.http_server_port = DEFAULT_HTTP_PORT;
        }
        match self.position.as_str() {
            "top-left" | "top-right" | "bottom-left" | "bottom-right" => {}
            _ => self.position = default_position(),
        }
        match self.animation.as_str() {
            "fade" | "slide" => {}
            _ => self.animation = default_animation(),
        }
    }

    pub fn load(app: &AppHandle) -> Self {
        let path = settings_path(app);
        if let Ok(data) = std::fs::read_to_string(&path) {
            if let Ok(mut s) = serde_json::from_str::<Settings>(&data) {
                s.normalize();
                return s;
            }
        }
        Self::default()
    }

    pub fn save(&self, app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
        let path = settings_path(app);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let data = serde_json::to_string_pretty(self)?;
        std::fs::write(path, data)?;
        Ok(())
    }
}

fn settings_path(app: &AppHandle) -> std::path::PathBuf {
    app.path()
        .app_data_dir()
        .unwrap_or_default()
        .join("spotverlay-settings.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_legacy_settings_with_defaults() {
        let legacy_json = r#"{
            "firstRun": false,
            "alwaysOnTop": true,
            "position": "bottom-left",
            "animation": "slide"
        }"#;
        let mut s: Settings = serde_json::from_str(legacy_json).unwrap();
        s.normalize();
        assert!(!s.first_run);
        assert!(s.always_on_top);
        assert_eq!(s.position, "bottom-left");
        assert_eq!(s.animation, "slide");
        assert!(s.desktop_overlay);
        assert!(!s.http_server_enabled);
        assert_eq!(s.http_server_port, DEFAULT_HTTP_PORT);
    }

    #[test]
    fn normalizes_invalid_values() {
        let mut s = Settings {
            first_run: false,
            always_on_top: false,
            position: "center".to_string(),
            animation: "bounce".to_string(),
            desktop_overlay: false,
            http_server_enabled: true,
            http_server_port: 0,
        };
        s.normalize();
        assert_eq!(s.position, "top-right");
        assert_eq!(s.animation, "fade");
        assert_eq!(s.http_server_port, DEFAULT_HTTP_PORT);
    }
}
