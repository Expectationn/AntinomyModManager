//! Reading what the mod websites answer. The mods here are made up; the shape is that of the real answers.

use antinomy::listing::{about, browse, download_page, parse_moddb, parse_nexus, parse_nexus_mod, parse_paradox, parse_paradox_mod};
use antinomy::sites::site;
use antinomy::steam::date;
use serde_json::json;

#[test]
fn nexus_mods_are_listed_without_adult_ones() {
    let one = |id: u32, name: &str, adult: bool| {
        json!({ "modId": id, "gameId": 3486, "name": name, "summary": "Short", "version": "1.2", "author": "Ann", "downloads": 1234,
                "updatedAt": "2026-12-01T10:00:00Z", "fileSize": 2048, "pictureUrl": "https://s.nexusmods.com/1.png", "thumbnailUrl": null,
                "adultContent": adult, "modCategory": { "name": "Gameplay" } })
    };
    let answer = json!({ "data": { "mods": { "totalCount": 30, "nodes": [one(514, " Better  Maps ", false), one(7, "Hidden", true), one(8, "", false)] } } });
    let list = parse_nexus(&answer, "crusaderkings3", 0).unwrap();
    assert!(list.more && list.total == 30 && list.items.len() == 1);
    let m = &list.items[0];
    assert_eq!((m.title.as_str(), m.size, m.tags.join(","), m.downloads), ("Better Maps", 2048 * 1024, "Gameplay".to_owned(), 1234));
    assert_eq!((m.url.as_str(), date(m.updated).as_str(), m.thumbnail.as_str()), ("https://www.nexusmods.com/crusaderkings3/mods/514", "1 Dec 2026", ""));
    assert!(!parse_nexus(&answer, "crusaderkings3", 1).unwrap().more);
    assert!(parse_nexus(&json!({ "errors": [{ "message": "no" }] }), "crusaderkings3", 0).is_none());
}

#[test]
fn nexus_files_come_in_the_order_they_matter() {
    let file = |id: u32, category: &str, date: u32| json!({ "fileId": id, "name": format!("File {id}"), "version": "1", "category": category, "sizeInBytes": "1048576", "date": date, "description": "Fits &amp; works<br />well" });
    let answer = json!({ "data": {
        "mod": { "description": "[center][size=5][b]Hello[/b][/size][/center][youtube]abc-1[/youtube]<br />\nworld &#39;x&#39;", "modRequirements": { "nexusRequirements": { "nodes": [{ "modName": "Base Mod" }] } } },
        "modFiles": [file(1, "OLD_VERSION", 5), file(2, "OPTIONAL", 9), file(3, "MAIN", 1), file(4, "REMOVED", 9), file(5, "MAIN", 2), file(6, "ARCHIVED", 9)],
    } });
    let list = json!({ "data": { "mods": { "totalCount": 1, "nodes": [{ "modId": 514, "gameId": 3486, "name": "A", "pictureUrl": "https://s.nexusmods.com/1.png" }] } } });
    let entry = parse_nexus(&list, "crusaderkings3", 0).unwrap().items.remove(0);
    let about = parse_nexus_mod(&answer, &entry).unwrap();
    let names: Vec<_> = about.files.iter().map(|f| (f.name.as_str(), f.main)).collect();
    assert_eq!(names, [("File 5", true), ("File 3", true), ("File 2", false), ("File 1", false)]);
    assert_eq!(about.files[0].url, "https://www.nexusmods.com/crusaderkings3/mods/514?tab=files&file_id=5");
    assert!(about.files[2].about.starts_with("Optional  •  Version 1  •  1.0 MB  •  1 Jan 1970"), "{}", about.files[2].about);
    assert!(!about.files[2].about.contains('<') && about.files[2].about.contains("Fits & works"), "{}", about.files[2].about);
    assert!(about.blocks.iter().any(|b| b.text.contains("world 'x'")), "{:?}", about.blocks);
    assert!(!about.blocks.iter().any(|b| b.text.contains(['[', ']'])) && about.blocks.iter().any(|b| b.styled.contains("watch?v=abc-1")), "{:?}", about.blocks);
    assert_eq!((about.needs, about.pictures), (vec!["Base Mod".to_owned()], vec!["https://s.nexusmods.com/1.png".to_owned()]));
}

#[test]
fn paradox_mods_are_listed_and_described() {
    let answer = json!({ "totalCount": 49, "result": "OK", "mods": [{
        "modId": 77, "displayName": "Trees", "author": "Bo", "installedCount": 5000, "requiredVersion": "1.18.*", "shortDescription": "More trees",
        "tags": ["Graphics", "Map"], "updated": "2026-11-02T03:04:05.000Z", "displayImagePath": "https://mods.paradox-interactive.com/c.png",
        "userModVersion": "3.0", "metadata": { "size_in_memory": "1048576" } }] });
    let list = parse_paradox(&answer, 1).unwrap();
    let m = &list.items[0];
    assert!(list.more && !parse_paradox(&answer, 2).unwrap().more);
    assert_eq!((m.version.as_str(), m.game_version.as_str(), m.size), ("3.0", "1.18.*", 1_048_576));
    assert!(m.thumbnail.ends_with("c.png?class=modsui_browse_thumbnail"));
    assert_eq!(download_page(site("paradox_mods").unwrap(), m), "https://mods.paradoxplaza.com/mods/77/Any");
    assert!(parse_paradox(&json!({ "result": "Failure", "errorMessage": "x" }), 0).is_none());

    let detail = json!({ "modDetail": { "longDescription": "<h2>About</h2><p>Many <b>trees</b></p><script>bad()</script>", "displayImagePath": "https://a.b/c.png",
        "screenshots": [{ "image": "https://a.b/1.png" }, { "image": "https://a.b/c.png" }, { "image": "file:///c:/x.png" }], "requirements": [{ "displayName": "Base" }] } });
    let about = parse_paradox_mod(&detail).unwrap();
    assert_eq!((about.pictures.len(), about.needs), (2, vec!["Base".to_owned()]));
    assert!(about.blocks.iter().any(|b| b.text.contains("Many trees")) && !about.blocks.iter().any(|b| b.text.contains("bad()")));
}

#[test]
fn the_moddb_feed_is_read() {
    let feed = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Not a file</title>
        <item><title>Big &amp;#45; Mod 1.2</title><link>https://www.moddb.com/mods/big/downloads/big-12</link>
        <description><![CDATA[<img src="https://media.moddb.com/s.jpg" /> A &amp; B]]></description>
        <pubDate>Tue, 22 Dec 2026 06:23:24 +0000</pubDate><guid isPermaLink="false">downloads326241</guid>
        <media:content url="https://media.moddb.com/full.jpg" type="image/jpeg" /></item>
        <item><title>Elsewhere</title><link>https://evil.example/x</link><guid>downloads1</guid></item>
        <item><title>No number</title><link>https://www.moddb.com/x</link></item></channel></rss>"#;
    let list = parse_moddb(feed).unwrap();
    assert!(!list.more && list.items.len() == 1, "{:?}", list.items);
    let m = &list.items[0];
    assert_eq!((m.id.as_str(), m.summary.as_str(), m.picture.as_str()), ("326241", "A & B", "https://media.moddb.com/full.jpg"));
    assert_eq!((m.thumbnail.as_str(), date(m.updated).as_str()), (m.picture.as_str(), "22 Dec 2026"));
    let moddb = site("moddb").unwrap();
    assert_eq!(download_page(moddb, m), "https://www.moddb.com/downloads/start/326241");
    assert_eq!(moddb.mod_id(&download_page(moddb, m)).as_deref(), Some("326241"));
    assert!(about(moddb, m).unwrap().blocks.iter().any(|b| b.text.contains("A & B")));
    assert!(parse_moddb("<html>Not found</html>").is_none());
}

#[test]
fn a_game_the_site_does_not_have_is_not_asked_for() {
    assert!(browse(site("paradox_mods").unwrap(), "eu5", 0, 0, "").unwrap_err().contains("no mods"));
}
