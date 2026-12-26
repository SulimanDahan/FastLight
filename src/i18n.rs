//! External locale loading and Windows language detection.
//!
//! Locale files are flat JSON objects stored beside the executable. This module
//! deliberately uses a small parser so UI translations do not require a
//! platform-specific runtime component.

use std::{collections::HashMap, fs, io, path::PathBuf};
#[cfg(windows)]
use windows::Win32::Globalization::GetUserDefaultUILanguage;

/// A loaded locale and its localized flat-string table.
pub struct Locale {
    pub code: String,
    strings: HashMap<String, String>,
}

impl Locale {
    /// Creates a minimal locale when the external locale files are unavailable.
    pub fn fallback(code: &str) -> Self {
        Self {
            code: code.to_owned(),
            strings: HashMap::new(),
        }
    }

    /// Loads a locale JSON file beside the executable or in the current directory.
    pub fn load(code: &str) -> io::Result<Self> {
        let path = locale_directory()?.join(format!("{code}.json"));
        let content = fs::read_to_string(path)?;
        let strings = parse_flat_json(&content)?;
        Ok(Self {
            code: code.to_owned(),
            strings,
        })
    }

    /// Returns the localized value for `key`, or the key itself as a fallback.
    pub fn text<'a>(&'a self, key: &'a str) -> &'a str {
        self.strings.get(key).map(String::as_str).unwrap_or(key)
    }

    /// Maps the Windows user-interface language identifier to a supported locale code.
    pub fn system_code() -> &'static str {
        #[cfg(windows)]
        {
            return Self::locale_code(unsafe { GetUserDefaultUILanguage() });
        }
        #[cfg(not(windows))]
        {
            "en"
        }
    }

    /// Maps the Windows user-interface language identifier to a supported locale code.
    fn locale_code(language: u16) -> &'static str {
        match language {
            0x0404 | 0x0c04 | 0x1404 | 0x7c04 => "zh-TW",
            _ => match language & 0x03ff {
                0x01 => "ar",
                0x04 => "zh",
                0x07 => "de",
                0x0a => "es",
                0x0c => "fr",
                0x11 => "ja",
                0x12 => "ko",
                0x19 => "ru",
                0x1f => "tr",
                0x20 => "ur",
                0x39 => "hi",
                0x29 => "fa",
                _ => "en",
            },
        }
    }

    /// Reports whether this locale uses right-to-left layout.
    pub fn is_rtl(&self) -> bool {
        matches!(self.code.as_str(), "ar" | "fa" | "ur" | "he")
    }
}

#[cfg(test)]
mod tests {
    use super::Locale;

    #[test]
    fn maps_east_asian_windows_languages_to_available_locales() {
        assert_eq!(Locale::locale_code(0x0411), "ja");
        assert_eq!(Locale::locale_code(0x0412), "ko");
        assert_eq!(Locale::locale_code(0x0804), "zh");
        assert_eq!(Locale::locale_code(0x1004), "zh");
        assert_eq!(Locale::locale_code(0x0404), "zh-TW");
        assert_eq!(Locale::locale_code(0x0c04), "zh-TW");
    }
}

/// Searches beside the executable, then the current directory, for the locale folder.
fn locale_directory() -> io::Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let executable_directory = executable.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "application directory is unavailable",
        )
    })?;
    let beside_executable = executable_directory.join("locales");
    if beside_executable.is_dir() {
        return Ok(beside_executable);
    }
    if let Ok(current_directory) = std::env::current_dir() {
        let beside_current_directory = current_directory.join("locales");
        if beside_current_directory.is_dir() {
            return Ok(beside_current_directory);
        }
    }
    Ok(beside_executable)
}

/// Parses a flat JSON locale object into a key-to-string map.
fn parse_flat_json(source: &str) -> io::Result<HashMap<String, String>> {
    let mut result = HashMap::new();
    let mut chars = source.chars().peekable();
    loop {
        skip_space_and_commas(&mut chars);
        match chars.peek() {
            None => break,
            Some('"') => {
                let key = parse_json_string(&mut chars)?;
                skip_space_and_commas(&mut chars);
                if chars.next() != Some(':') {
                    return Err(invalid_locale());
                }
                skip_space_and_commas(&mut chars);
                let value = parse_json_string(&mut chars)?;
                result.insert(key, value);
            }
            Some('}') => {
                chars.next();
                skip_space_and_commas(&mut chars);
                if chars.peek().is_some() {
                    return Err(invalid_locale());
                }
                break;
            }
            Some('{') => {
                chars.next();
            }
            _ => return Err(invalid_locale()),
        }
    }
    Ok(result)
}

/// Skips JSON whitespace and separator commas while parsing.
fn skip_space_and_commas(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while matches!(chars.peek(), Some(ch) if ch.is_whitespace() || *ch == ',') {
        chars.next();
    }
}

/// Parses one UTF-8 JSON string while rejecting invalid control characters and escapes.
fn parse_json_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> io::Result<String> {
    if chars.next() != Some('"') {
        return Err(invalid_locale());
    }
    let mut value = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Ok(value),
            '\\' => match chars.next().ok_or_else(invalid_locale)? {
                '"' => value.push('"'),
                '\\' => value.push('\\'),
                'n' => value.push('\n'),
                'r' => value.push('\r'),
                't' => value.push('\t'),
                _ => return Err(invalid_locale()),
            },
            ch if ch.is_control() => return Err(invalid_locale()),
            ch => value.push(ch),
        }
    }
    Err(invalid_locale())
}

/// Creates the standard error used for malformed locale JSON.
fn invalid_locale() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "locale JSON is invalid or unsupported",
    )
}
