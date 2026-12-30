//! Mod websites with a tab in the app. Their mods are listed by the app itself (`listing.rs`); signing in and
//! downloading happens on the site's own pages, and the app installs what arrives.

use serde_json::{json, Map, Value};

#[derive(Debug, PartialEq, Eq)]
pub struct ModSite {
    pub id: &'static str,
    pub name: &'static str,
    /// What to know when downloading on its website.
    pub about: &'static str,
    /// What is left to do on the page where the app starts a download.
    pub to_download: &'static str,
    /// Each mod there is one file, so a newer one takes the place of the one before.
    pub one_file: bool,
    /// Its list of mods for each game it has, by game id.
    pages: &'static [(&'static str, &'static str)],
}

/// The Steam Workshop's tab, which is switched on and off like these sites.
pub const WORKSHOP: &str = "steam_workshop";

pub static SITES: [ModSite; 3] = [
    ModSite {
        id: "paradox_mods",
        name: "Paradox Mods",
        about: "Open a mod and press Download. You may need to log in.",
        to_download: "Log in if it asks you to. The download then starts by itself.",
        one_file: true,
        pages: &[
            ("ck3", "https://mods.paradoxplaza.com/games/ck3"),
            ("vic3", "https://mods.paradoxplaza.com/games/victoria3"),
            ("hoi4", "https://mods.paradoxplaza.com/games/hoi4"),
            ("eu4", "https://mods.paradoxplaza.com/games/eu4"),
        ],
    },
    ModSite {
        id: "nexus",
        name: "Nexus Mods",
        about: "On a mod's Files tab, choose Manual download. Needs a free account.",
        to_download: "Log in if it asks you to, then press Slow download. The app does the rest.",
        one_file: false,
        pages: &[
            ("ck3", "https://www.nexusmods.com/games/crusaderkings3/mods"),
            ("eu5", "https://www.nexusmods.com/games/europauniversalisv/mods"),
            ("vic3", "https://www.nexusmods.com/games/victoria3/mods"),
            ("hoi4", "https://www.nexusmods.com/games/heartsofironiv/mods"),
            ("eu4", "https://www.nexusmods.com/games/europauniversalisiv/mods"),
        ],
    },
    ModSite {
        id: "moddb",
        name: "ModDB",
        about: "On a mod's Files page, press Download now.",
        to_download: "The download starts by itself in a few seconds.",
        one_file: false,
        pages: &[
            ("ck3", "https://www.moddb.com/games/crusader-kings-3/mods"),
            ("eu5", "https://www.moddb.com/games/europa-universalis-v/mods"),
            ("vic3", "https://www.moddb.com/games/victoria-3/mods"),
            ("hoi4", "https://www.moddb.com/games/hearts-of-iron-iv/mods"),
            ("eu4", "https://www.moddb.com/games/europa-universalis-iv/mods"),
        ],
    },
];

/// The site with this id.
pub fn site(id: &str) -> Option<&'static ModSite> {
    SITES.iter().find(|s| s.id == id)
}

impl ModSite {
    /// Where its mods for a game are, if it has any.
    pub fn page(&self, game: &str) -> Option<&'static str> {
        self.pages.iter().find(|(id, _)| *id == game).map(|(_, page)| *page)
    }

    /// What the site calls a game in its addresses.
    pub fn game_name(&self, game: &str) -> Option<&'static str> {
        self.page(game)?.split("/games/").nth(1)?.split('/').next()
    }

    /// The number of the mod, or on ModDB of the file, that an address there belongs to.
    pub fn mod_id(&self, address: &str) -> Option<String> {
        let address = url::Url::parse(address).ok()?;
        let mut parts = address.path_segments()?;
        parts.find(|p| *p == if self.id == "moddb" { "start" } else { "mods" })?;
        parts.next().filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit())).map(str::to_owned)
    }

    /// Presses the site's own Download button once its page for a mod is ready. Only where nothing else has
    /// to be read or waited for first: Nexus Mods lets people choose, and ModDB starts by itself.
    pub fn press_download(&self, id: &str) -> Option<String> {
        (self.id == "paradox_mods").then(|| format!("{PRESS_JS}({})", json!(id)))
    }

    /// What to write in the folders of mods downloaded there.
    pub fn signature(&self, game: &str, page: &str) -> Map<String, Value> {
        Map::from_iter([("source", self.id), ("game", game), ("url", page)].map(|(k, v)| (k.to_owned(), json!(v))))
    }
}

/// Its page is drawn by scripts, so the button does nothing until they have taken it over.
const PRESS_JS: &str = r##"(id => {
    if (window.appPresses) return;
    window.appPresses = true;
    let tries = 0, seen = 0;
    const timer = setInterval(() => {
        if (++tries > 120) return clearInterval(timer);
        if (location.pathname.split("/")[2] !== id) return;
        const button = document.querySelector('[class*="Actions-styles__downloadIcon"]')?.closest("button");
        if (!button || button.disabled || !Object.keys(button).some(k => k.startsWith("__react"))) return;
        // It takes a moment longer until the page knows who is signed in
        if (++seen < 4) return;
        clearInterval(timer);
        button.click();
    }, 500);
})"##;

/// Whether a file could be an archive with a mod. Programs and documents are never downloaded.
pub fn is_archive(name: &str) -> bool {
    let name = name.to_lowercase();
    [".zip", ".7z", ".rar"].iter().any(|end| name.ends_with(end))
}

/// Whether two addresses belong to the same website, so `cdn.example.com` counts as `www.example.com`.
pub fn same_site(a: &str, b: &str) -> bool {
    fn main_name(address: &str) -> Option<String> {
        let host = url::Url::parse(address).ok()?.host_str()?.to_lowercase();
        if host.parse::<std::net::IpAddr>().is_ok() {
            return Some(host);
        }
        let parts: Vec<&str> = host.split('.').collect();
        Some(parts[parts.len().saturating_sub(2)..].join("."))
    }
    main_name(a).is_some_and(|name| main_name(b) == Some(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::GAMES;

    #[test]
    fn every_page_belongs_to_a_known_game_and_is_secure() {
        for s in &SITES {
            assert!(std::ptr::eq(site(s.id).unwrap(), s), "{} is listed twice", s.id);
            for (game, page) in s.pages {
                assert!(GAMES.iter().any(|g| g.id == *game) && page.starts_with("https://"), "{page}");
            }
        }
        assert!(SITES[0].page("eu5").is_none(), "Paradox Mods has no EU5 section");
    }

    #[test]
    fn mods_are_recognised_in_addresses() {
        let id = |s: &str, address: &str| site(s).unwrap().mod_id(address);
        assert_eq!(id("nexus", "https://www.nexusmods.com/crusaderkings3/mods/514?tab=files&file_id=2988").as_deref(), Some("514"));
        assert_eq!(id("nexus", "https://www.nexusmods.com/games/crusaderkings3/mods"), None);
        assert_eq!(id("paradox_mods", "https://mods.paradoxplaza.com/mods/161822/Any").as_deref(), Some("161822"));
        assert_eq!(id("paradox_mods", "https://mods.paradoxplaza.com/authcb?code=1"), None);
        assert_eq!(id("moddb", "https://www.moddb.com/downloads/start/317514/all").as_deref(), Some("317514"));
        assert_eq!(id("moddb", "https://www.moddb.com/mods/godherja/downloads/godherja-0406"), None);
        assert_eq!(site("nexus").unwrap().game_name("eu5"), Some("europauniversalisv"));
        assert_eq!(site("paradox_mods").unwrap().game_name("vic3"), Some("victoria3"));
    }

    #[test]
    fn only_archives_are_downloaded() {
        assert!(is_archive("Better UI-57-1-4.ZIP") && is_archive("a.rar") && is_archive("a.7z"));
        assert!(!is_archive("setup.exe") && !is_archive("a.zip.exe") && !is_archive("readme.pdf") && !is_archive("zip"));
    }

    #[test]
    fn a_site_is_recognised_across_its_hosts() {
        assert!(same_site("https://www.moddb.com/downloads/start/1", "https://www.moddb.com/games"));
        assert!(same_site("https://users.nexusmods.com/", "https://www.nexusmods.com/x"));
        assert!(!same_site("https://moddb.com.evil.net/", "https://www.moddb.com/"));
        assert!(!same_site("http://127.0.0.1:1/", "http://10.0.0.1:1/") && same_site("http://127.0.0.1:1/", "http://127.0.0.1:2/"));
        assert!(!same_site("not an address", "not an address"));
    }
}
