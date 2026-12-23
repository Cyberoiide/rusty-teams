//! Writes the table of files the page may ask for (`ASSETS` in src/web/mod.rs): all of `web/`, and
//! what the page shares with the desktop app.

use std::path::{Path, PathBuf};
use std::{env, fs};

const ART: &str = "../app/assets";
const FONTS: [&str; 4] = [
    "GoogleSansFlex-Regular.ttf",
    "GoogleSansFlex-SemiBold.ttf",
    "GoogleSansFlex-Bold.ttf",
    "GoogleSansFlex-Italic.ttf",
];

fn main() {
    let art = Path::new(ART);
    let mut files = Vec::new();
    walk(Path::new("web"), "", &mut files);
    walk(&art.join("symbols"), "/symbols", &mut files);
    for font in FONTS {
        files.push((format!("/fonts/{font}"), art.join("fonts").join(font)));
    }
    files.push(("/icon.png".into(), art.join("icon/teams-fast-256.png")));
    files.push(("/data/emoticons.tsv".into(), art.join("emoticons.tsv")));
    files.push(("/data/emoji-en.tsv".into(), art.join("emoji/emoji-en.tsv")));
    let here = env::current_dir().unwrap();
    let mut table = String::from("static ASSETS: &[(&str, &[u8], &str)] = &[\n");
    for (url, path) in files {
        if let Some(kind) = content_type(&path) {
            let path = here.join(path);
            table += &format!("    ({url:?}, include_bytes!({path:?}), {kind:?}),\n");
        }
    }
    table += "];\n";
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("assets.rs"), table).unwrap();
}

/// The files of `folder` and the folders in it, each with its address under `url`.
fn walk(folder: &Path, url: &str, files: &mut Vec<(String, PathBuf)>) {
    // Also tells of a file added or removed.
    println!("cargo::rerun-if-changed={}", folder.display());
    let mut entries: Vec<_> = fs::read_dir(folder)
        .unwrap_or_else(|error| panic!("{}: {error}", folder.display()))
        .map(|entry| entry.unwrap())
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().into_string().unwrap();
        let url = format!("{url}/{name}");
        if name.starts_with('.') {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            walk(&entry.path(), &url, files);
        } else {
            files.push((url, entry.path()));
        }
    }
}

/// `None` for what is not part of the page: notes and licences.
fn content_type(path: &Path) -> Option<&'static str> {
    Some(match path.extension()?.to_str()? {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "tsv" => "text/tab-separated-values; charset=utf-8",
        "ttf" => "font/ttf",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        "md" => return None,
        other => panic!(
            "no content type for .{other}, add it here: {}",
            path.display()
        ),
    })
}
