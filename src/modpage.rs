//! A mod's own page on LoversLab, and the files it offers.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use scraper::{ElementRef, Html};
use url::Url;

use crate::category::{attr, full_url, re, sel, text};
use crate::description::{self, is_picture, Block};
use crate::mega;
use crate::records::identity;

const SIZE: &str = r"(?i)\b\d+(?:\.\d+)?\s*(?:B|KB|MB|GB)\b";

#[derive(Clone, Debug, Default)]
pub struct ModPage {
    pub blocks: Vec<Block>,
    pub screenshots: Vec<String>,
    /// What the page's title adds after the mod's name.
    pub version: String,
    csrf_key: String,
    mega_links: Vec<String>,
    has_download: bool,
    asks_to_sign_in: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileOption {
    pub name: String,
    pub url: String,
    /// Its size and date, as the page writes them.
    pub about: String,
}

/// What came back for `<mod>/?do=download`.
#[derive(Clone, Debug, Default)]
pub struct DownloadPage {
    pub url: String,
    pub html: String,
    /// Set if it was the file itself: its `Content-Disposition`.
    pub file: Option<String>,
}

fn csrf_key(html: &str) -> Option<String> {
    static IN_URL: OnceLock<Regex> = OnceLock::new();
    static SETTING: OnceLock<Regex> = OnceLock::new();
    static JSON: OnceLock<Regex> = OnceLock::new();
    let find = |r: &Regex| r.captures(html).map(|c| c[1].to_owned());
    find(re(&IN_URL, r"(?i)csrfKey=([a-f0-9]{16,})"))
        .or_else(|| find(re(&SETTING, r#"(?i)ips\.setSetting\(\s*['"]csrfKey['"]\s*,\s*['"]([a-f0-9]+)['"]"#)))
        .or_else(|| find(re(&JSON, r#"(?i)['"]csrfKey['"]\s*:\s*['"]([a-f0-9]+)['"]"#)))
}

fn asks_to_sign_in(html: &str) -> bool {
    let low = html.to_lowercase();
    ["sign in", "elsigninbutton", "ipsform_login"].iter().any(|t| low.contains(t))
}

/// `<mod page>/?do=download`, which shows its files or starts the only one.
pub fn download_page_url(mod_url: &str) -> String {
    format!("{}/?do=download", mod_url.split('?').next().unwrap_or("").trim_end_matches('/'))
}

pub fn parse(html: &str, title: &str) -> ModPage {
    let doc = Html::parse_document(html);
    let description = doc
        .select(&sel(
            "section.ipsType_richText, article .ipsType_richText, .cFileDesc .ipsType_richText, .ipsType_richText, \
             [data-role='commentContent'], .cFileDesc",
        ))
        .next();
    let blocks = description.map(description::blocks).unwrap_or_default();

    let mut screenshots = Vec::new();
    let shown = sel(
        ".ipsCarousel a[data-fullurl], .ipsCarousel img, .cFileScreenshots a[data-fullurl], .cFileScreenshots img, \
         section[data-controller*='screenshots'] img, a[data-ipslightbox] img",
    );
    for node in doc.select(&shown) {
        // Not pictures of other mods or people
        let foreign = |e: ElementRef| {
            let classes = attr(e, "class").to_lowercase();
            ["ipsuserphoto", "cauthorpane", "ipscomment"].iter().any(|c| classes.contains(c))
        };
        if node.ancestors().filter_map(ElementRef::wrap).any(foreign) {
            continue;
        }
        let is_link = node.value().name() == "a";
        let link = if is_link { Some(node) } else { node.ancestors().filter_map(ElementRef::wrap).find(|e| e.value().name() == "a") };
        let mut addresses = Vec::new();
        // The small picture inside a link stands for the full one
        let full = link.map_or("", |a| attr(a, "data-fullurl"));
        if is_picture(&full_url(full)) {
            addresses.push(full);
        }
        if !is_link {
            addresses.extend(["data-src", "src", "data-fullurl"].map(|a| attr(node, a)));
        }
        addresses.extend(link.iter().flat_map(|a| ["data-fullurl", "href"].map(|n| attr(*a, n))));
        let found = addresses.into_iter().map(full_url).find(|a| {
            let low = a.to_lowercase();
            is_picture(a) && [".png", ".jpg", ".jpeg", ".webp", ".gif", "uploads/"].iter().any(|e| low.contains(e))
        });
        screenshots.extend(found);
    }
    screenshots.extend(description::pictures(&blocks));
    let mut seen = HashSet::new();
    screenshots.retain(|s| seen.insert(s.clone()));

    let heading = doc.select(&sel("h1.ipsType_pageTitle span.ipsContained")).next().map(text).unwrap_or_default();
    let version = heading
        .get(..title.len())
        .filter(|start| !title.is_empty() && start.to_lowercase() == title.to_lowercase())
        .map(|_| heading[title.len()..].trim().to_owned());

    ModPage {
        blocks,
        screenshots,
        version: version.unwrap_or_default(),
        csrf_key: csrf_key(html).unwrap_or_default(),
        mega_links: mega::links(&description.map_or_else(|| html.to_owned(), |d| d.html())),
        has_download: doc.select(&sel("a[href*='do=download']")).next().is_some(),
        asks_to_sign_in: asks_to_sign_in(html),
    }
}

/// Makes a download address go straight to the file, without the "are you sure" page.
fn confirmed(address: &Url, key: &str) -> String {
    let mut query: Vec<(String, String)> = Vec::new();
    for (k, v) in address.query_pairs() {
        match query.iter_mut().find(|(known, _)| *known == k) {
            Some(known) => known.1 = v.into_owned(),
            None => query.push((k.into_owned(), v.into_owned())),
        }
    }
    let mut set = |k: &str, v: &str, replace: bool| match query.iter_mut().find(|(known, _)| known == k) {
        Some(known) if replace => known.1 = v.to_owned(),
        Some(_) => {}
        None => query.push((k.to_owned(), v.to_owned())),
    };
    set("do", "download", false);
    set("confirm", "1", true);
    set("t", "1", false);
    if !key.is_empty() {
        let empty = address.query_pairs().any(|(k, v)| k == "csrfKey" && v.is_empty());
        set("csrfKey", key, empty);
    }
    let mut out = address.clone();
    out.query_pairs_mut().clear().extend_pairs(query);
    out.into()
}

/// The files a mod offers, newest version first.
pub fn options(mod_url: &str, title: &str, page: &ModPage, answer: &DownloadPage) -> Result<Vec<FileOption>, String> {
    let address = download_page_url(mod_url);
    if mega::is_mega(&answer.url) {
        return Ok(mega_options(&[answer.url.clone()], title));
    }
    if let Some(disposition) = &answer.file {
        return Ok(vec![FileOption { name: file_name(disposition, title), url: address, about: String::new() }]);
    }
    let base = Url::parse(&address).map_err(|_| "This mod has no address on LoversLab.")?;
    let key = csrf_key(&answer.html).unwrap_or_else(|| page.csrf_key.clone());
    let doc = Html::parse_document(&answer.html);
    let mut found: Vec<FileOption> = Vec::new();
    let mut add = |name: &dyn Fn(usize) -> String, address: Result<Url, url::ParseError>, about: String| {
        let Ok(url) = address.map(|a| confirmed(&a, &key)) else { return };
        if !found.iter().any(|f| f.url == url) {
            let name = name(found.len() + 1);
            found.push(FileOption { name, url, about });
        }
    };

    let name_sel = sel("h4.ipsDataItem_title, .ipsDataItem_main strong, .ipsType_break, strong");
    let meta_sel = sel("p.ipsType_light, .ipsDataItem_meta, .ipsType_light");
    let mut any = false;
    for a in doc.select(&sel("a[href*='do=download'][href*='r=']")) {
        any = true;
        let up = || a.ancestors().filter_map(ElementRef::wrap);
        let row = up().find(|e| e.value().name() == "li").or_else(|| up().find(|e| e.value().name() == "tr")).or_else(|| up().next());
        let shown = row.and_then(|r| r.select(&name_sel).next()).map(text).filter(|t| !t.is_empty()).unwrap_or_else(|| text(a));
        let about = row.map(|r| about(r, r.select(&meta_sel).next())).unwrap_or_default();
        let unnamed = matches!(shown.to_lowercase().as_str(), "" | "download" | "download this file");
        add(&|n| if unnamed { format!("{title} file {n}") } else { shown.clone() }, base.join(attr(a, "href")), about);
    }
    if !any {
        for el in doc.select(&sel("[data-fileid]")) {
            let id = attr(el, "data-fileid");
            if id.is_empty() {
                continue;
            }
            any = true;
            let label: String = text(el).chars().take(80).collect();
            let name = if label.is_empty() { format!("{title} file {id}") } else { label };
            add(&|_| name.clone(), Url::parse(&format!("{address}&r={id}")), String::new());
        }
    }
    if !any {
        for a in doc.select(&sel("a[href*='do=download'][href*='confirm=1']")) {
            add(&|_| title.to_owned(), base.join(attr(a, "href")), String::new());
        }
    }

    let mut links = mega::links(&answer.html);
    links.extend(page.mega_links.iter().filter(|l| !links.contains(l)).cloned().collect::<Vec<_>>());
    found.extend(mega_options(&links, title));
    if found.is_empty() && !key.is_empty() && page.has_download {
        found.push(FileOption { name: title.to_owned(), url: format!("{address}&confirm=1&t=1&csrfKey={key}"), about: String::new() });
    }
    if found.is_empty() {
        let blocked = if answer.html.is_empty() { page.asks_to_sign_in } else { asks_to_sign_in(&answer.html) };
        return Err(if blocked {
            "LoversLab wants you to sign in before downloading. Press Sign in, then try again.".into()
        } else {
            "No files to download were found on this mod's page.".into()
        });
    }
    if found.iter().any(|f| version_key(f).is_some()) {
        found.sort_by_cached_key(|f| std::cmp::Reverse(version_key(f)));
    }
    Ok(found)
}

fn mega_options(links: &[String], title: &str) -> Vec<FileOption> {
    let one = links.len() == 1;
    let named = |i: usize, url: &String| {
        let n = i + 1;
        let (name, about) = match (mega::is_folder(url), one) {
            (true, true) => (format!("{title} (MEGA Folder)"), "MEGA.nz Folder"),
            (true, false) => (format!("{title} (MEGA Folder #{n})"), "MEGA.nz Folder"),
            (false, true) => (format!("{title}.zip"), "MEGA.nz File"),
            (false, false) => (format!("{title} #{n}.zip"), "MEGA.nz File"),
        };
        FileOption { name, url: url.clone(), about: about.to_owned() }
    };
    links.iter().enumerate().map(|(i, url)| named(i, url)).collect()
}

/// "12.3 MB • 5 days ago" from a file's row.
fn about(row: ElementRef, meta: Option<ElementRef>) -> String {
    static SIZE_RE: OnceLock<Regex> = OnceLock::new();
    let size = re(&SIZE_RE, SIZE);
    let stats = row.select(&sel(".ipsDataItem_stats_number, .ipsDataItem_stats, .ipsType_minorHeading")).next();
    let mut parts: Vec<String> = stats.map(text).filter(|t| size.is_match(t)).into_iter().collect();
    let has_size = |parts: &[String]| parts.iter().any(|p| size.is_match(p));
    for part in meta.map(text).unwrap_or_default().split('/').map(str::trim).filter(|p| !p.is_empty()) {
        if !(size.is_match(part) && has_size(&parts)) {
            parts.push(part.to_owned());
        }
    }
    if !has_size(&parts) {
        if let Some(found) = size.find(&text(row)) {
            parts.insert(0, found.as_str().to_owned());
        }
    }
    let mut seen = HashSet::new();
    parts.retain(|p| seen.insert(p.clone()));
    parts.join(" • ")
}

/// The first version number in a file's name or details, for sorting.
fn version_key(f: &FileOption) -> Option<Vec<u128>> {
    static DOTTED: OnceLock<Regex> = OnceLock::new();
    static SHORT: OnceLock<Regex> = OnceLock::new();
    let text = format!("{} {}", f.name, f.about);
    let found = re(&DOTTED, r"(?i)\b(?:v|ver|version)?\s*(\d+(?:\.\d+)+)\b")
        .captures(&text)
        .or_else(|| re(&SHORT, r"(?i)\bv(\d+)\b").captures(&text))?;
    Some(found[1].split('.').map(|n| n.parse().unwrap_or(u128::MAX)).collect())
}

/// The file name a `Content-Disposition` header gives, or one made from the mod's title.
fn file_name(disposition: &str, title: &str) -> String {
    static UTF8: OnceLock<Regex> = OnceLock::new();
    static PLAIN: OnceLock<Regex> = OnceLock::new();
    let find = |r: &Regex| {
        let raw = r.captures(disposition)?[1].trim_matches([' ', '"']).replace('+', "%2B");
        let decoded = url::form_urlencoded::parse(raw.replace('&', "%26").replace('=', "%3D").as_bytes()).next()?.0.into_owned();
        Some(decoded).filter(|n| !n.is_empty())
    };
    find(re(&UTF8, r"(?i)filename\*=UTF-8''([^;\r\n]+)"))
        .or_else(|| find(re(&PLAIN, r#"(?i)filename="?([^";\r\n]+)"?"#)))
        .unwrap_or_else(|| {
            let clean: String = title.chars().filter(|c| !r#"<>:"/\|?*"#.contains(*c)).collect();
            format!("{}.zip", if clean.trim().is_empty() { "mod_archive" } else { clean.trim() })
        })
}

/// Whether all files are versions or mirrors of one mod, so a new download replaces what was
/// installed from the page before.
pub fn is_one_mod(options: &[FileOption]) -> bool {
    static MIRROR: OnceLock<Regex> = OnceLock::new();
    let mirror = re(&MIRROR, r"(?i)\(\s*mega(?:\s+mirror)?\s*\)");
    if options.is_empty() || options.iter().any(|o| mega::is_folder(&o.url)) {
        return false;
    }
    let mut names = options.iter().map(|o| identity(&mirror.replace_all(&o.name, "")));
    let first = names.next().expect("not empty");
    options.len() == 1 || !first.is_empty() && names.all(|n| n == first)
}
