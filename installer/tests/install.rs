//! Installs into a temporary folder, with shortcuts and a registry key of its own.

use std::fs;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::process::Command;

use antinomy_setup::{install, is_running, opens, same_path, uninstall, wait_until_closed, Place, APP, FILES, NAME};

fn place(name: &str) -> (PathBuf, Place) {
    let root = std::env::temp_dir().join(format!("antinomy setup {name} {}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let place = Place {
        folder: root.join("Programs").join(NAME),
        start_menu: root.join("menu"),
        desktop: root.join("desktop"),
        key: format!("Software\\AntinomySetupTest-{name}-{}", std::process::id()),
    };
    (root, place)
}

fn payload(text: &str, files: &[&str]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for name in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(format!("{text} {name}").as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn registry(place: &Place) -> String {
    let out = Command::new("reg").args(["query", &format!("HKCU\\{}", place.key)]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn installs_updates_and_removes() {
    let (root, place) = place("whole");
    install(&place, &payload("one", &FILES), true).unwrap();
    for name in FILES {
        assert_eq!(fs::read_to_string(place.folder.join(name)).unwrap(), format!("one {name}"));
    }
    let links = [place.start_menu.join(format!("{NAME}.lnk")), place.desktop.join(format!("{NAME}.lnk"))];
    assert!(links.iter().all(|l| l.is_file()));
    // Windows may have written the temporary folder's name in full
    assert!(links.iter().all(|l| opens(l).unwrap().ends_with(format!("{NAME}/{APP}"))));
    let entry = registry(&place);
    assert!(entry.contains("DisplayName") && entry.contains("uninstall.exe\" --quiet"), "{entry}");

    // An update replaces its own files, and leaves others alone
    fs::write(place.folder.join("mine.txt"), "mine").unwrap();
    install(&place, &payload("two", &FILES), false).unwrap();
    assert_eq!(fs::read_to_string(place.app()).unwrap(), format!("two {APP}"));
    assert!(!place.folder.join(".new").exists() && !place.folder.join(".old").exists());

    uninstall(&place).unwrap();
    let left: Vec<_> = fs::read_dir(&place.folder).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(left, ["mine.txt"]);
    assert!(links.iter().all(|l| !l.exists()));
    assert_eq!(registry(&place), "");
    // Once more, with nothing left to remove
    uninstall(&place).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn shortcuts_of_other_programs() {
    let (root, place) = place("links");
    let (_, mut older) = self::place("links");
    older.folder = root.join("older");
    install(&older, &payload("old", &FILES), true).unwrap();
    // Takes over a shortcut to the older app, without being asked for one
    install(&place, &payload("new", &FILES), false).unwrap();
    let desktop = place.desktop.join(format!("{NAME}.lnk"));
    assert!(opens(&desktop).is_some_and(|p| same_path(&p, &place.app())));
    // Removing the older one leaves it
    uninstall(&older).unwrap();
    assert!(desktop.is_file());
    uninstall(&place).unwrap();
    assert!(!desktop.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_failed_update_changes_nothing() {
    let (root, place) = place("failed");
    install(&place, &payload("one", &FILES), false).unwrap();
    let whole = |text: &str| FILES.iter().all(|f| fs::read_to_string(place.folder.join(f)).unwrap() == format!("{text} {f}"));

    assert!(install(&place, &payload("two", &FILES[..3]), false).unwrap_err().contains("incomplete"));
    assert!(install(&place, b"not a zip", false).unwrap_err().contains("damaged"));
    assert!(whole("one"));

    // The last file is in use, after the others were replaced already
    use std::os::windows::fs::OpenOptionsExt;
    let busy = fs::OpenOptions::new().read(true).share_mode(1).open(place.folder.join(FILES[5])).unwrap();
    assert!(install(&place, &payload("two", &FILES), false).is_err());
    assert!(whole("one"));
    drop(busy);

    // A read-only file produces ERROR_ACCESS_DENIED, not ERROR_SHARING_VIOLATION
    let mut perms = fs::metadata(place.app()).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(place.app(), perms).unwrap();
    assert!(!is_running(&place));
    let mut perms = fs::metadata(place.app()).unwrap().permissions();
    perms.set_readonly(false);
    fs::set_permissions(place.app(), perms).unwrap();

    // The app itself is running
    let running = fs::OpenOptions::new().read(true).share_mode(1).open(place.app()).unwrap();
    assert!(install(&place, &payload("two", &FILES), false).unwrap_err().contains("is open"));
    assert!(uninstall(&place).unwrap_err().contains("is open"));
    assert!(whole("one"));
    drop(running);

    install(&place, &payload("two", &FILES), false).unwrap();
    assert!(whole("two"));
    uninstall(&place).unwrap();
    assert!(!place.folder.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_update_waits_for_the_app_to_close() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Duration;
    let (root, place) = place("waits");
    install(&place, &payload("one", &FILES), false).unwrap();
    let running = fs::OpenOptions::new().read(true).share_mode(1).open(place.app()).unwrap();
    wait_until_closed(&place, Duration::from_millis(200));
    assert!(is_running(&place));
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        drop(running);
    });
    wait_until_closed(&place, Duration::from_secs(30));
    install(&place, &payload("two", &FILES), false).unwrap();
    uninstall(&place).unwrap();
    fs::remove_dir_all(root).unwrap();
}
