//! The mods on Nexus Mods, Paradox Mods and ModDB, for the app's own lists and mod pages. Everything comes
//! from what the sites offer to programs: the API of Nexus Mods, the one behind Paradox Mods, and ModDB's
//! feed of new files. No web page of theirs is read, and no account is used. Downloads stay on the sites.

use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use scraper::Html;
use serde_json::{json, Value};

use crate::category::re;
use crate::description::{self, Block};
use crate::pyjson::text_or_empty;
use crate::sites::ModSite;
use crate::{bbcode, steam};

const PER_PAGE: u64 = 24;
const LARGEST_ANSWER: u64 = 30 * 1024 * 1024;

/// A mod in a site's list. On ModDB it is one file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub author: String,
    pub version: String,
    pub summary: String,
    pub game_version: String,
    /// In seconds since 1970, or 0.
    pub updated: i64,
    pub downloads: u64,
    pub size: u64,
    pub tags: Vec<String>,
    pub picture: String,
    pub thumbnail: String,
    /// Its page on the site.
    pub url: String,
    /// The number Nexus Mods has for the game.
    game: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub total: u64,
    pub items: Vec<Entry>,
    /// Whether there is another page after this one.
    pub more: bool,
}

/// A file on Nexus Mods. The other sites have one per entry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct File {
    pub name: String,
    pub about: String,
    /// Where the site offers it for download.
    pub url: String,
    /// The current file or files of the mod, not an extra or an older version.
    pub main: bool,
}

#[derive(Clone, Debug, Default)]
pub struct About {
    pub blocks: Vec<Block>,
    pub pictures: Vec<String>,
    pub files: Vec<File>,
    /// Other things it needs, by name.
    pub needs: Vec<String>,
}

/// The orders a site's list can have, as shown.
pub fn sorts(site: &ModSite) -> &'static [&'static str] {
    match site.id {
        "nexus" => &["Most Downloaded", "Recently Updated", "Newest", "Most Endorsed"],
        "paradox_mods" => &["Popular Now", "Most Subscribed", "Recently Updated", "Newest"],
        _ => &[],
    }
}

/// Where a search has to be done on the site's own page, because it offers none to programs.
pub fn search_page(site: &ModSite, game: &str, query: &str) -> Option<String> {
    let name = site.game_name(game).filter(|_| site.id == "moddb")?;
    let query: String = url::form_urlencoded::byte_serialize(query.trim().as_bytes()).collect();
    Some(format!("https://www.moddb.com/games/{name}/downloads?filter=t&kw={query}"))
}

/// The page where the download of an entry's only file starts.
pub fn download_page(site: &ModSite, entry: &Entry) -> String {
    match site.id {
        // What its Download Now button opens
        "moddb" if !entry.id.is_empty() => format!("https://www.moddb.com/downloads/start/{}", entry.id),
        _ => entry.url.clone(),
    }
}

// ---------------------------------------------------------------- asking

/// Points at made-up sites on this PC in tests.
#[cfg(any(test, feature = "headless"))]
fn server(site: &ModSite, real: &str) -> String {
    match std::env::var("ANTINOMY_TRIAL_LISTS") {
        Ok(test) => format!("{test}/{}", site.id),
        Err(_) => real.to_owned(),
    }
}

#[cfg(not(any(test, feature = "headless")))]
fn server(_site: &ModSite, real: &str) -> String {
    real.to_owned()
}

/// Gets an answer, sending `body` if there is one.
fn ask(site: &ModSite, address: &str, body: Option<Value>) -> Result<String, String> {
    let agent = steam::agent(Duration::from_secs(20));
    let answer = match body {
        // Nexus Mods asks programs to say which one they are
        Some(body) => agent
            .post(address)
            .header("Content-Type", "application/json")
            .header("Application-Name", "Antinomy Mod Manager")
            .header("Application-Version", env!("CARGO_PKG_VERSION"))
            .send(body.to_string()),
        None => agent.get(address).call(),
    };
    let mut answer = answer.map_err(|_| format!("{} could not be reached. Check your internet connection and try again.", site.name))?;
    match answer.status().as_u16() {
        200 => {
            let bytes = answer.body_mut().with_config().limit(LARGEST_ANSWER).read_to_vec();
            Ok(String::from_utf8_lossy(&bytes.map_err(|_| format!("{} stopped answering. Try again.", site.name))?).into_owned())
        }
        429 => Err(format!("{} is answering too many requests right now. Wait a few minutes, then try again.", site.name)),
        code => Err(format!("{} answered with an error (HTTP {code}). Try again later, or use its website.", site.name)),
    }
}

fn unreadable(site: &ModSite) -> String {
    format!("The answer from {} could not be read. The site may have changed; its website still works.", site.name)
}

fn ask_json(site: &ModSite, address: &str, body: Option<Value>) -> Result<Value, String> {
    serde_json::from_str(&ask(site, address, body)?).map_err(|_| unreadable(site))
}

/// One page of a site's mods for a game, counted from 0. `sort` is an index into `sorts`.
pub fn browse(site: &'static ModSite, game: &str, page: u64, sort: usize, search: &str) -> Result<Listing, String> {
    let name = site.game_name(game).ok_or_else(|| format!("{} has no mods for this game.", site.name))?;
    let search = search.trim();
    match site.id {
        "nexus" => {
            let answer = ask_json(site, &nexus(site), Some(nexus_query(name, page, sort, search)))?;
            parse_nexus(&answer, name, page).ok_or_else(|| unreadable(site))
        }
        "paradox_mods" => {
            let answer = ask_json(site, &format!("{}/mods?metadata=yes", paradox(site)), Some(paradox_query(name, page, sort, search)))?;
            parse_paradox(&answer, page).ok_or_else(|| unreadable(site))
        }
        _ => {
            let address = format!("{}/games/{name}/downloads/feed/rss.xml", server(site, "https://rss.moddb.com"));
            parse_moddb(&ask(site, &address, None)?).ok_or_else(|| unreadable(site))
        }
    }
}

/// What a mod's page shows besides what the list already said.
pub fn about(site: &'static ModSite, entry: &Entry) -> Result<About, String> {
    match site.id {
        "nexus" => {
            let query = "query($mod:ID!,$game:ID!){mod(modId:$mod,gameId:$game){description \
                         modRequirements{nexusRequirements{nodes{modName}}}} \
                         modFiles(modId:$mod,gameId:$game){fileId name version category sizeInBytes date description}}";
            let body = json!({ "query": query, "variables": { "mod": entry.id, "game": entry.game } });
            parse_nexus_mod(&ask_json(site, &nexus(site), Some(body))?, entry).ok_or_else(|| unreadable(site))
        }
        "paradox_mods" => {
            let address = format!("{}/mods?modId={}&os=Any", paradox(site), entry.id);
            parse_paradox_mod(&ask_json(site, &address, None)?).ok_or_else(|| unreadable(site))
        }
        // The feed has no more than its short text
        _ => Ok(About {
            blocks: description::blocks(Html::parse_fragment(&escape(&entry.summary)).root_element()),
            pictures: Some(entry.picture.clone()).into_iter().filter(|p| !p.is_empty()).collect(),
            ..About::default()
        }),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\n', "<br>")
}

fn number(v: &Value) -> u64 {
    v.as_u64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(0)
}

/// On one line, as titles and names are shown.
fn line(v: &Value) -> String {
    text_or_empty(v).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn web(address: String) -> String {
    #[cfg(any(test, feature = "headless"))]
    if std::env::var("ANTINOMY_TRIAL_LISTS").is_ok() {
        return address;
    }
    if address.starts_with("https://") { address } else { String::new() }
}

// ---------------------------------------------------------------- Nexus Mods

fn nexus(site: &ModSite) -> String {
    format!("{}/v2/graphql", server(site, "https://api.nexusmods.com"))
}

fn nexus_query(game: &str, page: u64, sort: usize, search: &str) -> Value {
    let query = "query($filter:ModsFilter,$sort:[ModsSort!],$offset:Int,$count:Int){\
                 mods(filter:$filter,sort:$sort,offset:$offset,count:$count){totalCount nodes{\
                 modId gameId name summary version author downloads updatedAt fileSize pictureUrl thumbnailUrl \
                 adultContent modCategory{name}}}}";
    let is = |value: Value| json!([{ "value": value, "op": "EQUALS" }]);
    // Nexus only shows adult mods to people whose age it has checked, which it can't do here
    let mut filter = json!({ "gameDomainName": is(json!(game)), "adultContent": is(json!(false)) });
    if !search.is_empty() {
        let has = json!([{ "value": search, "op": "WILDCARD" }]);
        filter["filter"] = json!([{ "op": "OR", "name": has, "author": has }]);
    }
    let sort = ["downloads", "updatedAt", "createdAt", "endorsements"][sort.min(3)];
    let sort = json!([{ sort: { "direction": "DESC" } }]);
    json!({ "query": query, "variables": { "filter": filter, "sort": sort, "offset": page * PER_PAGE, "count": PER_PAGE } })
}

pub fn parse_nexus(answer: &Value, game: &str, page: u64) -> Option<Listing> {
    let list = &answer["data"]["mods"];
    let nodes = list["nodes"].as_array()?;
    let items = nodes.iter().filter(|m| m["adultContent"] != true).map(|m| {
        let id = text_or_empty(&m["modId"]);
        Entry {
            title: line(&m["name"]),
            author: line(&m["author"]),
            version: line(&m["version"]),
            summary: text_or_empty(&m["summary"]),
            game_version: String::new(),
            updated: seconds(&text_or_empty(&m["updatedAt"])),
            downloads: number(&m["downloads"]),
            // In kB
            size: number(&m["fileSize"]) * 1024,
            tags: Some(line(&m["modCategory"]["name"])).into_iter().filter(|t| !t.is_empty()).collect(),
            picture: web(text_or_empty(&m["pictureUrl"])),
            thumbnail: web(text_or_empty(&m["thumbnailUrl"])),
            url: format!("https://www.nexusmods.com/{game}/mods/{id}"),
            game: text_or_empty(&m["gameId"]),
            id,
        }
    });
    let total = number(&list["totalCount"]);
    Some(Listing { total, items: items.filter(is_whole).collect(), more: !nodes.is_empty() && (page + 1) * PER_PAGE < total })
}

fn is_whole(entry: &Entry) -> bool {
    !entry.title.is_empty() && !entry.id.is_empty() && entry.id.chars().all(|c| c.is_ascii_digit())
}

pub fn parse_nexus_mod(answer: &Value, entry: &Entry) -> Option<About> {
    let data = &answer["data"];
    let about = data["mod"].as_object()?;
    // Its descriptions have both kinds of line breaks, one after the other
    static BREAK: OnceLock<Regex> = OnceLock::new();
    let with_breaks = |text: &str, to: &str| re(&BREAK, r"(?i)<br\s*/?>(\r?\n)?").replace_all(text, to).into_owned();
    let text = with_breaks(&text_or_empty(&about["description"]), "\n");
    // These only set how the text looks, which the app decides itself
    static LOOKS: OnceLock<Regex> = OnceLock::new();
    static VIDEO: OnceLock<Regex> = OnceLock::new();
    let text = re(&LOOKS, r"(?i)\[/?(?:size|color|font|center|left|right|justify|indent)(?:=[^\]]*)?\]").replace_all(&text, "");
    let text = re(&VIDEO, r"(?i)\[youtube\]([\w-]+)\[/youtube\]").replace_all(&text, "[previewyoutube=$1][/previewyoutube]");
    let blocks = bbcode::blocks(&unescape(&text.replace("[line]", "[hr][/hr]")));
    let mut pictures = vec![entry.picture.clone()];
    pictures.extend(description::pictures(&blocks));

    let rank = |f: &Value| ["MAIN", "UPDATE", "OPTIONAL", "MISCELLANEOUS", "OLD_VERSION"].iter().position(|c| f["category"] == *c);
    // The rest was archived or removed, and can't be downloaded
    let mut files: Vec<(usize, &Value)> = data["modFiles"].as_array()?.iter().filter_map(|f| Some((rank(f)?, f))).collect();
    files.sort_by_key(|(rank, f)| (*rank, std::cmp::Reverse(number(&f["date"]))));
    let files = files.into_iter().map(|(rank, f)| {
        let kind = ["", "Update", "Optional", "Extra", "Old version"][rank];
        let version = Some(line(&f["version"])).filter(|v| !v.is_empty()).map(|v| format!("Version {v}")).unwrap_or_default();
        let facts = [kind.to_owned(), version, size_text(number(&f["sizeInBytes"])), steam::date(number(&f["date"]) as i64), unescape(&with_breaks(&line(&f["description"]), " "))];
        File {
            name: line(&f["name"]),
            about: facts.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("  •  "),
            url: format!("{}?tab=files&file_id={}", entry.url, number(&f["fileId"])),
            main: rank == 0,
        }
    });
    let needs = about["modRequirements"]["nexusRequirements"]["nodes"].as_array().into_iter().flatten();
    Some(About { files: files.collect(), needs: needs.map(|n| line(&n["modName"])).filter(|n| !n.is_empty()).collect(), pictures: unique(pictures), blocks })
}

fn unique(pictures: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in pictures.into_iter().filter(|p| !p.is_empty()) {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// "450.5 MB", or nothing if it isn't known.
pub fn size_text(bytes: u64) -> String {
    match bytes as f64 {
        0.0 => String::new(),
        b if b < 1_048_576.0 => format!("{:.0} KB", (b / 1024.0).ceil()),
        b if b < 1_073_741_824.0 => format!("{:.1} MB", b / 1_048_576.0),
        b => format!("{:.2} GB", b / 1_073_741_824.0),
    }
}

// ---------------------------------------------------------------- Paradox Mods

fn paradox(site: &ModSite) -> String {
    server(site, "https://api.paradox-interactive.com")
}

fn paradox_query(game: &str, page: u64, sort: usize, search: &str) -> Value {
    let mut query = json!({ "gameName": game, "page": page, "pageSize": PER_PAGE, "orderBy": "desc" });
    query["sortBy"] = json!(["best", "popularity", "updated", "created"][sort.min(3)]);
    if sort == 0 && search.is_empty() {
        // The last three months, as on the site
        query["time"] = json!("P3M");
    }
    if !search.is_empty() {
        query["searchQuery"] = json!(search);
    }
    query
}

pub fn parse_paradox(answer: &Value, page: u64) -> Option<Listing> {
    let mods = answer["mods"].as_array()?;
    let items = mods.iter().filter(|m| m["isDSABanned"] != true).map(|m| {
        let id = text_or_empty(&m["modId"]);
        let picture = web(text_or_empty(&m["displayImagePath"]));
        Entry {
            title: line(&m["displayName"]),
            author: line(&m["author"]),
            version: line(&m["userModVersion"]),
            summary: text_or_empty(&m["shortDescription"]),
            game_version: line(&m["requiredVersion"]),
            updated: seconds(&text_or_empty(&m["updated"])),
            downloads: number(&m["installedCount"]),
            size: number(&m["metadata"]["size_in_memory"]),
            tags: m["tags"].as_array().into_iter().flatten().map(line).filter(|t| !t.is_empty()).collect(),
            // The size its own list asks for
            thumbnail: if picture.is_empty() || picture.contains('?') { picture.clone() } else { format!("{picture}?class=modsui_browse_thumbnail") },
            picture,
            url: format!("https://mods.paradoxplaza.com/mods/{id}/Any"),
            game: String::new(),
            id,
        }
    });
    let total = number(&answer["totalCount"]);
    Some(Listing { total, items: items.filter(is_whole).collect(), more: !mods.is_empty() && (page + 1) * PER_PAGE < total })
}

pub fn parse_paradox_mod(answer: &Value) -> Option<About> {
    let m = answer["modDetail"].as_object()?;
    let long = text_or_empty(&m["longDescription"]);
    let html = if long.trim().is_empty() { escape(&text_or_empty(&m["shortDescription"])) } else { long };
    let blocks = description::blocks(Html::parse_fragment(&html).root_element());
    let mut pictures = vec![web(text_or_empty(&m["displayImagePath"]))];
    pictures.extend(m["screenshots"].as_array().into_iter().flatten().map(|s| web(text_or_empty(&s["image"]))));
    pictures.extend(description::pictures(&blocks));
    let needs = m["requirements"].as_array().into_iter().flatten().map(|r| {
        Some(line(&r["displayName"])).filter(|n| !n.is_empty()).unwrap_or_else(|| line(&r["name"]))
    });
    Some(About { needs: needs.filter(|n| !n.is_empty()).collect(), pictures: unique(pictures), blocks, files: Vec::new() })
}

// ---------------------------------------------------------------- ModDB

pub fn parse_moddb(feed: &str) -> Option<Listing> {
    static ITEM: OnceLock<Regex> = OnceLock::new();
    static CONTENT: OnceLock<Regex> = OnceLock::new();
    static THUMB: OnceLock<Regex> = OnceLock::new();
    static TAG: OnceLock<Regex> = OnceLock::new();
    if !feed.contains("<rss") {
        return None;
    }
    let items = re(&ITEM, r"(?s)<item>(.*?)</item>").captures_iter(feed).map(|item| {
        let item = item.get(1).map_or("", |m| m.as_str());
        let value = |name: &str| {
            let (_, rest) = item.split_once(&format!("<{name}")).unwrap_or_default();
            let (_, rest) = rest.split_once('>').unwrap_or_default();
            let text = rest.split(&format!("</{name}>")).next().unwrap_or("").trim();
            text.strip_prefix("<![CDATA[").and_then(|t| t.strip_suffix("]]>")).unwrap_or(text).to_owned()
        };
        let address = |found: Option<regex::Captures>| web(found.map(|c| unescape(&c[1])).unwrap_or_default());
        let summary = re(&TAG, r"<[^>]*>").replace_all(&value("description"), "").into_owned();
        let picture = address(re(&CONTENT, r#"<media:content[^>]*\surl="([^"]+)""#).captures(item));
        Entry {
            id: value("guid").trim_start_matches(|c: char| !c.is_ascii_digit()).to_owned(),
            title: unescape(&value("title")).split_whitespace().collect::<Vec<_>>().join(" "),
            summary: unescape(&summary).trim().to_owned(),
            updated: feed_seconds(&value("pubDate")),
            thumbnail: Some(address(re(&THUMB, r#"<media:thumbnail[^>]*\surl="([^"]+)""#).captures(item))).filter(|t| !t.is_empty()).unwrap_or_else(|| picture.clone()),
            picture,
            url: unescape(&value("link")),
            ..Entry::default()
        }
    });
    let items: Vec<Entry> = items.filter(is_whole).filter(|e| e.url.starts_with("https://www.moddb.com/")).collect();
    Some(Listing { total: items.len() as u64, items, more: false })
}

/// The characters behind `&amp;`, `&#45;` and so on.
fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let text = text.replace('<', "&lt;");
    Html::parse_fragment(&text).root_element().text().collect()
}

// ---------------------------------------------------------------- dates

fn days(year: i64, month: i64, day: i64) -> i64 {
    // Counted from March, so leap days come last
    let (year, month) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + (153 * month + 2) / 5 + day - 1 - 719_468
}

/// "2026-12-28T02:02:27Z" in seconds since 1970, or 0.
fn seconds(date: &str) -> i64 {
    let n: Vec<i64> = date.split(|c: char| !c.is_ascii_digit()).map_while(|p| p.parse().ok()).collect();
    match n[..] {
        [year, month @ 1..=12, day @ 1..=31, hour, minute, second, ..] => days(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second,
        _ => 0,
    }
}

/// "Tue, 22 Dec 2026 06:23:24 +0000", to the day.
fn feed_seconds(date: &str) -> i64 {
    let parts: Vec<&str> = date.split_whitespace().collect();
    let [_, day, month, year, ..] = parts[..] else { return 0 };
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|m| *m == month);
    match (year.parse(), month, day.parse()) {
        (Ok(year), Some(month), Ok(day)) => days(year, month as i64 + 1, day) * 86_400,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sites::site;

    #[test]
    fn dates_are_read() {
        assert_eq!(seconds("1970-01-02T00:00:01Z"), 86_401);
        assert_eq!(steam::date(seconds("2024-02-29T23:59:59.000Z")), "29 Feb 2024");
        assert_eq!(steam::date(feed_seconds("Tue, 22 Dec 2026 06:23:24 +0000")), "22 Dec 2026");
        assert_eq!((seconds("soon"), feed_seconds("")), (0, 0));
    }

    #[test]
    fn a_search_is_sent_with_the_right_order() {
        let q = nexus_query("crusaderkings3", 2, 1, "dyn\"asty");
        assert_eq!((&q["variables"]["offset"], &q["variables"]["sort"][0]["updatedAt"]["direction"]), (&json!(48), &json!("DESC")));
        assert_eq!(q["variables"]["filter"]["filter"][0]["name"][0]["value"], "dyn\"asty");
        assert_eq!(q["variables"]["filter"]["adultContent"][0]["value"], false);
        assert_eq!(paradox_query("ck3", 0, 0, "")["time"], "P3M");
        assert_eq!(paradox_query("ck3", 0, 0, "a")["time"], Value::Null);
        assert_eq!(search_page(site("moddb").unwrap(), "ck3", " a&b ").unwrap(), "https://www.moddb.com/games/crusader-kings-3/downloads?filter=t&kw=a%26b");
        assert!(search_page(site("nexus").unwrap(), "ck3", "a").is_none());
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!([0, 1, 383_438, 9_722_390, 5_090_027_497].map(size_text), ["", "1 KB", "375 KB", "9.3 MB", "4.74 GB"]);
    }
}
