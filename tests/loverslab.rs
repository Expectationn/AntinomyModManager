//! LoversLab pages, mod records and MEGA files must give the same results as in the app's first version.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use antinomy::category::{category_id, has_next_page, parse_category, parse_search, search_error, search_url, Card};
use antinomy::description::{pictures, Kind};
use antinomy::install;
use antinomy::mega;
use antinomy::modpage::{self, DownloadPage};
use antinomy::playsets::Playsets;
use antinomy::records::{self, identity, Records};
use antinomy::scan::{scan_mod_directory, TrackedMods};
use regex::Regex;
use serde_json::{json, Value};

use common::{assert_same_files, copy_tree, pack_zip, recorded, temp, write};

fn page(name: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(name)).unwrap()
}

#[test]
fn names_without_versions_match_the_first_version() {
    let names = json!([
        "Carnalitas Dei - Detenetized (1.20 'Crozier')", "Carnalitas Dei - Detenetized (1.21 'Florin')", "Carnalitas",
        "Carnalitas - Historical Slavery Doctrines", "Mod (AGOT)", "Mod_v2.zip", "Mod v2.3b+ \"Royal\".7z", "My Mod for CK3 1.18.2",
        "[1.18] Thing [beta 3]", "2026-12-20 build", "1.2.3", "v3", "", "  ", "Ünïcode Mod 1.0", "CK3", "a (b) (c 1.0) d.mod",
        "Mod (build 5)", "Mod (patched)", "EU5 v1 mod", "Better.Banners.1.4", "x (nested (1.0))", "Release 2024.12", "日本語"
    ]);
    let dir = temp("names");
    let first = recorded("mod_names", &dir);
    let rust: Value = names.as_array().unwrap().iter().map(|n| identity(n.as_str().unwrap())).collect();
    assert_eq!(rust, first);
    fs::remove_dir_all(dir).unwrap();
}

/// Letters and digits only: the two versions lay the same text out differently.
fn letters(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

#[test]
fn mod_page_and_files_match_the_first_version() {
    let dir = temp("page");
    let html = page("mod_page.html");
    let (title, url) = ("Better Banners & Flags", "https://www.loverslab.com/files/file/12345-better-banners/");
    let here = format!("{url}?do=download");
    let row = |name: &str, r: &str, meta: &str, stats: &str| {
        format!(
            r#"<li class="ipsDataItem"><div class="ipsDataItem_main"><h4 class="ipsDataItem_title">{name}</h4><p class="ipsType_light">{meta}</p></div>
            {stats}<a href="{url}?do=download&amp;r={r}&amp;confirm=1&amp;t=1&amp;csrfKey=feedfeedfeedfeedfeed">Download</a></li>"#
        )
    };
    let versions = [
        row("Better Banners 1.2.zip", "1", "/ 2 days ago", r#"<span class="ipsDataItem_stats">1.5 MB</span>"#),
        row("Better Banners 1.10.zip", "2", "3 MB / 1 day ago", ""),
        row("Download", "3", "", ""),
        row("Better Banners 1.10.zip", "2", "again", ""),
    ]
    .concat();
    let same = [row("Mod 1.2.zip", "1", "", ""), row("Mod 1.3.7z", "2", "", "")].concat();
    let plain = r#"<h1 class="ipsType_pageTitle"><span class="ipsContained">Other</span></h1>
        <a href="?do=download">Download</a><script>ips.setSetting('csrfKey', "abcdef0123")</script><section class="ipsType_richText">Hi</section>"#;
    let answer = |html: &str, file: Option<&str>, at: &str, mod_page: Option<&str>| json!({"html": html, "file": file, "url": at, "mod_page": mod_page});
    let answers = json!([
        answer(&versions, None, &here, None),
        answer(&same, None, &here, Some(plain)),
        answer("<table><tr><td><strong>Row</strong> 4 KB</td><td><a href='/files/file/1-x/?do=download&r=9'>Download</a></td></tr></table>", None, &here, Some(plain)),
        answer("<div data-fileid='77'>Main   file</div><div data-fileid=''>x</div>", None, &here, Some(plain)),
        answer(&format!("<a href='{url}?do=download&confirm=1'>Agree</a>"), None, &here, Some(plain)),
        answer("", Some("attachment; filename=\"Plain name.zip\"; filename*=UTF-8''%C3%9Cn%C3%AF%20c%2Bd.zip"), &here, None),
        answer("", Some("attachment; filename=\"A & B=1+2.7z\""), &here, None),
        answer("", Some("inline"), &here, Some(plain)),
        answer("", None, "https://mega.nz/file/Zz11#Kk22", Some(plain)),
        answer("nothing", None, &here, Some(plain)),
        answer("Please Sign In", None, &here, Some("<p>x</p>")),
        answer("nothing", None, &here, Some("<p>x</p>")),
    ]);
    let first = recorded("mod_page", &dir);

    let parsed = modpage::parse(&html, title);
    let all: String = parsed.blocks.iter().filter(|b| b.kind != Kind::Picture).map(|b| b.text.as_str()).collect();
    // The numbers of a numbered list were only drawn by the first version's text view
    assert_eq!(letters(&all).replace("1Nested2Again", "NestedAgain"), letters(first["text"].as_str().unwrap()));
    assert_eq!(json!(pictures(&parsed.blocks)), first["pictures"]);
    // The first version also listed the small version of a picture whose full version it already had
    let full: Vec<&Value> = first["screenshots"].as_array().unwrap().iter().filter(|s| !s.as_str().unwrap().contains("_thumb")).collect();
    assert_eq!(json!(parsed.screenshots), json!(full));
    assert_eq!(json!(parsed.version), first["version"]);
    for (i, a) in answers.as_array().unwrap().iter().enumerate() {
        let mod_page = a["mod_page"].as_str().map_or(parsed.clone(), |p| modpage::parse(p, title));
        let got = DownloadPage {
            url: a["url"].as_str().unwrap().into(),
            html: a["html"].as_str().unwrap().into(),
            file: a["file"].as_str().map(str::to_owned),
        };
        let found = modpage::options(url, title, &mod_page, &got);
        let files = found.clone().unwrap_or_default();
        let want = &first["options"][i];
        let mut rust: Value = files.iter().map(|f| json!([f.name, f.url, f.about])).collect();
        if a["file"] == "inline" {
            rust[0][0] = want["files"][0][0].clone(); // The first version took the name from the address when the header has none
        }
        assert_eq!(rust, want["files"], "answer {i}");
        assert_eq!(json!(found.is_ok()), want["ok"], "answer {i}");
        assert_eq!(json!(modpage::is_one_mod(&files)), want["one"], "answer {i}");
        assert_eq!(json!(found.is_err_and(|e| e.contains("sign in"))), want["sign_in"], "answer {i}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn styled_text_is_accepted_by_slint() {
    let parsed = modpage::parse(&page("mod_page.html"), "Better Banners & Flags");
    for b in parsed.blocks.iter().filter(|b| !matches!(b.kind, Kind::Picture | Kind::Code | Kind::Line)) {
        assert!(slint::StyledText::from_markdown(&b.styled).is_ok(), "{:?}", b.styled);
    }
}

#[test]
fn cards_match_the_first_version() {
    let dir = temp("cards");
    let html = page("category_page.html").replace(
        r#"<ol>"#,
        r#"<ol><li class="ipsDataItem"><img class="ipsUserPhoto" src="/uploads/avatar.png"><img src="//static.loverslab.com/a.png"><h4 class="ipsDataItem_title"><a href="https://www.loverslab.com/files/file/1-pic/">Pic</a></h4></li>
        <li class="ipsDataItem"><span style="background-image: url('/uploads/bg.png')"></span><h4 class="ipsDataItem_title"><a href="https://www.loverslab.com/files/file/2-bg/">Bg</a></h4><img src="data:x"></li>"#,
    );
    let first = recorded("cards", &dir);
    let rust: Value = parse_category(&html)
        .iter()
        .map(|c| json!([c.mod_id, c.title, c.author, c.version, c.updated_iso, c.updated, c.downloads, c.url, c.thumbnail]))
        .collect();
    assert_eq!(rust, first);
    assert_eq!(rust.as_array().unwrap().len(), 5);
    fs::remove_dir_all(dir).unwrap();
}

// ---------------------------------------------------------------- records

fn card(v: &Value) -> Card {
    let t = |k: &str| v[k].as_str().unwrap().to_owned();
    Card { mod_id: t("id"), title: t("title"), author: t("author"), version: t("version"), updated_iso: t("iso"), updated: t("updated"), url: t("url"), thumbnail: t("thumb"), downloads: "0".into(), summary: String::new() }
}

fn hide_times(file: &Path) {
    if let Ok(text) = fs::read_to_string(file) {
        let time = Regex::new(r#""installed_at": "[^"]*""#).unwrap();
        let text = time.replace_all(&text, r#""installed_at": "-""#);
        // A mod that was already here gets the time it was matched
        let matched = Regex::new(r#""updated_iso": "20[^"]*"(,\s+"updated_display": "Local v)"#).unwrap();
        fs::write(file, matched.replace_all(&text, r#""updated_iso": "-"$1"#).as_bytes()).unwrap();
    }
}

fn hide_all_times(dir: &Path) {
    for e in fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() {
            hide_all_times(&e.path());
        } else if e.path().extension().is_some_and(|x| x == "json") {
            hide_times(&e.path());
        }
    }
}

fn zip_of(dir: &Path, name: &str, mods: &[(&str, &str, &str)]) -> std::path::PathBuf {
    let folder = dir.join("src").join(name);
    for (sub, title, version) in mods {
        write(folder.join(sub).join("descriptor.mod"), format!("name=\"{title}\"\nversion=\"{version}\"\nsupported_version=\"1.18.*\"\n").as_bytes());
        write(folder.join(sub).join("common/a.txt"), title.as_bytes());
    }
    let out = dir.join(format!("{name}.zip"));
    pack_zip(&folder, &out);
    out
}

#[test]
fn records_match_the_first_version() {
    let dir = temp("records");
    let new = |id: &str, title: &str, version: &str, iso: &str| json!({"id": id, "title": title, "author": if id == "20" { "Unknown" } else { "Anna Ü" }, "version": version, "iso": iso, "updated": format!("now ({iso})"), "url": format!("https://www.loverslab.com/files/file/{id}-x/"), "thumb": if id == "20" { String::new() } else { format!("https://static.loverslab.com/{id}.png") }});
    let a120 = zip_of(&dir, "a120", &[("m", "Alpha (1.20 'Crozier')", "1.0")]);
    let a121 = zip_of(&dir, "a121", &[("m", "Alpha (1.21 'Florin')", "1.1")]);
    let addon = zip_of(&dir, "addon", &[("m", "Alpha - Addon", "0.1")]);
    let renamed = zip_of(&dir, "renamed", &[("m", "Omega", "2.0")]);
    let two = zip_of(&dir, "two", &[("a", "Twin One", "3"), ("b", "Twin Two", "4")]);
    let two2 = zip_of(&dir, "two2", &[("a", "Twin One 3.1", "3.1"), ("b", "Twin Three", "4")]);
    let install = |card: Value, archive: &Path, page_version: &str, all: bool| json!({"do": "install", "card": card, "archive": archive, "page_version": page_version, "replace_all": all});
    let steps = json!([
        {"do": "sync"}, {"do": "cards"},
        {"do": "match", "cards": [new("50", "My Local Mod [CK3]", "9", "2026-01-01"), new("51", "Nothing like it", "9", ""), new("7", "Seven", "1.0", "")]},
        install(new("10", "Alpha", "Latest", "2026-12-01T00:00:00Z"), &a120, "", false),
        install(new("10", "Alpha", "Latest", "2026-12-02T00:00:00Z"), &addon, "", false),
        install(new("10", "Alpha", "1.1", "2026-12-03T00:00:00Z"), &a121, "1.1b", false),
        {"do": "status", "cards": [new("10", "Alpha", "1.1", "2026-12-03T00:00:00Z"), new("10", "Alpha", "1.2", ""), new("10", "Alpha", "Latest", "2026-12-04T00:00:00Z"), new("99", "x", "1", ""), new("50", "x", "Latest", "2020")]},
        install(new("20", "Twins", "Latest", "2026-12-01T00:00:00Z"), &two, "", false),
        install(new("20", "Twins", "N/A", "2026-12-05T00:00:00Z"), &two2, "", false),
        install(new("20", "Twins", "5", "2026-12-06T00:00:00Z"), &renamed, "", true),
        {"do": "sync"}, {"do": "cards"},
    ]);

    let start = dir.join("rust");
    let (mods, app) = (start.join("docs/mod"), start.join("AntinomyModManager"));
    write(mods.join("My Local Mod.mod"), b"name=\"My Local Mod\"\nversion=\"0.9\"\npath=\"mod/My Local Mod\"\n");
    write(mods.join("My Local Mod/descriptor.mod"), b"name=\"My Local Mod\"\n");
    write(mods.join("signed.mod"), b"name=\"Signed\"\npath=\"mod/signed\"\n");
    write(mods.join("signed/.pdx_loader.json"), br#"{"signature":"pdx-mod-loader","source":"loverslab","game":"ck3","mod_id":77,"mod_name":"Signed one"}"#);
    write(mods.join("other_game/.pdx_loader.json"), br#"{"signature":"pdx-mod-loader","source":"loverslab","game":"eu5","mod_id":"78"}"#);
    write(mods.join("seven.mod"), b"name=\"Seven\"\npath=\"mod/seven\"\n");
    write(mods.join("seven/a.txt"), b"x");
    write(mods.join("seven b/.pdx_loader.json"), br#"{"signature":"pdx-mod-loader","source":"loverslab","mod_id":"7","mod_file":"b.mod"}"#);
    // The oldest form of the file, with one mod that is gone
    write(app.join("installed_ll_mods.json"), r#"{"7":{"mod_id":"7","title":"Sevén","version":"1.0","local_folder":"seven","local_mod_file":"seven.mod"},"8":{"title":"Gone","local_folder":"gone","local_mod_file":"gone.mod","components":[]}}"#.as_bytes());
    let entry = |f: &str, on: bool| json!({"filename": f, "enabled": on});
    let first = "Alpha (1.20 'Crozier').mod";
    write(app.join("playsets.json"), json!({"games":{"ck3":{"active_playset":"A","playsets":{
        "A":{"mods":[entry("x.mod", true), entry(first, false), entry("Twin One.mod", true), entry("Twin Two.mod", true)]},
        "B":{"mods":[entry(&first.to_uppercase(), true), entry("Alpha (1.21 'Florin').mod", false)]}, "C":{"mods":[entry("Twin Three.mod", true)]}}}}}).to_string().as_bytes());
    let first_side = dir.join("first");
    copy_tree(&start, &first_side);
    let first = recorded("records", &first_side);

    let time = Regex::new(r"^20\d\d-\d\d-\d\dT\d\d:\d\d:\d\dZ$").unwrap();
    let mut out = Vec::new();
    let mut sets = Playsets::load(&app, "ck3", None);
    for s in steps.as_array().unwrap() {
        let mut all = Records::load(&app, "ck3").unwrap();
        let cards: Vec<Card> = s["cards"].as_array().into_iter().flatten().map(card).collect();
        match s["do"].as_str().unwrap() {
            "sync" => all.sync_with_disk(&mods).unwrap(),
            "match" => all.match_local(scan_mod_directory(&mods, &TrackedMods::default()).iter(), &cards).unwrap(),
            "install" => {
                let c = card(&s["card"]);
                let version = s["page_version"].as_str().unwrap();
                let sign = records::signature_for(&c, "ck3", version);
                let installed = install::install(Path::new(s["archive"].as_str().unwrap()), &mods, &app, &sign).unwrap();
                let r = all.record_install(&c, version, &installed, &mods, s["replace_all"] == true).unwrap();
                assert!(r.left.is_empty());
                for (old, new) in &r.replaced {
                    sets.replace_everywhere("ck3", old, new);
                }
                let mut removed: Vec<_> = r.removed.iter().map(|r| r.0.clone()).collect();
                removed.sort();
                let mut replaced = r.replaced.clone();
                replaced.sort();
                out.push(json!([r.version, removed, replaced]));
            }
            "status" => out.push(cards.iter().map(|c| json!(match all.status(c) {
                records::Status::NotInstalled => "not_installed",
                records::Status::Installed => "installed",
                records::Status::UpdateAvailable => "update_available",
            })).collect()),
            // Matching a mod that was already here counts as installing it now
            _ => out.push(all.cards().iter().map(|c| json!([c.mod_id, c.title, c.author, c.version, if c.mod_id == "50" && time.is_match(&c.updated_iso) { "<NOW>" } else { &c.updated_iso }, c.updated, c.url, c.thumbnail])).collect()),
        }
    }
    antinomy::playsets::save_file(&sets.file, &sets.text()).unwrap();
    assert_eq!(Value::Array(out), first);
    let _ = fs::remove_dir_all(app.join("temp_extract"));
    let _ = fs::remove_dir_all(first_side.join("AntinomyModManager/temp_extract"));
    // The first version saved after every step, so its backup is a different step's
    for side in [&start, &first_side] {
        fs::remove_file(side.join("AntinomyModManager/playsets.json.bak")).unwrap();
        hide_all_times(side);
    }
    assert_same_files(&start, &first_side);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_damaged_record_file_is_not_overwritten() {
    let dir = temp("damaged");
    write(dir.join(records::FILE), b"{\"games\": {");
    assert!(Records::load(&dir, "ck3").is_err());
    assert!(records::forget(&dir, "ck3", "a.mod", "a").is_err());
    assert_eq!(fs::read(dir.join(records::FILE)).unwrap(), b"{\"games\": {");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn records_survive_a_look_at_another_mod_folder() {
    let dir = temp("elsewhere");
    let record = |n: &str| format!(r#""{n}": {{"mod_id": "{n}", "title": "Mod {n}", "local_folder": "m{n}", "local_mod_file": "m{n}.mod", "components": [{{"folder": "m{n}", "mod_file": "m{n}.mod"}}]}}"#);
    let text = format!(r#"{{"games": {{"ck3": {{{}, {}}}}}}}"#, record("1"), record("2"));
    write(dir.join(records::FILE), text.as_bytes());
    let (home, other) = (dir.join("home"), dir.join("other"));
    fs::create_dir_all(&other).unwrap();
    for n in ["m1", "m2"] {
        write(home.join(n).join("a.txt"), b"a");
        write(home.join(format!("{n}.mod")), b"name=\"x\"");
    }
    let mut seen = Records::load(&dir, "ck3").unwrap();
    seen.sync_with_disk(&other).unwrap();
    assert!(seen.all().is_empty());
    assert_eq!(fs::read(dir.join(records::FILE)).unwrap(), text.as_bytes());
    // One of two mods gone means it was deleted
    fs::remove_dir_all(home.join("m2")).unwrap();
    fs::remove_file(home.join("m2.mod")).unwrap();
    let mut seen = Records::load(&dir, "ck3").unwrap();
    seen.sync_with_disk(&home).unwrap();
    assert_eq!(Records::load(&dir, "ck3").unwrap().all().keys().collect::<Vec<_>>(), ["1"]);
    fs::remove_dir_all(dir).unwrap();
}

// ---------------------------------------------------------------- MEGA

/// A file as MEGA would send it, and its key and encrypted name.
struct Sent {
    plain: Vec<u8>,
    secret: Vec<u8>,
    key: &'static str,
    name: &'static str,
}

fn mega_file() -> Sent {
    use aes::cipher::{KeyIvInit, StreamCipher};
    let plain: Vec<u8> = (0..700_001u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    let raw: Vec<u8> = (0..32u8).map(|i| i * 7 + 1).collect();
    let key: Vec<u8> = (0..16).map(|i| raw[i] ^ raw[i + 16]).collect();
    let mut secret = plain.clone();
    let start = [&raw[16..24], &[0; 8]].concat();
    ctr::Ctr128BE::<aes::Aes128>::new_from_slices(&key, &start).unwrap().apply_keystream(&mut secret);
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    // From another program's ciphers, so that a mistake here can't hide the same one in the app
    assert_eq!((hex(&secret[..16]).as_str(), hex(&secret[700_001 - 16..]).as_str()), ("c492a06c9dd0b94a763b7f3ae66e0abf", "5553a64467bccf50d996a2999cb2c5f9"));
    Sent { plain, secret, key: "AQgPFh0kKzI5QEdOVVxjanF4f4aNlJuiqbC3vsXM09o", name: "CM48QDVr6ooUs9kE7CNbx0QbjPm9PfoNZthBFjnSfqk" }
}

/// Answers MEGA's address with `api`, and anything else with `file`, honoring ranges. The first
/// download breaks off half way.
fn serve(api: impl Fn(u16) -> String + Send + 'static, file: Vec<u8>) -> u16 {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut downloads = 0;
        for stream in server.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut first, mut head) = (String::new(), BTreeMap::new());
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let Some((k, v)) = line.trim().split_once(':') else { break };
                head.insert(k.to_lowercase(), v.trim().to_owned());
            }
            let mut stream = stream;
            if first.starts_with("POST") {
                let mut body = vec![0; head["content-length"].parse().unwrap()];
                reader.read_exact(&mut body).unwrap();
                assert!(String::from_utf8_lossy(&body).contains(r#""a":"g""#));
                assert!(head["user-agent"].starts_with("AntinomyModManager/"));
                let text = api(port);
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
                continue;
            }
            downloads += 1;
            let from: usize = head.get("range").map_or(0, |r| r[6..].trim_end_matches('-').parse().unwrap());
            let status = if from > 0 { "206 Partial Content" } else { "200 OK" };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", file.len() - from);
            let end = if downloads == 1 { file.len() / 2 + 7 } else { file.len() };
            let _ = stream.write_all(&file[from..end]);
        }
    });
    port
}

#[test]
fn mega_files_are_decrypted_and_continued() {
    let dir = temp("mega");
    let Sent { plain, secret, key, name } = mega_file();
    let port = serve(
        move |port| json!([{"g": format!("http://127.0.0.1:{port}/dl"), "s": 700001, "at": name}]).to_string(),
        secret,
    );
    let info = mega::info_from(&format!("http://127.0.0.1:{port}/cs"), &format!("https://mega.nz/file/AbCd#{key}"), Duration::from_secs(5)).unwrap();
    assert_eq!((info.name.as_str(), info.size), ("Möd (1.2).zip", 700001));

    let part = dir.join("a.part");
    let (go, seen) = (AtomicBool::new(false), AtomicU64::new(0));
    let count = |n: u64| seen.store(n, Ordering::Relaxed);
    assert!(mega::download(&info, &part, &go, &count).is_err(), "the first connection breaks off");
    assert_eq!(fs::metadata(&part).unwrap().len(), 350007);
    let stop = AtomicBool::new(true);
    assert_eq!(mega::download(&info, &part, &stop, &count).unwrap(), mega::Outcome::Stopped);
    assert_eq!(mega::download(&info, &part, &go, &count).unwrap(), mega::Outcome::Finished);
    assert_eq!(seen.load(Ordering::Relaxed), 700001);
    assert!(fs::read(&part).unwrap() == plain, "decrypted file differs");

    let port = serve(|_| "[-9]".into(), Vec::new());
    let error = mega::info_from(&format!("http://127.0.0.1:{port}/cs"), &format!("https://mega.nz/file/AbCd#{key}"), Duration::from_secs(5));
    assert_eq!(error.unwrap_err(), "The file was deleted from MEGA.");
    fs::remove_dir_all(dir).unwrap();
}

/// Sends the start of a file, then nothing, without ending the connection.
fn go_silent() -> u16 {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for mut stream in server.incoming().flatten() {
            let mut request = [0; 4096];
            let _ = stream.read(&mut request);
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 700001\r\n\r\n").unwrap();
            stream.write_all(&[7; 5000]).unwrap();
            open.push(stream);
        }
    });
    port
}

#[test]
fn a_silent_mega_connection_does_not_wait_forever() {
    let dir = temp("mega_silent");
    let (Sent { key, name, .. }, silent) = (mega_file(), go_silent());
    let port = serve(move |_| json!([{"g": format!("http://127.0.0.1:{silent}/dl"), "s": 700001, "at": name}]).to_string(), Vec::new());
    let info = mega::info_from(&format!("http://127.0.0.1:{port}/cs"), &format!("https://mega.nz/file/AbCd#{key}"), Duration::from_secs(5)).unwrap();

    let (go, begun) = (AtomicBool::new(false), Instant::now());
    let error = mega::download_within(Duration::from_secs(1), &info, &dir.join("a.part"), &go, &|_| {}).unwrap_err();
    assert!(error.contains("stopped sending"), "{error}");
    assert!(begun.elapsed() < Duration::from_secs(10));

    // Stopping works during the silence too
    let stop = AtomicBool::new(false);
    let begun = std::thread::scope(|threads| {
        let download = threads.spawn(|| mega::download(&info, &dir.join("b.part"), &stop, &|_| {}));
        std::thread::sleep(Duration::from_secs(1));
        stop.store(true, Ordering::Relaxed);
        let begun = Instant::now();
        assert_eq!(download.join().unwrap().unwrap(), mega::Outcome::Stopped);
        begun
    });
    assert!(begun.elapsed() < Duration::from_secs(5));
    assert_eq!(fs::metadata(dir.join("b.part")).unwrap().len(), 5000, "what came is kept, to continue later");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn mega_classifies_transient_disconnects_and_recovers_oversized_part() {
    assert!(mega::is_transient_error("The connection to MEGA was lost: Peer disconnected"));
    assert!(mega::is_transient_error("The connection to MEGA was lost before the file was complete."));
    assert!(mega::is_transient_error("MEGA did not answer: io error"));
    assert!(mega::is_transient_error("MEGA did not send the file: connection reset"));
    assert!(!mega::is_transient_error("MEGA's download limit was reached. Try again later."));
    assert!(!mega::is_transient_error("The file was deleted from MEGA."));
    assert!(!mega::is_transient_error("Could not write the download: disk full"));

    // An oversized/corrupt .part file restarts cleanly instead of falsely finishing
    let dir = temp("mega_oversized");
    let Sent { plain, secret, key, name } = mega_file();
    let port = serve(
        move |port| json!([{"g": format!("http://127.0.0.1:{port}/dl"), "s": 700001, "at": name}]).to_string(),
        secret,
    );
    let info = mega::info_from(&format!("http://127.0.0.1:{port}/cs"), &format!("https://mega.nz/file/AbCd#{key}"), Duration::from_secs(5)).unwrap();
    let part = dir.join("oversized.part");
    fs::write(&part, vec![0u8; 700_050]).unwrap();
    let go = AtomicBool::new(false);
    // First attempt breaks halfway after resetting from 0, second resumes cleanly to completion
    assert!(mega::download(&info, &part, &go, &|_| {}).is_err());
    assert_eq!(fs::metadata(&part).unwrap().len(), 350_007);
    assert_eq!(mega::download(&info, &part, &go, &|_| {}).unwrap(), mega::Outcome::Finished);
    assert!(fs::read(&part).unwrap() == plain);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn loverslab_search_url_and_results_parse_cleanly() {
    let cat = "https://www.loverslab.com/files/category/263-crusader-kings-3/";
    assert_eq!(category_id(cat), Some("263"));
    assert_eq!(
        search_url(cat, "CBO Unofficial", 1),
        "https://www.loverslab.com/search/?q=CBO+Unofficial&type=downloads_file&nodes=263&search_and_or=and&search_in=titles&sortby=relevancy"
    );
    assert_eq!(
        search_url(cat, "CBO Unofficial", 2),
        "https://www.loverslab.com/search/?q=CBO+Unofficial&type=downloads_file&nodes=263&page=2&search_and_or=and&search_in=titles&sortby=relevancy"
    );

    let html = r#"
    <!DOCTYPE html><html><body>
      <a id="elUserLink" href="/profile/1-tester/">Tester</a>
      <ol class="ipsStream">
        <li class="ipsStreamItem" data-role="activityItem">
          <div class="ipsStreamItem_header">
            <a href="https://www.loverslab.com/profile/42-csirke128/" class="ipsUserPhoto ipsUserPhoto_mini">
              <img src="/uploads/monthly_2025_01/profile_pic.thumb.jpg" alt="csirke128">
            </a>
            <h2 class="ipsStreamItem_title">
              <a href="/files/file/24680-cbo-unofficial/?tab=comments#comment-9">CBO Unofficial v1.12</a>
            </h2>
            <p class="ipsType_light">By <a href="/profile/42-csirke128/">csirke128</a>, <time datetime="2026-12-26T12:00:00Z">December 26, 2026</time></p>
          </div>
          <div class="ipsStreamItem_snippet">
            <a href="/files/file/24680-cbo-unofficial/" class="ipsThumb ipsThumb_bg" style="background-image: url('/uploads/cbo_cover.jpg')"></a>
            <p>Character Body Overhaul unofficial update.</p>
          </div>
          <ul class="ipsStreamItem_stats"><li>258,521 downloads</li></ul>
        </li>
        <li class="ipsStreamItem" data-role="activityItem">
          <h2 class="ipsStreamItem_title">
            <a href="https://www.loverslab.com/files/file/24680-cbo-unofficial/">CBO Unofficial Duplicate</a>
          </h2>
        </li>
        <li class="ipsStreamItem" data-role="activityItem">
          <h2 class="ipsStreamItem_title">
            <a href="https://www.loverslab.com/files/file/99999-ek2-cbo-patch/">EK2 CBO Unofficial patch Update</a>
          </h2>
          <a href="/profile/88-archont/">Archont</a>
          <time datetime="2026-11-16T08:00:00Z">November 16, 2026</time>
        </li>
      </ol>
      <ul class="ipsPagination">
        <li class="ipsPagination_next"><a href="/search/?q=CBO&page=2" rel="next">Next</a></li>
      </ul>
    </body></html>"#;

    let cards = parse_search(html);
    assert_eq!(cards.len(), 2, "duplicate mod_id should be collapsed");
    assert_eq!(cards[0].mod_id, "24680");
    assert_eq!(cards[0].title, "CBO Unofficial v1.12");
    assert_eq!(cards[0].version, "1.12");
    assert_eq!(cards[0].author, "csirke128");
    assert_eq!(cards[0].downloads, "258,521");
    assert_eq!(cards[0].url, "https://www.loverslab.com/files/file/24680-cbo-unofficial/");
    assert_eq!(cards[0].thumbnail, "https://www.loverslab.com/uploads/cbo_cover.jpg", "must skip ipsUserPhoto avatar");
    assert_eq!(cards[1].mod_id, "99999");
    assert_eq!(cards[1].author, "Archont");
    assert!(has_next_page(html));
    assert!(search_error(html).is_none());

    let last_page = r##"<ul class="ipsPagination"><li class="ipsPagination_next ipsPagination_inactive"><a href="#" rel="next">Next</a></li></ul>"##;
    assert!(!has_next_page(last_page));
    assert!(!has_next_page("<div>No pagination</div>"));

    let flood = r#"<div class="ipsMessage ipsMessage_error">Please wait 5 seconds before attempting another search.</div>"#;
    assert_eq!(search_error(flood).as_deref(), Some("Please wait 5 seconds before attempting another search."));
}
