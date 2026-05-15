use std::collections::HashMap;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;

const CASK_API: &str = "https://formulae.brew.sh/api/cask.json";

#[derive(Debug, Deserialize, Clone)]
pub struct Cask {
    pub token: String,
    #[serde(default)]
    pub name: Vec<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub desc: Option<String>,
    #[serde(default)]
    pub artifacts: Vec<serde_json::Value>,
}

/// Metadata derived from a cask, indexed for fast lookup.
#[derive(Debug, Clone)]
pub struct CaskInfo {
    pub token: String,
    pub display_names: Vec<String>,
    pub homepage: Option<String>,
    pub desc: Option<String>,
    pub bundle_ids: Vec<String>,
    pub apps: Vec<String>,
}

#[derive(Debug, Default)]
pub struct CaskIndex {
    pub by_token: HashMap<String, CaskInfo>,
    pub by_app_filename: HashMap<String, Vec<String>>,
    pub by_display_name: HashMap<String, Vec<String>>,
    pub by_bundle_id: HashMap<String, Vec<String>>,
}

pub fn fetch_casks() -> Result<Vec<Cask>> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .user_agent("convert-to-homebrew/0.1")
        .build();
    let resp = agent
        .get(CASK_API)
        .call()
        .context("HTTP request to formulae.brew.sh failed")?;
    let casks: Vec<Cask> = resp.into_json().context("parsing cask JSON")?;
    Ok(casks)
}

pub fn build_index(casks: &[Cask]) -> CaskIndex {
    let mut idx = CaskIndex::default();
    for c in casks {
        let mut info = CaskInfo {
            token: c.token.clone(),
            display_names: c.name.clone(),
            homepage: c.homepage.clone(),
            desc: c.desc.clone(),
            bundle_ids: Vec::new(),
            apps: Vec::new(),
        };

        for art in &c.artifacts {
            let Some(obj) = art.as_object() else { continue };

            if let Some(app_arr) = obj.get("app").and_then(|v| v.as_array()) {
                for app_val in app_arr {
                    if let Some(s) = app_val.as_str() {
                        info.apps.push(s.to_string());
                        idx.by_app_filename
                            .entry(s.to_lowercase())
                            .or_default()
                            .push(c.token.clone());
                    } else if let Some(map) = app_val.as_object() {
                        for (src, meta) in map {
                            info.apps.push(src.clone());
                            idx.by_app_filename
                                .entry(src.to_lowercase())
                                .or_default()
                                .push(c.token.clone());
                            if let Some(target) = meta
                                .as_object()
                                .and_then(|m| m.get("target"))
                                .and_then(|t| t.as_str())
                            {
                                info.apps.push(target.to_string());
                                idx.by_app_filename
                                    .entry(target.to_lowercase())
                                    .or_default()
                                    .push(c.token.clone());
                            }
                        }
                    }
                }
            }

            collect_bundle_ids_from_value(obj.get("uninstall"), &mut info.bundle_ids);
            collect_bundle_ids_from_value(obj.get("zap"), &mut info.bundle_ids);
        }

        for n in &c.name {
            idx.by_display_name
                .entry(n.to_lowercase())
                .or_default()
                .push(c.token.clone());
        }

        info.bundle_ids.sort();
        info.bundle_ids.dedup();
        for bid in &info.bundle_ids {
            idx.by_bundle_id
                .entry(bid.to_lowercase())
                .or_default()
                .push(c.token.clone());
        }

        idx.by_token.insert(c.token.clone(), info);
    }

    for v in idx.by_app_filename.values_mut() {
        v.sort();
        v.dedup();
    }
    for v in idx.by_display_name.values_mut() {
        v.sort();
        v.dedup();
    }
    for v in idx.by_bundle_id.values_mut() {
        v.sort();
        v.dedup();
    }
    idx
}

/// Walk a JSON value (array or object) to find bundle-ID strings.
/// Bundle IDs come from:
///  - uninstall.quit       (string or array of strings)
///  - uninstall.signal     (object with bundle ID key)
///  - uninstall.launchctl  (string or array of strings)
///  - uninstall.pkgutil    (often a bundle ID identifier)
///  - zap.trash / zap.delete (paths under ~/Library that contain the bundle ID)
fn collect_bundle_ids_from_value(value: Option<&serde_json::Value>, out: &mut Vec<String>) {
    let Some(v) = value else { return };
    match v {
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_bundle_ids_from_value(Some(item), out);
            }
        }
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                match k.as_str() {
                    "quit" | "signal" | "launchctl" | "login_item" => {
                        push_bundle_id_strings(v, out);
                    }
                    "pkgutil" => {
                        push_bundle_id_strings(v, out);
                    }
                    "trash" | "delete" | "rmdir" => {
                        push_bundle_ids_from_paths(v, out);
                    }
                    _ => {
                        // Recurse to find nested uninstall/zap structures
                        collect_bundle_ids_from_value(Some(v), out);
                    }
                }
            }
        }
        _ => {}
    }
}

fn push_bundle_id_strings(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) => {
            if looks_like_bundle_id(s) {
                out.push(s.clone());
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                push_bundle_id_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for (k, _) in map {
                if looks_like_bundle_id(k) {
                    out.push(k.clone());
                }
            }
        }
        _ => {}
    }
}

fn push_bundle_ids_from_paths(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) => {
            if let Some(bid) = bundle_id_from_path(s) {
                out.push(bid);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                push_bundle_ids_from_paths(item, out);
            }
        }
        _ => {}
    }
}

fn looks_like_bundle_id(s: &str) -> bool {
    // Reverse-DNS: at least two dots, all components are valid identifier-ish
    s.matches('.').count() >= 2
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
        && !s.contains('/')
        && !s.contains(' ')
}

fn bundle_id_from_path(path: &str) -> Option<String> {
    let prefixes = [
        "~/Library/Preferences/",
        "~/Library/Application Support/",
        "~/Library/Containers/",
        "~/Library/Group Containers/",
        "~/Library/Caches/",
        "~/Library/Saved Application State/",
        "~/Library/HTTPStorages/",
        "~/Library/LaunchAgents/",
        "~/Library/Logs/",
        "~/Library/WebKit/",
        "/Library/LaunchDaemons/",
        "/Library/PrivilegedHelperTools/",
    ];
    for p in &prefixes {
        if let Some(rest) = path.strip_prefix(p) {
            let segment = rest.split('/').next().unwrap_or(rest);
            let trimmed = segment
                .trim_end_matches(".plist")
                .trim_end_matches(".savedState");
            if looks_like_bundle_id(trimmed) {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Returns the "short" form of a cask token: the last `/`-delimited segment.
/// `brew list --cask` only emits short tokens, even for tap-installed casks
/// like `supercmdlabs/supercmd/supercmd`, so comparing full tokens against
/// that list misses third-party-tap installs. Always compare on this short form.
/// Live check via brew itself: returns the installed version of a cask if any.
/// Used for pre-flight verification so we never trash an .app for a cask that
/// brew already considers installed (which would cause `brew install` to try
/// to upgrade and fail because the .app source is gone).
pub fn installed_version(token: &str) -> Option<String> {
    let out = Command::new("brew")
        .args(["info", "--json=v2", "--cask", token])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let arr = v.get("casks")?.as_array()?;
    let cask = arr.first()?;
    let installed = cask.get("installed")?;
    if installed.is_null() {
        return None;
    }
    installed.as_str().map(String::from)
}

/// Returns the "short" form of a cask token: the last `/`-delimited segment.
/// `brew list --cask` only emits short tokens, even for tap-installed casks
/// like `supercmdlabs/supercmd/supercmd`, so comparing full tokens against
/// that list misses third-party-tap installs. Always compare on this short form.
pub fn short_token(token: &str) -> &str {
    token.rsplit('/').next().unwrap_or(token)
}

pub fn installed_casks() -> Vec<String> {
    let Ok(out) = Command::new("brew").args(["list", "--cask"]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(|s| s.to_string())
        .collect()
}

/// Fetch full cask metadata for every installed cask. We need this because the
/// public formulae.brew.sh JSON sometimes lags or omits casks that are perfectly
/// installable via the local Homebrew tap (e.g. `powershell` was missing from the
/// public catalog at the time of writing). Merging these into the index ensures
/// "already managed" detection works for anything `brew list --cask` reports.
pub fn fetch_installed_cask_details() -> Vec<Cask> {
    let Ok(out) = Command::new("brew")
        .args(["info", "--json=v2", "--installed", "--cask"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let Ok(parsed): Result<serde_json::Value, _> = serde_json::from_slice(&out.stdout) else {
        return Vec::new();
    };
    let Some(arr) = parsed.get("casks").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out_casks = Vec::with_capacity(arr.len());
    for entry in arr {
        let token = entry
            .get("full_token")
            .or_else(|| entry.get("token"))
            .and_then(|v| v.as_str());
        let Some(token) = token else { continue };
        let names: Vec<String> = entry
            .get("name")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let homepage = entry
            .get("homepage")
            .and_then(|v| v.as_str())
            .map(String::from);
        let desc = entry
            .get("desc")
            .and_then(|v| v.as_str())
            .map(String::from);
        let artifacts = entry
            .get("artifacts")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        out_casks.push(Cask {
            token: token.to_string(),
            name: names,
            homepage,
            desc,
            artifacts,
        });
    }
    out_casks
}

/// Merge a set of casks into an existing one, replacing entries with the same token.
/// Used to overlay locally-installed cask data on top of the public catalog.
pub fn merge_casks(base: &mut Vec<Cask>, overlay: Vec<Cask>) {
    use std::collections::HashSet;
    let overlay_tokens: HashSet<String> = overlay.iter().map(|c| c.token.clone()).collect();
    base.retain(|c| !overlay_tokens.contains(&c.token));
    base.extend(overlay);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_bundle_id_from_path() {
        assert_eq!(
            bundle_id_from_path("~/Library/Preferences/com.microsoft.copilot-mac.plist"),
            Some("com.microsoft.copilot-mac".to_string())
        );
        assert_eq!(
            bundle_id_from_path("~/Library/Containers/com.copilot.money/Data"),
            Some("com.copilot.money".to_string())
        );
        assert_eq!(bundle_id_from_path("/etc/hosts"), None);
        assert_eq!(
            bundle_id_from_path("~/Library/Application Support/com.foo.bar"),
            Some("com.foo.bar".to_string())
        );
    }

    #[test]
    fn looks_like_bundle_id_works() {
        assert!(looks_like_bundle_id("com.microsoft.copilot-mac"));
        assert!(looks_like_bundle_id("dev.zed.Zed"));
        assert!(!looks_like_bundle_id("just-a-name"));
        assert!(!looks_like_bundle_id("com.foo"));
        assert!(!looks_like_bundle_id("/path/with/slash"));
    }

    #[test]
    fn short_token_strips_tap_prefix() {
        assert_eq!(short_token("supercmdlabs/supercmd/supercmd"), "supercmd");
        assert_eq!(short_token("zed"), "zed");
        assert_eq!(short_token("homebrew/cask/firefox"), "firefox");
    }
}

