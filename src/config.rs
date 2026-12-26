//! Persistent application settings.
//!
//! Configuration is stored as a small flat JSON object under FastLight in
//! `%APPDATA%`. Keeping parsing manual avoids runtime JSON dependencies while
//! preserving the documented file format.

use std::{fs, io, path::PathBuf};

#[derive(Clone, Debug)]
/// User preferences persisted in `%APPDATA%\FastLight\config.json`.
pub struct Config {
    pub language: String,
    pub follow_system_language: bool,
    pub hotkey: String,
    pub start_with_windows: bool,
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub show_path: bool,
    pub show_size: bool,
    pub show_modified: bool,
    pub appearance: String,
}

impl Default for Config {
    /// Returns settings used when no configuration file exists.
    fn default() -> Self {
        Self {
            language: String::new(),
            follow_system_language: true,
            hotkey: "DoubleAlt".to_owned(),
            start_with_windows: true,
            start_minimized: true,
            close_to_tray: true,
            show_path: true,
            show_size: true,
            show_modified: true,
            appearance: "system".to_owned(),
        }
    }
}

impl Config {
    /// Resolves the configuration directory and creates it when necessary.
    fn path() -> io::Result<PathBuf> {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA is not available"))?;
        let directory = base.join("FastLight");
        fs::create_dir_all(&directory)?;
        Ok(directory.join("config.json"))
    }

    /// Loads persisted settings, falling back to defaults for a missing file or missing keys.
    pub fn load() -> io::Result<Self> {
        let path = Self::path()?;
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        Ok(Self {
            language: json_string(&text, "language").unwrap_or_default(),
            follow_system_language: json_bool(&text, "followSystemLanguage").unwrap_or(true),
            hotkey: normalize_hotkey(json_string(&text, "hotkey")),
            start_with_windows: json_bool(&text, "startWithWindows").unwrap_or(true),
            start_minimized: json_bool(&text, "startMinimizedToTray").unwrap_or(true),
            close_to_tray: json_bool(&text, "closeToTrayOnClose").unwrap_or(true),
            show_path: json_bool(&text, "showFilePath").unwrap_or(true),
            show_size: json_bool(&text, "showFileSize").unwrap_or(true),
            show_modified: json_bool(&text, "showModifiedDate").unwrap_or(true),
            appearance: normalize_appearance(json_string(&text, "appearance")),
        })
    }

    /// Serializes the settings to the Fast Light configuration file.
    pub fn save(&self) -> io::Result<()> {
        let path = Self::path()?;
        let language = escape_json(&self.language);
        let hotkey = escape_json(&self.hotkey);
        let content = format!(
            "{{\n  \"language\": \"{language}\",\n  \"followSystemLanguage\": {},\n  \"hotkey\": \"{hotkey}\",\n  \"startWithWindows\": {},\n  \"startMinimizedToTray\": {},\n  \"closeToTrayOnClose\": {},\n  \"showFilePath\": {},\n  \"showFileSize\": {},\n  \"showModifiedDate\": {},\n  \"appearance\": \"{}\"\n}}\n",
            self.follow_system_language,
            self.start_with_windows,
            self.start_minimized,
            self.close_to_tray,
            self.show_path,
            self.show_size,
            self.show_modified,
            escape_json(&self.appearance)
        );
        fs::write(path, content)
    }
}

fn normalize_appearance(value: Option<String>) -> String {
    value
        .filter(|value| matches!(value.as_str(), "system" | "light" | "dark"))
        .unwrap_or_else(|| "system".to_owned())
}

fn normalize_hotkey(value: Option<String>) -> String {
    value
        .filter(|value| {
            matches!(
                value.as_str(),
                "Alt+Space" | "DoubleCtrl" | "DoubleShift" | "DoubleAlt"
            )
        })
        .unwrap_or_else(|| "DoubleAlt".to_owned())
}

/// Reads a JSON string value for a known flat key.
fn json_string(source: &str, key: &str) -> Option<String> {
    let key = format!("\"{key}\"");
    let mut rest = source.get(source.find(&key)? + key.len()..)?.trim_start();
    rest = rest.strip_prefix(':')?.trim_start();
    let mut chars = rest.strip_prefix('"')?.chars();
    let mut value = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(value),
            '\\' => match chars.next()? {
                '"' => value.push('"'),
                '\\' => value.push('\\'),
                'n' => value.push('\n'),
                'r' => value.push('\r'),
                't' => value.push('\t'),
                _ => return None,
            },
            ch => value.push(ch),
        }
    }
    None
}

/// Reads a JSON boolean value for a known flat key.
fn json_bool(source: &str, key: &str) -> Option<bool> {
    let key = format!("\"{key}\"");
    let mut rest = source.get(source.find(&key)? + key.len()..)?.trim_start();
    rest = rest.strip_prefix(':')?.trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// Escapes a string for inclusion in the hand-written flat JSON document.
fn escape_json(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{normalize_appearance, normalize_hotkey};

    #[test]
    fn appearance_defaults_to_system_and_accepts_supported_modes() {
        assert_eq!(normalize_appearance(None), "system");
        assert_eq!(normalize_appearance(Some("invalid".to_owned())), "system");
        for appearance in ["system", "light", "dark"] {
            assert_eq!(
                normalize_appearance(Some(appearance.to_owned())),
                appearance
            );
        }
    }

    #[test]
    fn hotkey_defaults_to_double_alt_and_accepts_supported_shortcuts() {
        assert_eq!(normalize_hotkey(None), "DoubleAlt");
        assert_eq!(normalize_hotkey(Some("Ctrl+Alt+F".to_owned())), "DoubleAlt");
        for hotkey in ["Alt+Space", "DoubleCtrl", "DoubleShift", "DoubleAlt"] {
            assert_eq!(normalize_hotkey(Some(hotkey.to_owned())), hotkey);
        }
    }
}
