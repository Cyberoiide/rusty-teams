//! Writes the table of files the page may ask for (`ASSETS` in src/web/mod.rs): all of `web/`, and
//! what the page shares with the desktop app.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::{env, fs};

use flate2::Compression;
use flate2::write::GzEncoder;

const ART: &str = "../app/assets";
const FONTS: [&str; 4] = [
    "GoogleSansFlex-Regular.ttf",
    "GoogleSansFlex-SemiBold.ttf",
    "GoogleSansFlex-Bold.ttf",
    "GoogleSansFlex-Italic.ttf",
];

const INDEX: &str = "/index.html";
const ENTRY: &str = "/app.js";
/// Every stylesheet index.html names, in its order, as one file.
const STYLES: &str = "/page.css";
const STYLESHEET: &str = "<link rel=\"stylesheet\" href=\"";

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
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let files: Vec<_> = files
        .into_iter()
        .filter_map(|(url, path)| {
            let kind = content_type(&path)?;
            println!("cargo::rerun-if-changed={}", path.display());
            let path = here.join(path);
            let bytes = fs::read(&path).unwrap();
            Some((url, path, kind, bytes))
        })
        .collect();
    let mut files = files;
    let index = files.iter().find(|(url, ..)| url == INDEX).unwrap();
    let styles = page_styles(&String::from_utf8(index.3.clone()).unwrap(), &files);
    let path = out.join("page.css");
    fs::write(&path, &styles).unwrap();
    assert!(
        !files.iter().any(|(url, ..)| url == STYLES),
        "web{STYLES} is made by build.rs"
    );
    files.push((STYLES.to_owned(), path, "text/css; charset=utf-8", styles));
    // One version for every file of a build: what index.html names under it is never mixed with
    // another build's.
    let version = files
        .iter()
        .filter(|(url, ..)| url != INDEX)
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, (url, _, _, bytes)| {
            hash.rotate_left(5) ^ fnv(url.as_bytes()) ^ fnv(bytes)
        });
    let version = format!("{version:016x}");
    let mut table = format!("const PAGE_VERSION: &str = {version:?};\n");
    table += "static ASSETS: &[Asset] = &[\n";
    for (number, (url, path, kind, bytes)) in files.iter().enumerate() {
        let (url, kind) = (url.as_str(), *kind);
        let (path, bytes) = if url == INDEX {
            let html = String::from_utf8(bytes.clone()).unwrap();
            let html = versioned_index(&html, &version, &page_modules(&files));
            let path = out.join("index.html");
            fs::write(&path, &html).unwrap();
            (path, html.into_bytes())
        } else {
            (path.clone(), bytes.clone())
        };
        let gzip = match gzip(&bytes, kind) {
            Some(packed) => {
                let file = out.join(format!("{number}.gz"));
                fs::write(&file, packed).unwrap();
                format!("Some(include_bytes!({file:?}))")
            }
            None => "None".to_owned(),
        };
        // Weak: the gzip and the plain bytes share it.
        let etag = format!("W/\"{:016x}\"", fnv(&bytes));
        table += &format!(
            "    Asset {{ url: {url:?}, body: include_bytes!({path:?}), gzip: {gzip}, kind: {kind:?}, etag: {etag:?} }},\n"
        );
    }
    table += "];\n";
    fs::write(out.join("assets.rs"), table).unwrap();
}

/// Every module app.js loads, nearest first, from the `import` lines of the page's scripts.
fn page_modules(files: &[(String, PathBuf, &str, Vec<u8>)]) -> Vec<String> {
    let text = |url: &str| {
        let file = files.iter().find(|(found, ..)| found == url);
        let (.., bytes) =
            file.unwrap_or_else(|| panic!("a page script imports {url}, not a page file"));
        String::from_utf8(bytes.clone()).unwrap()
    };
    let mut modules = vec![ENTRY.to_owned()];
    let mut next = 0;
    while next < modules.len() {
        let url = modules[next].clone();
        next += 1;
        let text = text(&url);
        let folder = url.rsplit_once('/').unwrap().0;
        for marker in ["from \"", "import \""] {
            for name in text
                .split(marker)
                .skip(1)
                .filter_map(|rest| rest.split('"').next())
            {
                let mut path: Vec<&str> = folder.split('/').collect();
                for step in name.split('/') {
                    match step {
                        "." => {}
                        ".." => drop(path.pop()),
                        step => path.push(step),
                    }
                }
                let path = path.join("/");
                if !modules.contains(&path) {
                    modules.push(path);
                }
            }
        }
    }
    modules.remove(0);
    modules
}

/// The stylesheets index.html names, one after the other: the same rules in the same order, in
/// one request instead of one each. Their addresses must not depend on the file they are in.
fn page_styles(html: &str, files: &[(String, PathBuf, &str, Vec<u8>)]) -> Vec<u8> {
    let mut styles = Vec::new();
    // versioned_index drops whole lines: a link elsewhere would load twice, its attributes lost.
    for line in html
        .lines()
        .filter(|line| line.contains("rel=\"stylesheet\""))
    {
        let whole = line.starts_with(STYLESHEET)
            && line[STYLESHEET.len()..]
                .split_once('"')
                .is_some_and(|(_, end)| end == ">");
        assert!(
            whole,
            "index.html: `{line}` must be a line of its own, `{STYLESHEET}<file>\">`"
        );
    }
    for name in html
        .split(STYLESHEET)
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
    {
        let url = format!("/{name}");
        let file = files.iter().find(|(found, ..)| *found == url);
        let (.., bytes) = file.unwrap_or_else(|| panic!("index.html names {url}, not a page file"));
        let text = std::str::from_utf8(bytes).unwrap();
        for after in text.split("url(").skip(1) {
            let address = after.trim_start_matches(['"', '\'']);
            let fixed = address.starts_with('/') || address.starts_with("data:");
            assert!(
                fixed,
                "{url}: url({after:.20}…) is relative, name it from the root"
            );
        }
        assert!(
            !text.contains("@import"),
            "{url}: @import does not work inside {STYLES}"
        );
        styles.extend_from_slice(format!("/* {url} */\n").as_bytes());
        styles.extend_from_slice(bytes);
        styles.push(b'\n');
    }
    styles
}

/// index.html with its scripts and styles under `/v/<version>/`, and every module app.js loads
/// asked for at once: without that each `import` waits for the file that names it.
fn versioned_index(html: &str, version: &str, modules: &[String]) -> String {
    let base = format!("/v/{version}/");
    // The first stylesheet's line names them all.
    let mut first = true;
    let html: String = html
        .split_inclusive('\n')
        .filter_map(|line| match line.starts_with(STYLESHEET) {
            false => Some(line.to_owned()),
            true if std::mem::take(&mut first) => {
                Some(format!("{STYLESHEET}{}\">\n", &STYLES[1..]))
            }
            true => None,
        })
        .collect();
    let mut out = String::with_capacity(html.len() * 2);
    let mut rest = html.as_str();
    while let Some(start) = rest.find("=\"") {
        let (head, tail) = rest.split_at(start + 2);
        out.push_str(head);
        let value = tail.split('"').next().unwrap_or_default();
        let named = head.ends_with(" href=\"") || head.ends_with(" src=\"");
        let code = value.ends_with(".js") || value.ends_with(".css");
        if named && code && !value.starts_with('/') && !value.contains(':') {
            out.push_str(&base);
        }
        rest = tail;
    }
    out.push_str(rest);
    let preload: String = modules
        .iter()
        .map(|module| {
            format!(
                "<link rel=\"modulepreload\" href=\"{}{}\">\n",
                base,
                &module[1..]
            )
        })
        .collect();
    assert!(out.contains("</head>"), "index.html has no </head>");
    out.replacen("</head>", &format!("{preload}</head>"), 1)
}

/// The bytes packed with gzip, for text, pictures drawn as text and fonts, when that saves a tenth.
fn gzip(bytes: &[u8], kind: &str) -> Option<Vec<u8>> {
    let packs = kind.starts_with("text/")
        || kind.starts_with("application/")
        || kind == "image/svg+xml"
        || kind == "font/ttf";
    if !packs {
        return None;
    }
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(bytes).unwrap();
    let packed = encoder.finish().unwrap();
    (packed.len() < bytes.len() * 9 / 10).then_some(packed)
}

/// FNV-1a: the same bytes give the same tag in every build.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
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
