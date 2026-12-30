//! The Steam Workshop: the same lists, `.mod` files and downloads as in the app's first version, and
//! how Steam's answers are understood.

mod common;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use antinomy::steam;
use antinomy::steamcmd::{self, Order, Stop};
use antinomy::workshop::{self, Item};
use serde_json::{json, Value};

use common::{assert_same_files, copy_tree, mend_quotes, recorded, temp, write};

/// Steam's list page: the data sits in a script, as JSON with JSON as text inside.
fn list_page(results: Value) -> String {
    let queries = json!({ "queries": [
        { "queryKey": ["something", 1], "state": { "data": null } },
        { "queryKey": ["PlayerLinkDetails", "76561190000000001"], "state": { "data": { "public_data": { "steamid": "76561190000000001", "persona_name": "Ünal \"U\"" } } } },
        { "queryKey": ["workshop_browse", { "appid": 1 }], "state": { "data": { "eresult": 1, "total_count": 61, "total_pages": 3, "results": results } } },
    ] });
    let data = json!({ "loaderData": {}, "renderContext": { "queryData": queries.to_string() } });
    format!("<html><head><script>var workshop_browse;</script></head><body><script type=\"application/json\">{data}</script></body></html>")
}

fn results() -> Value {
    json!([
        { "publishedfileid": "3000000001", "creator": "76561190000000001", "title": "Better <Banners> & More", "preview_url": "https://images.example/1/",
          "short_description": "Banners.", "subscriptions": 12345, "views": "777", "time_updated": 1798329600, "tags": [{ "tag": "gfx", "display_name": "Graphics" }, { "tag": "fix" }] },
        { "publishedfileid": "3000000002", "creator": "76561190000000002", "title": "", "subscriptions": null },
        { "title": "No id" },
    ])
}

#[test]
fn steams_list_matches_the_first_version() {
    let dir = temp("steam_list");
    let first = recorded("steam_list", &dir);
    let page = steam::parse_browse(&list_page(results())).unwrap();
    let items: Vec<Value> =
        page.items.iter().map(|i| json!([i.id, i.title, i.preview, i.creator, i.subscriptions, i.views, i.about, i.updated, i.tags])).collect();
    assert_eq!(json!([page.total, page.pages, items]), first);
    assert_eq!((page.items[0].author.as_str(), page.items[1].author.as_str()), ("Ünal \"U\"", ""));
    assert_eq!(steam::parse_browse("<html><script>{\"a\":1}</script></html>"), None);
    assert_eq!(steam::parse_browse(&list_page(json!([]))).unwrap().items, []);
    fs::remove_dir_all(dir).unwrap();
}

/// Answers one request after another, and keeps what was asked.
fn serve(answers: &[(&str, &str)]) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let answers: Vec<(String, String)> = answers.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let thread = std::thread::spawn(move || {
        let mut asked = Vec::new();
        for (status, body) in answers {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
            let (mut request, mut chunk) = (Vec::new(), [0u8; 4096]);
            while let Ok(n @ 1..) = stream.read(&mut chunk) {
                request.extend_from_slice(&chunk[..n]);
                if String::from_utf8_lossy(&request).split_once("\r\n\r\n").is_some_and(|(_, b)| !b.is_empty()) {
                    break;
                }
            }
            asked.push(String::from_utf8_lossy(&request).into_owned());
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
        asked
    });
    (address, thread)
}

#[test]
fn steams_answers_are_understood() {
    let (address, server) = serve(&[
        ("200 OK", r#"{"response":{"publishedfiledetails":[{"result":1,"title":"T","description":"[b]x[/b]","preview_url":"p","consumer_app_id":1158310,"file_size":"2048","time_updated":5,"tags":[{"tag":"Fixes"}]}]}}"#),
        ("200 OK", r#"{"response":{"publishedfiledetails":[{"publishedfileid":"1","result":9}]}}"#),
        ("429 Too Many Requests", ""),
    ]);
    // Nothing else in this file asks Steam for anything
    unsafe { std::env::set_var("ANTINOMY_TRIAL_STEAM", &address) };
    let d = steam::details("3000000001").unwrap().unwrap();
    assert_eq!((d.title.as_str(), d.app_id.as_str(), d.size, d.tags), ("T", "1158310", 2048, vec!["Fixes".to_owned()]));
    assert_eq!(steam::details("1"), Ok(None));
    assert!(steam::browse("1158310", 2, "trend", " a & b ").unwrap_err().contains("too many"));
    unsafe { std::env::remove_var("ANTINOMY_TRIAL_STEAM") };

    let asked = server.join().unwrap();
    assert!(asked[0].to_lowercase().contains("user-agent: antinomymodmanager/"), "{}", asked[0]);
    assert!(asked[2].contains("section=readytouseitems&browsesort=trend&p=2&searchtext=a+%26+b"), "{}", asked[2]);
}

fn workshop_folder(root: &Path) {
    let ws = |p: &str| root.join("ws/1158310").join(p);
    write(ws("11/descriptor.mod"), "\u{feff}version=\"1.2\"\nname=\"Été\"\npicture=\"p.png\"\n".as_bytes());
    write(ws("11/p.png"), b"x");
    write(ws("12/descriptor.mod"), b"supported_version=\"1.*\"\r\n");
    write(ws("12/preview.png"), b"x");
    write(ws("13/.metadata/metadata.json"), br#"{"name":"From \"meta\"","version":9,"supported_game_version":"1.9"}"#);
    write(ws("13/.metadata/thumbnail.png"), b"x");
    write(ws("14/common/a.txt"), b"x");
    write(ws("15/readme.txt"), b"x");
    write(ws("16/descriptor.mod"), b"name=\"zebra\"\n");
    write(ws("17/descriptor.mod"), b"name=\"\"\nversion=\"\"\n");
    write(ws("17/.metadata/metadata.json"), br#"{"name":"Second choice"}"#);
    write(ws("words/descriptor.mod"), b"name=\"x\"\n");
    let own = |p: &str| root.join("AntinomyModManager/tools/steamcmd/steamapps/workshop/content/1158310").join(p);
    write(own("16/descriptor.mod"), b"name=\"The other copy\"\n");
    write(own("18/descriptor.mod"), b"name=\"By SteamCMD\"\nversion=\"3\"\n");
    write(root.join("mod/ugc_16.mod"), b"name=\"Mine\"\n");
}

#[test]
fn workshop_mods_and_their_mod_files_match_the_first_version() {
    let dir = temp("workshop_list");
    let (rust, first) = (dir.join("rust"), dir.join("first"));
    workshop_folder(&rust);
    copy_tree(&rust, &first);
    let list = |sync: bool| {
        let folders = workshop::folders(&rust.join("ws/1158310").to_string_lossy(), &rust.join("AntinomyModManager"), "1158310");
        let mut items = workshop::list(&folders, &rust.join("mod"));
        if sync {
            workshop::sync(&mut items);
        }
        items
    };
    let row = |i: &Item| json!([i.id, i.title, i.version, i.supported_version, i.picture, i.synced]);
    let before: Vec<Value> = list(false).iter().map(row).collect();
    let synced = list(true);
    let after: Vec<Value> = list(false).iter().map(row).collect();
    let said = recorded("workshop_mods", &first);
    assert_eq!(json!([before, [synced.iter().filter(|i| i.synced).count(), synced.len()], after]), said);
    mend_quotes(&first.join("mod/ugc_13.mod"));
    assert_same_files(&rust, &first);

    // Syncing one again writes its file anew, also for a mod that doesn't say what it is
    for item in list(false).iter().filter(|i| i.id != "18") {
        workshop::regenerate(&item.id, &item.folder, &item.mod_file, &item.title).unwrap();
    }
    recorded("workshop_again", &first);
    mend_quotes(&first.join("mod/ugc_13.mod"));
    assert_same_files(&rust, &first);
    fs::remove_dir_all(dir).unwrap();
}

/// Stands in for Valve's program. What it does depends on the item's number.
const FAKE_STEAMCMD: &str = r#"
use std::{env, fs, io::{Read, Write}, thread::sleep, time::Duration};
fn main() {
    let a: Vec<String> = env::args().skip(1).collect();
    let (user, app, id) = (&a[3], &a[5], &a[6]);
    assert_eq!([&a[0][..], &a[1], &a[2], &a[4], &a[7], &a[8]], ["+@sSteamCmdForcePlatformType", "windows", "+login", "+workshop_download_item", "validate", "+quit"]);
    fs::write("asked.txt", a.join(" ")).unwrap();
    println!("[  0%] Checking for available updates...\n[ 40%] Downloading update (4 of 10 KB)...\n[----] Verifying installation...");
    println!("Logging in user '{user}' to Steam Public...OK");
    match &id[..] {
        "100001" => { print!("password: "); std::io::stdout().flush().unwrap(); sleep(Duration::from_secs(30)); }
        "100002" => println!("ERROR! Download item {id} failed (Failure)."),
        "100003" => println!("Loading Steam API...OK"),
        "100004" => { let mut s = String::new(); let _ = std::io::stdin().read_to_string(&mut s); fs::write("running.txt", "x").unwrap(); sleep(Duration::from_secs(30)); fs::write("survived.txt", "x").unwrap(); }
        _ => {
            let d = format!("steamapps/workshop/content/{app}/{id}");
            fs::create_dir_all(format!("{d}/common")).unwrap();
            fs::write(format!("{d}/descriptor.mod"), "version=\"2\"\nname=\"Fetched Mod\"\nsupported_version=\"1.18.*\"\n").unwrap();
            println!("Success. Downloaded item {id} to \"{d}\" (10 bytes)");
        }
    }
}
"#;

#[test]
fn steamcmd_downloads_match_the_first_version() {
    let dir = temp("steamcmd");
    let (rust, first) = (dir.join("rust"), dir.join("first"));
    let tools = |d: &Path| d.join("AntinomyModManager/tools/steamcmd");
    write(dir.join("fake.rs"), FAKE_STEAMCMD.as_bytes());
    let built = Command::new("rustc").args(["-O", "-o"]).arg(dir.join("steamcmd.exe")).arg(dir.join("fake.rs")).status().unwrap();
    assert!(built.success());
    for d in [&rust, &first] {
        fs::create_dir_all(tools(d)).unwrap();
        fs::create_dir_all(d.join("mod")).unwrap();
        fs::copy(dir.join("steamcmd.exe"), tools(d).join("steamcmd.exe")).unwrap();
    }
    let run = |id: &str, user: &str, stop: &Stop| {
        let said = Mutex::new(Vec::new());
        let order = Order { id: id.into(), app_id: "1158310".into(), user: user.into() };
        let result = steamcmd::download(&tools(&rust), &order, stop, &|text| said.lock().unwrap().push(text.to_owned()));
        (result, said.into_inner().unwrap())
    };

    for (id, user) in [("200001", ""), ("200002", "someone")] {
        let (result, said) = run(id, user, &Stop::default());
        let folder = result.unwrap().unwrap();
        assert!(said.contains(&"40%  Downloading update (4 of 10 KB)...".to_owned()), "{said:?}");
        workshop::regenerate(id, &folder, &rust.join(format!("mod/ugc_{id}.mod")), "").unwrap();
        let ok = recorded(&format!("steamcmd_{id}"), &first);
        assert_eq!(ok, json!(true));
        assert_eq!(fs::read_to_string(tools(&rust).join("asked.txt")).unwrap(), fs::read_to_string(tools(&first).join("asked.txt")).unwrap());
    }
    assert_same_files(&rust, &first);

    let problem = |id: &str, user: &str| run(id, user, &Stop::default()).0.unwrap_err();
    let since = Instant::now();
    assert!(problem("100001", "someone").contains("password"));
    assert!(since.elapsed() < Duration::from_secs(10), "it kept waiting for a password");
    assert!(problem("100002", "").contains("signed-in Steam account"));
    assert!(problem("100002", "someone").contains("failed (Failure)"));
    assert!(problem("100003", "").contains("Loading Steam API"));
    assert!(problem("200001", "+quit").contains("username"));

    // Cancelling ends the program itself, too
    let stop = Stop::default();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !tools(&rust).join("running.txt").exists() {
                std::thread::sleep(Duration::from_millis(20));
            }
            stop.stop();
        });
        let since = Instant::now();
        assert_eq!(run("100004", "", &stop).0, Ok(None));
        assert!(since.elapsed() < Duration::from_secs(10));
    });
    fs::remove_file(tools(&rust).join("steamcmd.exe")).expect("it still runs");
    // Already cancelled, so it must not even look for the program, which would get it from Valve
    assert_eq!(run("100004", "", &stop).0, Ok(None));
    assert!(!tools(&rust).join("steamcmd.exe").exists());
    fs::remove_dir_all(dir).unwrap();
}
