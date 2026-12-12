use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub api_key: String,
    pub model: String,
    pub hotkey: String,
    pub mock_translate: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            model: "gemini-3.5-flash-lite".to_string(),
            hotkey: "Ctrl+PrintScreen".to_string(),
            mock_translate: false,
        }
    }
}

impl Config {
    pub fn from_toml_str(s: &str) -> Result<Config, String> {
        toml::from_str(s).map_err(|e| parse_error_summary(&e, s))
    }

    // A missing, unreadable or malformed config.toml all fall back to defaults so startup never panics.
    pub fn load_report() -> (Config, Option<String>) {
        let path = config_dir().join("config.toml");
        parse_report(std::fs::read_to_string(&path).ok().as_deref())
    }

    pub fn load() -> Config {
        Config::load_report().0
    }
}

fn parse_report(contents: Option<&str>) -> (Config, Option<String>) {
    match contents {
        None => (Config::default(), None),
        Some(s) => match Config::from_toml_str(s) {
            Ok(parsed) => (parsed, None),
            Err(e) => (Config::default(), Some(e)),
        },
    }
}

fn parse_error_summary(err: &toml::de::Error, source: &str) -> String {
    let message = err.message().trim().replace('\n', "; ");
    let reason = if message.is_empty() {
        "syntax error"
    } else {
        message.as_str()
    };
    match err.span() {
        Some(span) => {
            let before = source.get(..span.start).unwrap_or("");
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
            format!("line {line}, column {column}: {reason}")
        }
        None => reason.to_string(),
    }
}

// Default chosen for the (practically impossible on Windows) case where APPDATA is unset: use the temp dir.
pub fn config_dir() -> PathBuf {
    match std::env::var_os("APPDATA") {
        Some(v) if !v.is_empty() => PathBuf::from(v).join("dokohon"),
        _ => std::env::temp_dir().join("dokohon"),
    }
}

pub fn log_path() -> PathBuf {
    config_dir().join("dokohon.log")
}

pub fn parse_hotkey(spec: &str) -> Result<(u32, u32), String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("hotkey spec is empty".into());
    }
    // Repeated modifiers are allowed and simply OR together.
    let mut mods = MOD_NOREPEAT;
    let mut key: Option<u32> = None;
    for raw in spec.split('+') {
        let token = raw.trim();
        if token.is_empty() {
            return Err(format!("empty token in hotkey spec {:?}", spec));
        }
        let lower = token.to_ascii_lowercase();
        let is_key = match lower.as_str() {
            "ctrl" | "control" => {
                mods |= MOD_CONTROL;
                false
            }
            "alt" => {
                mods |= MOD_ALT;
                false
            }
            "shift" => {
                mods |= MOD_SHIFT;
                false
            }
            "win" => {
                mods |= MOD_WIN;
                false
            }
            _ => true,
        };
        if is_key {
            if key.is_some() {
                return Err(format!("more than one key token in hotkey spec {:?}", spec));
            }
            key =
                Some(parse_key_token(&lower).ok_or_else(|| {
                    format!("unknown token {:?} in hotkey spec {:?}", token, spec)
                })?);
        }
    }
    let key = key.ok_or_else(|| format!("no key token in hotkey spec {:?}", spec))?;
    Ok((mods, key))
}

fn parse_key_token(lower: &str) -> Option<u32> {
    match lower {
        "printscreen" => Some(0x2C),
        "space" => Some(0x20),
        "escape" | "esc" => Some(0x1B),
        _ => {
            let mut chars = lower.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase() as u32),
                _ => {
                    let n: u32 = lower.strip_prefix('f')?.parse().ok()?;
                    if (1..=12).contains(&n) {
                        Some(0x70 + n - 1)
                    } else {
                        None
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_from_empty_string() {
        assert_eq!(Config::from_toml_str("").unwrap(), Config::default());
        assert_eq!(Config::default().api_key, "");
        assert_eq!(Config::default().model, "gemini-3.5-flash-lite");
        assert_eq!(Config::default().hotkey, "Ctrl+PrintScreen");
        assert!(!Config::default().mock_translate);
    }

    #[test]
    fn full_toml_parse() {
        let toml = r#"
api_key = "secret-key"
model = "gemini-pro"
hotkey = "Alt+F4"
mock_translate = true
"#;
        let c = Config::from_toml_str(toml).unwrap();
        assert_eq!(c.api_key, "secret-key");
        assert_eq!(c.model, "gemini-pro");
        assert_eq!(c.hotkey, "Alt+F4");
        assert!(c.mock_translate);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults_and_unknown_ignored() {
        let c = Config::from_toml_str("model = \"gemini-pro\"\nunknown_field = 42\n").unwrap();
        assert_eq!(c.model, "gemini-pro");
        assert_eq!(c.api_key, "");
        assert_eq!(c.hotkey, "Ctrl+PrintScreen");
        assert!(!c.mock_translate);
    }

    #[test]
    fn invalid_toml_is_err() {
        assert!(Config::from_toml_str("model = ").is_err());
        assert!(Config::from_toml_str("mock_translate = \"yes\"").is_err());
    }

    #[test]
    fn parse_report_without_contents_uses_defaults() {
        assert_eq!(parse_report(None), (Config::default(), None));
    }

    #[test]
    fn parse_report_with_valid_toml_parses() {
        let (cfg, err) = parse_report(Some("api_key = \"k\"\nmodel = \"gemini-pro\"\n"));
        assert_eq!(err, None);
        assert_eq!(cfg.api_key, "k");
        assert_eq!(cfg.model, "gemini-pro");
        assert_eq!(cfg.hotkey, Config::default().hotkey);
        assert!(!cfg.mock_translate);
    }

    #[test]
    fn parse_report_with_broken_toml_falls_back_and_reports() {
        let (cfg, err) = parse_report(Some("this is = = broken"));
        assert_eq!(cfg, Config::default());
        assert!(err.is_some());
    }

    #[test]
    fn parse_report_error_locates_the_fault_without_echoing_config_values() {
        for (contents, position) in [
            (
                "\nmodel = \"gemini-pro\"\napi_key = AIzaSy_TESTSECRET\n",
                "line 3, column 11: ",
            ),
            (
                "api_key = \"AIzaSy_TESTSECRET\" oops\n",
                "line 1, column 31: ",
            ),
            ("model = ", "line 1, column 9: "),
        ] {
            let (_, err) = parse_report(Some(contents));
            let err = err.expect("broken toml should be reported");
            assert!(err.starts_with(position), "{err}");
            assert!(!err.contains('\n'), "{err}");
            assert!(!err.contains("TESTSECRET"), "{err}");
        }
    }

    #[test]
    fn hotkey_default_spec() {
        assert_eq!(parse_hotkey("Ctrl+PrintScreen").unwrap(), (0x4002, 0x2C));
    }

    #[test]
    fn hotkey_case_insensitive() {
        assert_eq!(parse_hotkey("alt+f4").unwrap(), (0x4001, 0x73));
        assert_eq!(
            parse_hotkey("CONTROL + Shift + F12").unwrap(),
            (0x4006, 0x7B)
        );
        assert_eq!(
            parse_hotkey("Win+Control+alt+shift+q").unwrap(),
            (0x400F, 0x51)
        );
    }

    #[test]
    fn hotkey_named_keys() {
        assert_eq!(parse_hotkey("PrintScreen").unwrap(), (0x4000, 0x2C));
        assert_eq!(parse_hotkey("Space").unwrap(), (0x4000, 0x20));
        assert_eq!(parse_hotkey("Ctrl+Escape").unwrap(), (0x4002, 0x1B));
        assert_eq!(parse_hotkey("Esc").unwrap(), (0x4000, 0x1B));
        assert_eq!(parse_hotkey("F1").unwrap(), (0x4000, 0x70));
        assert_eq!(parse_hotkey("Ctrl+7").unwrap(), (0x4002, 0x37));
    }

    #[test]
    fn hotkey_errors() {
        assert!(parse_hotkey("Ctrl+").is_err());
        assert!(parse_hotkey("Banana").is_err());
        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("   ").is_err());
        assert!(parse_hotkey("Ctrl+Alt").is_err());
        assert!(parse_hotkey("Ctrl+F13").is_err());
        assert!(parse_hotkey("Ctrl+A+B").is_err());
        assert!(parse_hotkey("Ctrl+Print+Screen").is_err());
    }

    #[test]
    fn paths_are_under_config_dir() {
        assert_eq!(log_path(), config_dir().join("dokohon.log"));
        assert_eq!(config_dir().file_name().unwrap(), "dokohon");
    }
}
