use std::path::{Path, PathBuf};

use plist::Value;

#[derive(Debug, Clone)]
pub struct RawApp {
    pub path: PathBuf,
    pub filename: String,
    pub display_name: Option<String>,
    pub bundle_id: Option<String>,
    pub version: Option<String>,
}

pub fn scan_applications() -> Vec<RawApp> {
    let dirs: Vec<PathBuf> = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/Applications/Utilities"),
        dirs::home_dir()
            .map(|h| h.join("Applications"))
            .unwrap_or_else(|| PathBuf::from("/dev/null")),
    ];

    let mut apps = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for d in dirs {
        if !d.is_dir() {
            continue;
        }
        let Ok(read) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".app") {
                continue;
            }
            if !path.is_dir() {
                continue;
            }
            if is_mas_app(&path) || is_apple_system_app(&path) {
                continue;
            }
            if !seen.insert(name.clone()) {
                continue;
            }
            let info = read_info_plist(&path);
            apps.push(RawApp {
                path: path.clone(),
                filename: name.clone(),
                display_name: info
                    .as_ref()
                    .and_then(|i| i.display_name.clone())
                    .or_else(|| Some(name.trim_end_matches(".app").to_string())),
                bundle_id: info.as_ref().and_then(|i| i.bundle_id.clone()),
                version: info.as_ref().and_then(|i| i.version.clone()),
            });
        }
    }
    apps
}

#[derive(Debug, Default)]
struct InfoPlist {
    display_name: Option<String>,
    bundle_id: Option<String>,
    version: Option<String>,
}

fn read_info_plist(app: &Path) -> Option<InfoPlist> {
    let plist_path = app.join("Contents/Info.plist");
    let value = Value::from_file(&plist_path).ok()?;
    let dict = value.as_dictionary()?;
    let get_str = |k: &str| {
        dict.get(k)
            .and_then(|v| v.as_string())
            .map(|s| s.to_string())
    };
    Some(InfoPlist {
        display_name: get_str("CFBundleDisplayName").or_else(|| get_str("CFBundleName")),
        bundle_id: get_str("CFBundleIdentifier"),
        version: get_str("CFBundleShortVersionString").or_else(|| get_str("CFBundleVersion")),
    })
}

fn is_mas_app(app: &Path) -> bool {
    app.join("Contents/_MASReceipt").exists()
}

fn is_apple_system_app(app: &Path) -> bool {
    let plist_path = app.join("Contents/Info.plist");
    let Ok(value) = Value::from_file(&plist_path) else {
        return false;
    };
    let Some(dict) = value.as_dictionary() else {
        return false;
    };
    let Some(bid) = dict.get("CFBundleIdentifier").and_then(|v| v.as_string()) else {
        return false;
    };
    bid.starts_with("com.apple.")
}
