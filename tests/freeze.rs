//! Freezing and unfreezing Steam Workshop mods for campaign stability.

mod common;

use std::collections::HashSet;
use std::fs;

use antinomy::freeze::{self, is_freezable};
use antinomy::games::game;
use antinomy::load_order;
use antinomy::playsets::Playsets;
use antinomy::scan::{full_scan, scan_mod_directory, ModInfo, ScanTarget, Source, TrackedMods};
use common::{temp, write};
use serde_json::Value;

#[test]
fn freeze_isolates_campaign_from_steam_updates_and_unfreezes_cleanly() {
    let dir = temp("freeze_campaign");
    let data = dir.join("data");
    let mod_dir = data.join("mod");
    let ws_dir = dir.join("steamapps").join("workshop").join("content").join("3450310");
    let app_data = dir.join("AntinomyModManager");

    // Seed two Workshop mods: one EU5 metadata-style, one classic descriptor.mod with remote_file_id
    write(
        ws_dir.join("3601047146/.metadata/metadata.json"),
        br#"{"name":"EU5 AI Overhaul","version":"1.2.0","supported_game_version":"1.0.*"}"#,
    );
    write(ws_dir.join("3601047146/in_game/common/ai.txt"), b"version = 1_original\n");
    write(
        ws_dir.join("3609999999/descriptor.mod"),
        b"name=\"Classic Flag\"\nversion=\"2.0\"\nsupported_version=\"1.*\"\nremote_file_id=\"3609999999\"\n",
    );
    write(ws_dir.join("3609999999/common/flags.txt"), b"flag = original\n");

    let target = ScanTarget {
        game: "eu5",
        mod_dir: mod_dir.clone(),
        workshop_dir: ws_dir.to_string_lossy().into_owned(),
        steam_app_id: "3450310".into(),
        app_data: app_data.clone(),
    };
    let lib = full_scan(&target);
    let m1 = lib.get("ugc_3601047146.mod").expect("EU5 workshop mod scanned");
    let m2 = lib.get("ugc_3609999999.mod").expect("classic workshop mod scanned");
    assert!(is_freezable(m1) && is_freezable(m2));

    // Set up two playsets: "Campaign A" (active) and "Campaign B"
    let mut playsets = Playsets::load(&app_data, "eu5", None);
    playsets.create("Campaign A", None);
    playsets.add(&["ugc_3601047146.mod".into(), "ugc_3609999999.mod".into()]);
    playsets.set_enabled(false, |f| f == "ugc_3609999999.mod");

    // Freeze both into local snapshots
    let res = freeze::freeze_mods(&[m1.clone(), m2.clone()], "eu5", "Campaign A", &mod_dir).unwrap();
    assert_eq!(res.frozen.len(), 2);
    assert!(res.total_bytes > 0);

    // Swap in active playset preserving exact order and enabled state
    let swaps: Vec<(String, String)> = res.frozen.iter().map(|f| (f.original_file.clone(), f.frozen_file.clone())).collect();
    assert_eq!(playsets.replace_in_active(&swaps), 2);
    assert_eq!(playsets.enabled(), vec![res.frozen[0].frozen_file.clone()]);

    // Verify descriptor has no remote_file_id and points at mod/frozen_...
    let frozen_desc_2 = fs::read_to_string(mod_dir.join(&res.frozen[1].frozen_file)).unwrap();
    assert!(!frozen_desc_2.contains("remote_file_id"), "frozen .mod must strip remote_file_id: {frozen_desc_2}");
    assert!(frozen_desc_2.contains("path=\"mod/frozen_3609999999_"));
    let inner_desc_2 = fs::read_to_string(res.frozen[1].frozen_folder.join("descriptor.mod")).unwrap();
    assert!(!inner_desc_2.contains("remote_file_id"), "inner descriptor.mod must strip remote_file_id");

    // Simulate Steam auto-updating the live Workshop mod mid-campaign!
    write(ws_dir.join("3601047146/in_game/common/ai.txt"), b"version = 2_breaking_update\n");
    assert_eq!(
        fs::read_to_string(res.frozen[0].frozen_folder.join("in_game/common/ai.txt")).unwrap(),
        "version = 1_original\n"
    );

    // Re-scan: frozen mods must classify as Local with frozen_from = Some("ugc_...") and NOT freezable again
    let lib2 = full_scan(&target);
    let f1 = lib2.get(&res.frozen[0].frozen_file).expect("frozen mod rescanned");
    assert_eq!(f1.source, Source::Local);
    assert_eq!(f1.frozen_from.as_deref(), Some("ugc_3601047146.mod"));
    assert!(f1.is_path_valid);
    assert!(!is_freezable(f1));

    // Apply EU5 load order: playsets.json must point to the frozen local folder
    load_order::apply_named(game("eu5"), &data.to_string_lossy(), Some("Campaign A"), &playsets.enabled(), &lib2).unwrap();
    let eu5_json: Value = serde_json::from_str(&fs::read_to_string(data.join("playsets.json")).unwrap()).unwrap();
    let active_set = eu5_json["playsets"].as_array().unwrap().iter().find(|p| p["isActive"] == true).unwrap();
    let mod_path = active_set["orderedListMods"][0]["path"].as_str().unwrap();
    assert!(mod_path.contains("/mod/frozen_3601047146_") && mod_path.ends_with('/'), "EU5 playset should point to frozen folder: {mod_path}");

    // Freezing the same Workshop mod a second time for another campaign gets a distinct snapshot (_2)
    let res_second = freeze::freeze_mods(&[m1.clone()], "eu5", "Campaign B", &mod_dir).unwrap();
    assert_ne!(res_second.frozen[0].frozen_file, res.frozen[0].frozen_file);
    assert!(res_second.frozen[0].frozen_folder.is_dir());

    // Share res.frozen[1] in Campaign B so unfreezing Campaign A keeps res.frozen[1] on disk but deletes res.frozen[0]
    playsets.create("Campaign B", None);
    playsets.add(&[res.frozen[1].frozen_file.clone()]);
    playsets.set_active("Campaign A");
    let used_elsewhere = playsets.used_in_other_playsets();
    assert!(used_elsewhere.contains(&res.frozen[1].frozen_file.to_lowercase()));
    assert!(!used_elsewhere.contains(&res.frozen[0].frozen_file.to_lowercase()));

    let f2 = lib2.get(&res.frozen[1].frozen_file).unwrap().clone();
    let unfrozen = freeze::unfreeze_mods(&[f1.clone(), f2], &used_elsewhere, &mod_dir).unwrap();
    assert!(unfrozen.warnings.is_empty());
    assert_eq!(unfrozen.deleted_folders, 1);
    assert!(!res.frozen[0].frozen_folder.exists(), "unused frozen snapshot should be deleted");
    assert!(!mod_dir.join(&res.frozen[0].frozen_file).exists(), "unused frozen .mod should be deleted");
    assert!(res.frozen[1].frozen_folder.is_dir(), "shared frozen snapshot must stay on disk");

    playsets.replace_in_active(&unfrozen.restored);
    assert_eq!(playsets.enabled(), vec!["ugc_3601047146.mod"]);

    // Verify scan_mod_directory stays clean
    let after = scan_mod_directory(&mod_dir, &TrackedMods::default());
    assert!(after.iter().all(|m| m.filename != res.frozen[0].frozen_file));

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unfreeze_never_deletes_outside_mod_dir() {
    let dir = temp("freeze_guard");
    let mod_dir = dir.join("data/mod");
    let outside = dir.join("important_files");
    fs::create_dir_all(&mod_dir).unwrap();
    write(outside.join("keep.txt"), b"do not delete");

    let fake = ModInfo {
        filename: "frozen_escape.mod".into(),
        name: "Escape".into(),
        version: "1.0".into(),
        path: String::new(),
        supported_version: "Any".into(),
        remote_file_id: String::new(),
        archive: String::new(),
        full_path: outside.join("keep.txt"),
        is_path_valid: true,
        picture: String::new(),
        thumbnail_path: None,
        content_folder: Some(outside.clone()),
        source: Source::Local,
        frozen_from: Some("ugc_1.mod".into()),
    };

    let res = freeze::unfreeze_mods(&[fake], &HashSet::new(), &mod_dir).unwrap();
    assert_eq!(res.deleted_folders, 0);
    assert!(outside.join("keep.txt").is_file(), "files outside mod_dir must never be touched");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn format_bytes_human_readable() {
    assert_eq!(freeze::format_bytes(500), "500 B");
    assert_eq!(freeze::format_bytes(42 * 1024), "42 KB");
    assert_eq!(freeze::format_bytes(18 * 1024 * 1024), "18.0 MB");
    assert_eq!(freeze::format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
}
