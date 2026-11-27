//! Interface text. `t("key")` returns the current language's string, `fill()` replaces `{name}` placeholders.
//!
//! Text lives in lang/*.toml (nested tables flattened to dotted keys: `[junk] title` → `junk.title`).
//! zh-CN and en are compiled in; `lang/<tag>.toml` beside the exe adds a language or overrides a
//! built-in one key by key. English always fills the gaps, a missing key shows as the key itself
//! (easy to spot, never a crash). Same scheme as ObCommander, trimmed to two built-in languages.
//! A file's top-level `name = "Deutsch"` is what the language menu shows.

use std::collections::HashMap;
use std::sync::RwLock;

type Table = &'static HashMap<String, String>;

const BUILTIN: &[(&str, &str)] = &[("zh-CN", include_str!("../lang/zh-CN.toml")), ("en", include_str!("../lang/en.toml"))];

static CUR: RwLock<Option<Table>> = RwLock::new(None);
static CUR_TAG: RwLock<String> = RwLock::new(String::new());

fn empty() -> Table {
    static E: std::sync::OnceLock<HashMap<String, String>> = std::sync::OnceLock::new();
    E.get_or_init(HashMap::new)
}

pub fn t(key: &'static str) -> &'static str {
    let cur = CUR.read().unwrap_or_else(|e| e.into_inner());
    cur.unwrap_or_else(empty).get(key).map_or(key, |s| s.as_str())
}

/// Like [`t`] for keys built at run time
pub fn ts(key: &str) -> String {
    let cur = CUR.read().unwrap_or_else(|e| e.into_inner());
    cur.unwrap_or_else(empty).get(key).cloned().unwrap_or_else(|| key.to_string())
}

/// `fill(t("x"), &[("n", "3")])` replaces `{n}`
pub fn fill(tpl: &str, args: &[(&str, &str)]) -> String {
    let mut s = tpl.to_string();
    for (k, v) in args {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

/// Built-in languages: (tag, name)
const NAMES: [(&str, &str); 2] = [("zh-CN", "简体中文"), ("en", "English")];
/// Written into the language folder for translators; never listed as a language
pub const TEMPLATE: &str = "template.toml";

pub fn lang_dir() -> std::path::PathBuf {
    crate::brand::exe_dir().join("lang")
}

/// Every language there is, (tag, name): the built-in ones, then the files in the language folder
pub fn available() -> Vec<(String, String)> {
    available_in(&lang_dir())
}

fn available_in(dir: &std::path::Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = NAMES.iter().map(|(t, n)| (t.to_string(), n.to_string())).collect();
    let mut found: Vec<(String, String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("toml")) && p.file_name().is_some_and(|n| n != TEMPLATE))
        .filter_map(|p| {
            let tag = p.file_stem()?.to_str()?.to_string();
            let name = parse(&std::fs::read_to_string(&p).ok()?).remove("name").filter(|n| !n.is_empty()).unwrap_or_else(|| tag.clone());
            Some((tag, name))
        })
        .filter(|(tag, _)| NAMES.iter().all(|(t, _)| !t.eq_ignore_ascii_case(tag)))
        .collect();
    found.sort();
    out.extend(found);
    out
}

/// Writes `lang/template.toml` (all English text, with how to translate it on top); returns its path
pub fn write_template() -> std::io::Result<std::path::PathBuf> {
    let dir = lang_dir();
    std::fs::create_dir_all(&dir)?;
    let p = dir.join(TEMPLATE);
    std::fs::write(&p, template())?;
    Ok(p)
}

fn template() -> String {
    format!(
        "# {app} interface text. To add a language (an AI translator does this well):\n\
         # 1. Translate every value on the right of \"=\" into the language; keep the keys, [sections] and quotes.\n\
         # 2. Keep {{placeholders}} as they are (you may move them), and keep \\n line breaks.\n\
         # 3. Set name below to the language's own name (Deutsch, 日本語…).\n\
         # 4. Save as <tag>.toml in this folder (de.toml, ja.toml, pt-BR.toml…), then pick it in Settings > Language.\n\
         # Untranslated keys show in English. zh-CN.toml or en.toml here overrides the built-in text.\n\n\
         name = \"English\"\n\n{en}",
        app = crate::brand::DISPLAY,
        en = BUILTIN[1].1
    )
}

/// The current language tag ("zh-CN", "en")
pub fn tag() -> String {
    CUR_TAG.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// tag empty = follow the system UI language (Chinese → zh-CN, anything else → en).
/// The table is leaked once per language switch so `t()` can hand out `&'static str` without allocating.
/// Picking the same language again reloads it, so an edited file shows at once.
pub fn set_language(tag: &str) {
    let tag = if tag.is_empty() { system_tag() } else { tag.to_string() };
    let table: Table = Box::leak(Box::new(load(&lang_dir(), &tag)));
    *CUR.write().unwrap_or_else(|e| e.into_inner()) = Some(table);
    *CUR_TAG.write().unwrap_or_else(|e| e.into_inner()) = tag;
}

fn system_tag() -> String {
    let lang = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    // primary language id 0x04 = Chinese
    if lang & 0x3FF == 0x04 { "zh-CN".into() } else { "en".into() }
}

/// English first, then the built-in language, then its file in `dir`: missing keys show English, not the key
fn load(dir: &std::path::Path, tag: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for want in ["en", tag] {
        if let Some((_, src)) = BUILTIN.iter().find(|(t, _)| t.eq_ignore_ascii_case(want)) {
            out.extend(parse(src));
        }
    }
    if let Ok(text) = std::fs::read_to_string(dir.join(format!("{tag}.toml"))) {
        out.extend(parse(&text).into_iter().filter(|(_, v)| !v.is_empty()));
    }
    out
}

fn parse(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Ok(v) = text.parse::<toml::Table>() {
        flatten("", &toml::Value::Table(v), &mut out);
    }
    out
}

fn flatten(prefix: &str, v: &toml::Value, out: &mut HashMap<String, String>) {
    match v {
        toml::Value::Table(t) => {
            for (k, v) in t {
                let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                flatten(&key, v, out);
            }
        }
        toml::Value::String(s) => {
            out.insert(prefix.to_string(), s.clone());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// zh-CN and en carry exactly the same keys, and every `t("…")` in the sources exists
    #[test]
    fn languages_complete() {
        let zh = parse(BUILTIN[0].1);
        let en = parse(BUILTIN[1].1);
        for (name, text) in BUILTIN {
            if let Err(e) = text.parse::<toml::Table>() {
                panic!("{name}.toml: {e}");
            }
        }
        let mut missing: Vec<String> = zh.keys().filter(|k| !en.contains_key(*k)).map(|k| format!("en lacks {k}")).collect();
        missing.extend(en.keys().filter(|k| !zh.contains_key(*k)).map(|k| format!("zh-CN lacks {k}")));
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for file in walk(&src) {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            for (i, _) in text.match_indices("t(\"") {
                // skip things like `ts("` / `fmt("` / `assert("`: the char before must not be a letter
                if i > 0 && text.as_bytes()[i - 1].is_ascii_alphanumeric() || i > 0 && text.as_bytes()[i - 1] == b'_' {
                    continue;
                }
                let rest = &text[i + 3..];
                let Some(end) = rest.find('"') else { continue };
                let key = &rest[..end];
                if key.contains('.') && !key.contains(' ') && !zh.contains_key(key) {
                    missing.push(format!("{} uses missing key {key}", file.file_name().unwrap().to_string_lossy()));
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "{missing:#?}");
    }

    fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
        out
    }

    /// A file in the language folder is a language of its own (English under it) or overrides a
    /// built-in one; the template parses and is never listed
    #[test]
    fn language_files() {
        let dir = std::env::temp_dir().join(format!("obcleaner-lang-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("de.toml"), "name = \"Deutsch\"\n[common]\nok = \"OK!\"\ncancel = \"\"\n").unwrap();
        std::fs::write(dir.join("zh-CN.toml"), "[common]\nok = \"好\"\n").unwrap();
        std::fs::write(dir.join(TEMPLATE), template()).unwrap();
        let tags: Vec<String> = available_in(&dir).into_iter().map(|l| l.0).collect();
        assert_eq!(tags, ["zh-CN", "en", "de"]);
        assert_eq!(available_in(&dir)[2].1, "Deutsch");
        let de = load(&dir, "de");
        assert_eq!(de["common.ok"], "OK!");
        assert_eq!(de["common.cancel"], "Cancel", "empty translation falls back to English");
        let zh = load(&dir, "zh-CN");
        assert_eq!(zh["common.ok"], "好");
        assert_eq!(zh["common.cancel"], "取消");
        assert_eq!(parse(&template()).len(), parse(BUILTIN[1].1).len() + 1, "template = every English key + name");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fill_replaces() {
        assert_eq!(fill("{n} files, {size}", &[("n", "3"), ("size", "1 MB")]), "3 files, 1 MB");
    }
}
