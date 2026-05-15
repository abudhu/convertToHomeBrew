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
    pub artifacts: Vec<serde_json::Value>,
}

#[derive(Debug, Default)]
pub struct CaskIndex {
    pub by_app_filename: HashMap<String, Vec<String>>,
    pub by_display_name: HashMap<String, Vec<String>>,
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
        for art in &c.artifacts {
            let Some(obj) = art.as_object() else {
                continue;
            };
            if let Some(app_arr) = obj.get("app").and_then(|v| v.as_array()) {
                for app_val in app_arr {
                    if let Some(s) = app_val.as_str() {
                        idx.by_app_filename
                            .entry(s.to_lowercase())
                            .or_default()
                            .push(c.token.clone());
                    } else if let Some(map) = app_val.as_object() {
                        for (src, meta) in map {
                            idx.by_app_filename
                                .entry(src.to_lowercase())
                                .or_default()
                                .push(c.token.clone());
                            if let Some(target) =
                                meta.as_object().and_then(|m| m.get("target")).and_then(|t| t.as_str())
                            {
                                idx.by_app_filename
                                    .entry(target.to_lowercase())
                                    .or_default()
                                    .push(c.token.clone());
                            }
                        }
                    }
                }
            }
        }
        for n in &c.name {
            idx.by_display_name
                .entry(n.to_lowercase())
                .or_default()
                .push(c.token.clone());
        }
    }
    for v in idx.by_app_filename.values_mut() {
        v.sort();
        v.dedup();
    }
    for v in idx.by_display_name.values_mut() {
        v.sort();
        v.dedup();
    }
    idx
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
