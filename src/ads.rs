//! The advertising services the mod websites use, which are not loaded while ads are blocked.

/// The switch for this, kept with the ones of the sites.
pub const BLOCK_ADS: &str = "block_ads";

/// Each stands for its subdomains too. The first ones bring in the others, so those are mostly a safety net.
/// Cookie choices, sign-ins and visitor counts are not in here: sites can stop working without them.
pub const HOSTS: &[&str] = &[
    // Playwire, which runs the ads on Nexus Mods and ModDB
    "intergient.com",
    "intergi.com",
    "playwire.com",
    // Bring ads back, or ask to allow them, when others are blocked
    "btloader.com",
    "html-load.cc",
    "html-load.com",
    "ad-delivery.net",
    "dns-finder.com",
    "fundingchoicesmessages.google.com",
    // Google
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "adtrafficquality.google",
    "imasdk.googleapis.com",
    "2mdn.net",
    // Pop-up offers on Nexus Mods
    "wknd.ai",
    "bounceexchange.com",
    "bouncex.net",
    // Auctions, and following people between sites for them
    "33across.com",
    "360yield.com",
    "3lift.com",
    "adform.net",
    "adnxs.com",
    "adsrvr.org",
    "agkn.com",
    "amazon-adsystem.com",
    "casalemedia.com",
    "ccgateway.net",
    "clickagy.com",
    "confiant-integrations.net",
    "creativecdn.com",
    "criteo.com",
    "criteo.net",
    "crwdcntrl.net",
    "demdex.net",
    "dnacdn.net",
    "dotomi.com",
    "durationmedia.net",
    "everesttech.net",
    "eyeota.net",
    "fastclick.net",
    "gumgum.com",
    "hadronid.net",
    "id5-sync.com",
    "id5-tech.io",
    "indexww.com",
    "inmobi.com",
    "kargo.com",
    "liadm.com",
    "lijit.com",
    "marphezis.com",
    "media.net",
    "mgid.com",
    "onetag-sys.com",
    "openx.net",
    "openxcdn.net",
    "outbrain.com",
    "pubmatic.com",
    "rfihub.com",
    "richaudience.com",
    "rlcdn.com",
    "rtbhouse.com",
    "rubiconproject.com",
    "scorecardresearch.com",
    "seedtag.com",
    "sharethrough.com",
    "smartadserver.com",
    "smilewanted.com",
    "stackadapt.com",
    "taboola.com",
    "thrtle.com",
    "turn.com",
];

/// Closes the gaps where the ads of ModDB and Nexus Mods would be.
pub const HIDE_PLACES: &str = r##"(() => {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(`.headermediabox, .nextmediabox, .ads-holder,
        #mainContent > div:has(> [class~="min-w-[970px]"][class~="min-h-[250px]"]) { display: none !important; }`);
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
})()"##;

/// Whether an address belongs to one of them.
pub fn is_ad(address: &str) -> bool {
    let Ok(url) = url::Url::parse(address) else { return false };
    let Some(host) = url.host_str() else { return false };
    HOSTS.iter().any(|ad| host.strip_suffix(ad).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::GAMES;
    use crate::sites::SITES;

    #[test]
    fn ads_are_told_from_the_sites_themselves() {
        assert!(is_ad("https://cdn.intergient.com/1/ramp.js") && is_ad("https://btloader.com/tag") && is_ad("https://SecurePubAds.g.doubleclick.net/x"));
        // Only the host counts, not what else is in the address
        assert!(!is_ad("https://www.moddb.com/?from=https://cdn.intergient.com/") && !is_ad("https://notturn.com/") && !is_ad("https://turn.com.example.org/"));
        assert!(!is_ad("https://www.google.com/recaptcha/api.js") && !is_ad("https://login.paradoxinteractive.com/") && !is_ad("not an address"));
        for page in SITES.iter().flat_map(|s| GAMES.iter().filter_map(|g| s.page(g.id))) {
            assert!(!is_ad(page), "{page}");
        }
    }
}
