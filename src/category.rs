//! LoversLab's list pages.

use std::sync::OnceLock;

use regex::Regex;
use scraper::{ElementRef, Html, Selector};

pub const SITE: &str = "https://www.loverslab.com";
/// Tried in this order when the address in Settings shows no mods.
pub const CATEGORIES: [&str; 2] = [
    "https://www.loverslab.com/files/category/263-crusader-kings-3/",
    "https://www.loverslab.com/files/category/264-crusader-kings-iii/",
];

/// What the apps know about a mod on LoversLab without opening its page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    pub mod_id: String,
    pub title: String,
    pub author: String,
    pub version: String,
    pub updated_iso: String,
    pub updated: String,
    pub downloads: String,
    pub url: String,
    pub thumbnail: String,
    pub summary: String,
}

pub(crate) fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).unwrap())
}

pub(crate) fn sel(css: &str) -> Selector {
    Selector::parse(css).unwrap()
}

/// Text with every run of whitespace collapsed to one space.
pub(crate) fn text(el: ElementRef) -> String {
    el.text().flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ")
}

pub(crate) fn attr<'a>(el: ElementRef<'a>, name: &str) -> &'a str {
    el.value().attr(name).unwrap_or("").trim()
}

/// A full address for one written relative to the site.
pub(crate) fn full_url(address: &str) -> String {
    let a = address.trim();
    if a.is_empty() || a.starts_with("data:") {
        String::new()
    } else if a.starts_with("//") {
        format!("https:{a}")
    } else if a.starts_with('/') {
        format!("{SITE}{a}")
    } else if !a.starts_with("http") {
        format!("{SITE}/{a}")
    } else {
        a.to_owned()
    }
}

/// The address of one page of the list, sorted by `sort` (such as `file_updated`).
pub fn page_url(category: &str, page: usize, sort: &str) -> String {
    let base = category.split('?').next().unwrap_or(category).trim_end_matches('/');
    let page = if page > 1 { format!("page={page}&") } else { String::new() };
    format!("{base}/?{page}sortby={sort}&sortdirection=desc")
}

/// The numeric category ID from a LoversLab category URL, e.g. `263` from `.../files/category/263-crusader-kings-3/`.
pub fn category_id(category: &str) -> Option<&str> {
    static CAT: OnceLock<Regex> = OnceLock::new();
    re(&CAT, r"/files/category/(\d+)").captures(category).and_then(|c| c.get(1)).map(|m| m.as_str())
}

/// The address of one page of LoversLab's server-side search for files in `category`.
pub fn search_url(category: &str, query: &str, page: usize) -> String {
    let origin = crate::browser::origin(category);
    let base = if origin.starts_with("http://") || origin.starts_with("https://") { origin } else { SITE };
    let q: String = url::form_urlencoded::byte_serialize(query.trim().as_bytes()).collect();
    let mut url = format!("{base}/search/?q={q}&type=downloads_file");
    if let Some(node) = category_id(category) {
        url.push_str(&format!("&nodes={node}"));
    }
    if page > 1 {
        url.push_str(&format!("&page={page}"));
    }
    url.push_str("&search_and_or=and&search_in=titles&sortby=relevancy");
    url
}

/// Whether an IPS4 list or search page has another page after this one.
pub fn has_next_page(html: &str) -> bool {
    let doc = Html::parse_document(html);
    if doc.select(&sel("li.ipsPagination_next:not(.ipsPagination_inactive) a[href]")).next().is_some() {
        return true;
    }
    if doc.select(&sel("li.ipsPagination_next.ipsPagination_inactive")).next().is_some() {
        return false;
    }
    doc.select(&sel("a[rel='next'][href]")).next().is_some()
}

/// Error banner shown by IPS4 search (for example, search flood control).
pub fn search_error(html: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    doc.select(&sel(".ipsMessage_error")).next().map(text).filter(|t| !t.is_empty())
}

/// Parses LoversLab's `/search/` results (`ipsStreamItem`), falling back to category rows (`ipsDataItem`).
pub fn parse_search(html: &str) -> Vec<Card> {
    static ID: OnceLock<Regex> = OnceLock::new();
    static DOWNLOADS: OnceLock<Regex> = OnceLock::new();
    let id_re = re(&ID, r"/files/file/(\d+)");
    let dl_re = re(&DOWNLOADS, r"(?i)([\d,]+)\s+downloads?");

    let doc = Html::parse_document(html);
    let item_sel = sel("li.ipsStreamItem, [data-role='activityItem'], [data-role='streamItem']");
    let title_sel = sel(".ipsStreamItem_title a[href*='/files/file/'], h2 a[href*='/files/file/'], h4 a[href*='/files/file/']");
    let any_file_sel = sel("a[href*='/files/file/']");
    let author_sel = sel("a[href*='/profile/']");
    let time_sel = sel("time");
    let desc_sel = sel(".ipsStreamItem_snippet, [data-ipstruncate], .ipsStreamItem_content .ipsType_richText");
    let count_sel = sel(".ipsStreamItem_stats li, p.ipsType_normal, span, li");
    let img_sel = sel("img");
    let styled_sel = sel("[style*='background-image']");

    let mut seen = std::collections::HashSet::new();
    let mut cards: Vec<Card> = doc
        .select(&item_sel)
        .filter_map(|item| {
            let link = item
                .select(&title_sel)
                .find(|a| !text(*a).is_empty())
                .or_else(|| item.select(&any_file_sel).find(|a| !text(*a).is_empty()))?;
            let raw_href = attr(link, "href").split(['?', '#']).next().unwrap_or("");
            let url = full_url(raw_href);
            let title = text(link);
            let mod_id = id_re.captures(&url).map(|c| c[1].to_owned()).unwrap_or_else(|| title.clone());
            if !seen.insert(mod_id.clone()) {
                return None;
            }

            let author = item.select(&author_sel).find(|a| !text(*a).is_empty());
            let time = item.select(&time_sel).next();
            let updated_iso = time.map(|t| attr(t, "datetime")).unwrap_or("").to_owned();
            let desc = item.select(&desc_sel).next().map(text).unwrap_or_default();
            let downloads = item
                .select(&count_sel)
                .find_map(|el| dl_re.captures(&text(el)).map(|c| c[1].to_owned()))
                .unwrap_or_else(|| "0".to_owned());
            let imgs = item.select(&img_sel).filter(|el| !is_user_photo(*el));
            let styled = item.select(&styled_sel).filter(|el| !is_user_photo(*el));

            Some(Card {
                version: version_from(&title, &desc),
                author: author.map(text).filter(|a| !a.is_empty()).unwrap_or_else(|| "Unknown".to_owned()),
                updated: updated_display(&updated_iso, &time.map(text).unwrap_or_default()),
                thumbnail: full_url(&thumbnail(imgs, styled)),
                summary: shorten(&desc, 140),
                updated_iso,
                mod_id,
                title,
                downloads,
                url,
            })
        })
        .collect();
    if cards.is_empty() {
        cards = parse_category(html);
    }
    cards
}

/// Whether an element is (or sits inside) a member avatar (`ipsUserPhoto`).
fn is_user_photo(el: ElementRef) -> bool {
    let has_class = |e: ElementRef| attr(e, "class").to_lowercase().contains("ipsuserphoto");
    has_class(el) || el.ancestors().filter_map(ElementRef::wrap).any(has_class)
}

pub fn parse_category(html: &str) -> Vec<Card> {
    static ID: OnceLock<Regex> = OnceLock::new();
    static DOWNLOADS: OnceLock<Regex> = OnceLock::new();
    let id_re = re(&ID, r"/files/file/(\d+)-");
    let dl_re = re(&DOWNLOADS, r"(?i)([\d,]+)\s+downloads?");

    let doc = Html::parse_document(html);
    let item_sel = sel("li.ipsDataItem");
    let title_sel = sel("h4.ipsDataItem_title a[href*='/files/file/']");
    let author_sel = sel("p.ipsType_light a[href*='/profile/']");
    let any_author_sel = sel("a[href*='/profile/']");
    let time_sel = sel("time");
    let desc_sel = sel("[data-ipstruncate]");
    let count_sel = sel("p.ipsType_normal, span");
    let img_sel = sel("img");
    let styled_sel = sel("[style*='background-image']");

    doc.select(&item_sel)
        .filter_map(|item| {
            let link = item.select(&title_sel).next()?;
            let url = attr(link, "href").split('?').next().unwrap_or("").to_owned();
            let title = text(link);
            let mod_id = id_re.captures(&url).map(|c| c[1].to_owned()).unwrap_or_else(|| title.clone());

            let author = item.select(&author_sel).next().or_else(|| item.select(&any_author_sel).next());
            let time = item.select(&time_sel).next();
            let updated_iso = time.map(|t| attr(t, "datetime")).unwrap_or("").to_owned();
            let desc = item.select(&desc_sel).next().map(text).unwrap_or_default();
            let downloads = item
                .select(&count_sel)
                .find_map(|el| dl_re.captures(&text(el)).map(|c| c[1].to_owned()))
                .unwrap_or_else(|| "0".to_owned());

            Some(Card {
                version: version_from(&title, &desc),
                author: author.map(text).filter(|a| !a.is_empty()).unwrap_or_else(|| "Unknown".to_owned()),
                updated: updated_display(&updated_iso, &time.map(text).unwrap_or_default()),
                thumbnail: full_url(&thumbnail(item.select(&img_sel), item.select(&styled_sel))),
                summary: shorten(&desc, 140),
                updated_iso,
                mod_id,
                title,
                downloads,
                url,
            })
        })
        .collect()
}

/// The first picture that isn't a placeholder, and preferably not somebody's avatar.
fn thumbnail<'a>(images: impl Iterator<Item = ElementRef<'a>>, styled: impl Iterator<Item = ElementRef<'a>>) -> String {
    static URL: OnceLock<Regex> = OnceLock::new();
    let mut found = String::new();
    for img in images {
        let src = ["data-src", "src", "data-fullurl", "data-original"].iter().map(|a| attr(img, a)).find(|s| !s.is_empty());
        let Some(src) = src.filter(|s| !s.starts_with("data:") && !s.contains("spacer.png") && !s.contains("default_photo")) else {
            continue;
        };
        found = src.to_owned();
        if !src.to_lowercase().contains("avatar") {
            break;
        }
    }
    if found.is_empty() {
        let url = re(&URL, r#"url\(['"]?([^'")]+)['"]?\)"#);
        found = styled.map(|el| attr(el, "style")).find_map(|s| url.captures(s).map(|c| c[1].trim().to_owned())).unwrap_or_default();
    }
    found
}

fn shorten(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}

/// "2 hours ago (2026-12-24)"; the date is dropped if the ISO value is malformed or already shown.
fn updated_display(iso: &str, relative: &str) -> String {
    static DATE: OnceLock<Regex> = OnceLock::new();
    let rel = if relative.is_empty() { "Unknown" } else { relative };
    match re(&DATE, r"^(\d{4}-\d{2}-\d{2})(?:[T ]|$)").captures(iso.trim()) {
        Some(c) if !rel.contains(&c[1]) => format!("{rel} ({})", &c[1]),
        _ => rel.to_owned(),
    }
}

fn version_from(title: &str, desc: &str) -> String {
    static GAME: OnceLock<Regex> = OnceLock::new();
    static IN_TITLE: OnceLock<Regex> = OnceLock::new();
    static IN_DESC: OnceLock<Regex> = OnceLock::new();
    // A game version such as "CK3 1.18" is not the mod's version
    let game = re(&GAME, r"(?i)CK3\s+v?\d+\.\d+(?:\.\d+)*");
    let in_title = re(&IN_TITLE, r"\bv?(\d+\.\d+(?:\.\d+)*[a-zA-Z]?)\b");
    let in_desc =
        re(&IN_DESC, r"(?i)(?:version|ver\.?|new in|release|update)\s*[:=-]?\s*v?(\d+\.\d+(?:\.\d+)*[a-zA-Z]?)\b");
    let find = |pattern: &Regex, text: &str| {
        pattern.captures(&game.replace_all(text, "")).map(|c| c[1].to_owned())
    };
    find(in_title, title)
        .or_else(|| find(in_desc, desc))
        .unwrap_or_else(|| "Latest".to_owned())
}

/// Who is signed in, from any page of the site. `None` for a guest.
pub fn user(page: &str) -> Option<String> {
    Html::parse_document(page).select(&sel("#elUserLink")).next().map(text)
}

/// The game's category on LoversLab's list of all categories, for when its address has changed.
pub fn find_category(files_page: &str) -> Option<String> {
    let doc = Html::parse_document(files_page);
    doc.select(&sel("a[href*='/files/category/']")).find_map(|a| {
        let href = attr(a, "href");
        let (link, name) = (href.to_lowercase(), text(a).to_lowercase());
        let ours = ["crusader-kings-3", "crusader kings 3", "crusader-kings-iii", "crusader kings iii"]
            .iter()
            .any(|k| link.contains(k) || name.contains(k));
        ours.then(|| full_url(href.split('?').next().unwrap_or(href)))
    })
}
