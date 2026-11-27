//! config.toml next to the exe (portable). Read with serde; written back one key at a time through
//! toml_edit so a hand-edited file keeps its comments and layout. Unknown or broken files fall back to
//! defaults instead of failing.

use serde::Deserialize;

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// "" = follow Windows, "light", "dark"
    pub theme: String,
    /// "" = follow Windows, "zh-CN", "en"
    pub lang: String,
    /// Junk and browser cleaning: "permanent" (default) or "recycle"
    pub junk_delete: String,
    /// Uninstall leftovers, force removal, delete after unlocking: "recycle" (default) or "permanent"
    pub other_delete: String,
    /// Junk categories the user ticked last time (missing = the defaults). Was `junk_checked` before the
    /// categories were merged into groups: those ids are gone, so the old list is not read
    pub junk_ticked: Option<Vec<String>>,
    /// Folded nodes of the junk category tree ("System", "Browser/Google Chrome")
    pub junk_folded: Vec<String>,
    /// Startup page: also list tasks under \Microsoft\
    pub show_ms_tasks: bool,
    /// Uninstall page: also list system components / frameworks
    pub show_system_apps: bool,
    /// Width of the left list per page in pixels, set by dragging (0 = default)
    pub side_widths: Vec<i32>,
    /// Main window size in pixels (0 = default)
    pub width: i32,
    pub height: i32,
}

pub fn path() -> std::path::PathBuf {
    crate::brand::exe_dir().join(crate::brand::CONFIG_FILE)
}

pub fn load() -> Config {
    std::fs::read_to_string(path()).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
}

/// Set (Some) or remove (None) top-level keys and save atomically. False = could not write
pub fn set(changes: &[(&str, Option<toml_edit::Value>)]) -> bool {
    let p = path();
    let text = std::fs::read_to_string(&p).unwrap_or_default();
    let Ok(mut doc) = text.parse::<toml_edit::DocumentMut>() else { return false };
    for (k, v) in changes {
        match v {
            Some(v) => {
                doc[*k] = toml_edit::Item::Value(v.clone());
            }
            None => {
                doc.remove(k);
            }
        }
    }
    let tmp = p.with_extension("toml.tmp");
    std::fs::write(&tmp, doc.to_string()).is_ok() && std::fs::rename(&tmp, &p).is_ok()
}

pub fn set_str(key: &str, v: &str) -> bool {
    set(&[(key, (!v.is_empty()).then(|| v.into()))])
}

pub fn set_bool(key: &str, v: bool) -> bool {
    set(&[(key, v.then(|| true.into()))])
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_partial_and_bad() {
        let c: super::Config = toml::from_str("theme = \"dark\"\njunk_ticked = [\"temp\"]").unwrap();
        assert_eq!(c.theme, "dark");
        assert_eq!(c.junk_ticked.as_deref(), Some(&["temp".to_string()][..]));
        assert!(c.junk_delete.is_empty());
        assert!(toml::from_str::<super::Config>("theme = 3").is_err()); // load() then falls back to default
    }
}
