//! Steam's website: browsing the Workshop. These are ordinary requests under the app's own
//! name. Subscribing is left to Steam itself, because its terms don't allow programs to act for an account.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use scraper::Html;
use serde_json::Value;

use crate::category::{re, sel};
use crate::pyjson::{text_or_empty, with_suffix};

const AGENT: &str = concat!("AntinomyModManager/", env!("CARGO_PKG_VERSION"));
const UNREACHABLE: &str = "Steam could not be reached. Check your internet connection and try again.";
const LARGEST_ANSWER: u64 = 30 * 1024 * 1024;

/// Points at a made-up Steam on this PC in tests.
#[cfg(any(test, feature = "headless"))]
fn site(test_path: &str, real: &str) -> String {
    match std::env::var("ANTINOMY_TRIAL_STEAM") {
        Ok(test) => format!("{test}/{test_path}"),
        Err(_) => real.to_owned(),
    }
}

#[cfg(not(any(test, feature = "headless")))]
fn site(_test_path: &str, real: &str) -> String {
    real.to_owned()
}

pub fn community() -> String {
    site("community", "https://steamcommunity.com")
}

pub fn steamcmd_address() -> String {
    site("steamcmd.zip", "https://steamcdn-a.akamaihd.net/client/installer/steamcmd.zip")
}

pub fn item_page(id: &str) -> String {
    format!("{}/sharedfiles/filedetails/?id={id}", community())
}

/// The item's page in the Steam program, where people subscribe and unsubscribe.
pub fn client_page(id: &str) -> Option<String> {
    let is_id = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
    is_id.then(|| format!("steam://url/CommunityFilePage/{id}"))
}

/// Trusts what Windows trusts. The list that comes with `ureq` lacks some sites' certificates.
pub(crate) fn tls() -> ureq::tls::TlsConfig {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build()
}

pub fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(tls())
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .user_agent(AGENT)
        .build()
        .into()
}

fn read(mut answer: ureq::http::Response<ureq::Body>) -> Result<String, String> {
    let bytes = answer.body_mut().with_config().limit(LARGEST_ANSWER).read_to_vec().map_err(|_| UNREACHABLE.to_owned())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn get(address: &str, timeout: u64) -> Result<String, String> {
    let answer = agent(Duration::from_secs(timeout)).get(address).call().map_err(|_| UNREACHABLE.to_owned())?;
    match answer.status().as_u16() {
        200 => read(answer),
        429 => Err("Steam is answering too many requests right now. Wait a few minutes, then try again.".to_owned()),
        code => Err(format!("Steam answered with an error (HTTP {code}). Try again later.")),
    }
}

/// Saves a picture from the web.
pub fn save_picture(address: &str, file: &Path) -> Result<(), String> {
    let mut answer = agent(Duration::from_secs(30)).get(address).call().map_err(|e| e.to_string())?;
    if answer.status() != 200 {
        return Err(format!("HTTP {}", answer.status()));
    }
    let bytes = answer.body_mut().with_config().limit(LARGEST_ANSWER).read_to_vec().map_err(|e| e.to_string())?;
    let part = with_suffix(file, ".part");
    fs::write(&part, bytes).and_then(|()| fs::rename(&part, file)).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- browsing

/// A Workshop item in Steam's list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub id: String,
    pub title: String,
    pub preview: String,
    /// The maker's account number, and their name if the page has it.
    pub creator: String,
    pub author: String,
    pub subscriptions: u64,
    pub views: u64,
    pub about: String,
    pub updated: i64,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub total: u64,
    pub pages: u64,
    pub items: Vec<Found>,
}

/// One page of the Workshop's list. `sort` is Steam's name for the order, such as `trend`.
pub fn browse(app_id: &str, page: u64, sort: &str, search: &str) -> Result<Page, String> {
    browse_at(&community(), app_id, page, sort, search)
}

#[doc(hidden)]
pub fn browse_at(base: &str, app_id: &str, page: u64, sort: &str, search: &str) -> Result<Page, String> {
    let page = page.to_string();
    let query = [("appid", app_id), ("section", "readytouseitems"), ("browsesort", sort), ("p", &page)];
    let mut address = url::form_urlencoded::Serializer::new(String::new());
    address.extend_pairs(query);
    if !search.trim().is_empty() {
        address.append_pair("searchtext", search.trim());
    }
    let html = get(&format!("{base}/workshop/browse/?{}", address.finish()), 20)?;
    parse_browse(&html).ok_or_else(|| "Steam's page could not be read. Steam may have changed it.".to_owned())
}

/// Steam puts the data its page is drawn from into a script.
pub fn parse_browse(html: &str) -> Option<Page> {
    let page = Html::parse_document(html);
    let data = page.select(&sel("script")).find_map(|script| {
        let text: String = script.text().collect();
        if !text.contains("workshop_browse") || !text.contains("renderContext") {
            return None;
        }
        let context: Value = serde_json::from_str(&text).ok()?;
        serde_json::from_str::<Value>(context["renderContext"]["queryData"].as_str()?).ok()
    })?;
    let queries = data["queries"].as_array()?;
    let answers = |key: &'static str| queries.iter().filter(move |q| q["queryKey"][0] == key).map(|q| &q["state"]["data"]);
    let names: HashMap<&str, &str> = answers("PlayerLinkDetails")
        .filter_map(|d| Some((d["public_data"]["steamid"].as_str()?, d["public_data"]["persona_name"].as_str()?)))
        .collect();
    let list = answers("workshop_browse").find(|d| d.is_object())?;
    let items = list["results"].as_array().into_iter().flatten().map(|r| {
        let text = |key: &str| text_or_empty(&r[key]);
        let id = text("publishedfileid");
        let title = Some(text("title")).filter(|t| !t.is_empty()).unwrap_or_else(|| format!("Workshop Mod {id}"));
        let creator = text("creator");
        Found {
            title,
            preview: text("preview_url"),
            author: names.get(creator.as_str()).copied().unwrap_or("").to_owned(),
            creator,
            subscriptions: number(&r["subscriptions"]),
            views: number(&r["views"]),
            about: text("short_description"),
            updated: number(&r["time_updated"]) as i64,
            tags: tags(&r["tags"]),
            id,
        }
    });
    Some(Page { total: number(&list["total_count"]), pages: number(&list["total_pages"]), items: items.filter(|i| !i.id.is_empty()).collect() })
}

/// Steam writes some numbers as text.
fn number(v: &Value) -> u64 {
    v.as_u64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(0)
}

fn tags(v: &Value) -> Vec<String> {
    let name = |t: &Value| Some(text_or_empty(&t["display_name"])).filter(|n| !n.is_empty()).unwrap_or_else(|| text_or_empty(&t["tag"]));
    v.as_array().into_iter().flatten().map(name).filter(|n| !n.is_empty()).collect()
}

/// What Steam tells anyone about one Workshop item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub title: String,
    pub description: String,
    pub preview: String,
    pub app_id: String,
    pub size: u64,
    pub created: i64,
    pub updated: i64,
    pub subscriptions: u64,
    pub tags: Vec<String>,
}

/// `None` if Steam has no such item, or only shows it to some people.
pub fn details(id: &str) -> Result<Option<Details>, String> {
    details_at(&site("api", "https://api.steampowered.com"), id)
}

#[doc(hidden)]
pub fn details_at(base: &str, id: &str) -> Result<Option<Details>, String> {
    let address = format!("{base}/ISteamRemoteStorage/GetPublishedFileDetails/v1/");
    let answer = agent(Duration::from_secs(12)).post(address).send_form([("itemcount", "1"), ("publishedfileids[0]", id)]);
    let answer = answer.map_err(|_| UNREACHABLE.to_owned())?;
    if answer.status() != 200 {
        return Err(format!("Steam answered with an error (HTTP {}). Try again later.", answer.status().as_u16()));
    }
    let answer: Value = serde_json::from_str(&read(answer)?).map_err(|_| "Steam's answer could not be read.".to_owned())?;
    Ok(parse_details(&answer["response"]["publishedfiledetails"][0]))
}

fn parse_details(d: &Value) -> Option<Details> {
    (d["result"] == 1).then(|| Details {
        title: text_or_empty(&d["title"]),
        description: text_or_empty(&d["description"]),
        preview: text_or_empty(&d["preview_url"]),
        app_id: text_or_empty(&d["consumer_app_id"]),
        size: number(&d["file_size"]),
        created: number(&d["time_created"]) as i64,
        updated: number(&d["time_updated"]) as i64,
        subscriptions: number(&d["subscriptions"]),
        tags: tags(&d["tags"]),
    })
}

/// A smaller version of a preview, which can be several MB. Only Steam's own picture server makes them.
pub fn small_preview(address: &str) -> String {
    if address.starts_with("https://images.steamusercontent.com/ugc/") && !address.contains('?') {
        format!("{address}?imw=512&imh=512&ima=fit&impolicy=Letterbox&letterbox=false")
    } else {
        address.to_owned()
    }
}

/// The item's number in an address or in plain text.
pub fn id_in(text: &str) -> Option<String> {
    static ADDRESS: OnceLock<Regex> = OnceLock::new();
    static NUMBER: OnceLock<Regex> = OnceLock::new();
    let text = text.trim();
    let found = re(&ADDRESS, r"(?i)[?&]id=(\d{6,12})").captures(text).or_else(|| re(&NUMBER, r"\b(\d{6,12})\b").captures(text));
    found.map(|c| c[1].to_owned())
}

/// "27 Dec 2026", or nothing for no date.
pub fn date(seconds: i64) -> String {
    if seconds <= 0 {
        return String::new();
    }
    // Days since 1 March of year 0, so leap days come last
    let days = seconds.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let name = ["Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec", "Jan", "Feb"][month as usize];
    format!("{} {name} {}", day - (153 * month + 2) / 5 + 1, year + era * 400 + i64::from(month >= 10))
}

/// "12.3k"
pub fn short_count(n: u64) -> String {
    match n {
        1_000_000.. => format!("{:.1}M", n as f64 / 1e6),
        1000.. => format!("{:.1}k", n as f64 / 1000.0),
        _ => n.to_string(),
    }
}

/// Where SteamCMD is, or will be.
pub fn steamcmd_folder(app_data: &Path) -> PathBuf {
    app_data.join("tools").join("steamcmd")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_numbers_reach_the_steam_program() {
        assert_eq!(client_page("3000000001").as_deref(), Some("steam://url/CommunityFilePage/3000000001"));
        for bad in ["", "1/../x", "12 -shutdown", "٣"] {
            assert_eq!(client_page(bad), None, "{bad}");
        }
    }

    #[test]
    fn dates_are_right() {
        for (seconds, expected) in [(1, "1 Jan 1970"), (951_782_400, "29 Feb 2000"), (1_798_329_600, "27 Dec 2026"), (1_709_251_199, "29 Feb 2024"), (0, "")] {
            assert_eq!(date(seconds), expected);
        }
    }

    #[test]
    fn ids_are_found_in_addresses_and_text() {
        assert_eq!(id_in(" https://steamcommunity.com/sharedfiles/filedetails/?id=2216794541&searchtext=1234567 ").as_deref(), Some("2216794541"));
        assert_eq!(id_in("2216794541").as_deref(), Some("2216794541"));
        assert_eq!(id_in("https://steamcommunity.com/app/123"), None);
        assert_eq!(id_in("1234567890123"), None);
    }
}
