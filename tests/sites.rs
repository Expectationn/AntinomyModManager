//! The mod websites that open in a window: their switches, and recognising mods from them.

mod common;

use std::fs;

use antinomy::config::Config;
use antinomy::install::{install, Installed};
use antinomy::records::remove_older;
use antinomy::scan::{full_scan, ScanTarget, Source};
use antinomy::signature;
use antinomy::sites;
use serde_json::{json, Map, Value};

use common::{repo, temp, write};

#[test]
fn sites_are_on_until_switched_off_and_stay_that_way() {
    let dir = temp("site_switches");
    write(dir.join("config.json"), br#"{"mod_sites":"damaged","block_ads":true,"custom":1}"#);
    let mut config = Config::load(&dir);
    assert!(config.problem.is_none());
    assert!(config.site_on("nexus") && config.site_on("moddb"));
    config.set_site("nexus", false);
    let config = Config::load(&dir);
    assert!(config.problem.is_none());
    assert!(!config.site_on("nexus") && config.site_on("moddb"));
    let saved: Value = serde_json::from_str(&fs::read_to_string(dir.join("config.json")).unwrap()).unwrap();
    assert_eq!((&saved["mod_sites"], &saved["custom"]), (&json!({ "nexus": false }), &json!(1)));

    // Legacy config files with mod_sites.block_ads still load cleanly
    write(dir.join("config.json"), br#"{"mod_sites":{"nexus":false,"block_ads":true}}"#);
    let legacy = Config::load(&dir);
    assert!(legacy.problem.is_none());
    assert!(!legacy.site_on("nexus") && legacy.site_on("moddb"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn installed_mods_remember_their_site() {
    let dir = temp("site_mods");
    let (mods, app) = (dir.join("docs/mod"), dir.join("app"));
    fs::create_dir_all(&mods).unwrap();
    let nexus = sites::site("nexus").unwrap();
    let origins = [("From Nexus", nexus.signature("ck3", "https://www.nexusmods.com/crusaderkings3/mods/1")), ("By hand", Map::new())];
    for (name, origin) in origins {
        write(dir.join("in/descriptor.mod"), format!("name=\"{name}\"\nversion=\"1\"\n").as_bytes());
        let archive = dir.join(format!("{name}.zip"));
        let packed = std::process::Command::new(repo().join("tools/7z.exe")).arg("a").arg(&archive).arg(dir.join("in")).output().unwrap();
        assert!(packed.status.success());
        install(&archive, &mods, &app, &origin).unwrap();
    }
    let target = ScanTarget { game: "ck3", mod_dir: mods.clone(), workshop_dir: String::new(), steam_app_id: String::new(), app_data: app };
    let library = full_scan(&target);
    let source = |file: &str| library.get(file).unwrap().source;
    assert_eq!(source("From Nexus.mod"), Source::Site(nexus));
    assert_eq!(source("By hand.mod"), Source::Local);
    let about: Value = serde_json::from_str(&fs::read_to_string(mods.join("From Nexus/.pdx_loader.json")).unwrap()).unwrap();
    assert_eq!(about["url"], "https://www.nexusmods.com/crusaderkings3/mods/1");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_update_under_another_name_replaces_the_old_copy() {
    let dir = temp("site_update");
    let mods = dir.join("docs/mod");
    let paradox = sites::site("paradox_mods").unwrap();
    let sign = |folder: &str, says: &str, id: &str| {
        write(mods.join(folder).join("common/a.txt"), b"x");
        write(mods.join(format!("{folder}.mod")), b"name=\"x\"\n");
        let mut about = paradox.signature("ck3", &format!("https://mods.paradoxplaza.com/mods/{id}/Any"));
        about.extend([("folder", says.to_owned()), ("mod_file", format!("{says}.mod")), ("mod_id", id.to_owned())].map(|(k, v)| (k.to_owned(), json!(v))));
        signature::write(&mods.join(folder), about);
    };
    sign("Trees 1.0", "Trees 1.0", "77");
    sign("Trees 1.1", "Trees 1.1", "77");
    sign("My own trees", "Trees 1.0", "77");
    sign("Other", "Other", "78");
    let new = Installed { name: "Trees 1.1".into(), version: "1.1".into(), supported_version: String::new(), folder: "Trees 1.1".into(), file: "Trees 1.1.mod".into() };
    let result = remove_older(paradox.id, "77", &new, &mods);
    assert_eq!(result.replaced, [("Trees 1.0.mod".to_owned(), "Trees 1.1.mod".to_owned())]);
    assert!(result.left.is_empty() && !mods.join("Trees 1.0").exists() && !mods.join("Trees 1.0.mod").exists());
    for kept in ["Trees 1.1", "My own trees", "Other"] {
        assert!(mods.join(kept).is_dir() && mods.join(format!("{kept}.mod")).is_file(), "{kept}");
    }
    assert!(remove_older(paradox.id, "", &new, &mods).removed.is_empty());
    fs::remove_dir_all(dir).unwrap();
}
