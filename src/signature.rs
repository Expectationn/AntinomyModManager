//! `.pdx_loader.json`, kept in every mod folder the apps install. It says where the mod came from,
//! even if `installed_ll_mods.json` is lost.

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::pyjson::{dumps, Layout};
use crate::scan::{SIGNATURE_FILENAME, SIGNATURE_MAGIC};
use crate::workshop::read_text;

pub fn read(folder: &Path) -> Option<Map<String, Value>> {
    let text = read_text(&folder.join(SIGNATURE_FILENAME))?;
    match serde_json::from_str(&text) {
        Ok(Value::Object(map)) if map.get("signature").is_some_and(|s| s == SIGNATURE_MAGIC) => Some(map),
        _ => None,
    }
}

/// Mods work without one, so a failure is left for the next time.
pub fn write(folder: &Path, about: Map<String, Value>) {
    let mut all = Map::from_iter([("signature".into(), json!(SIGNATURE_MAGIC)), ("schema".into(), json!(1))]);
    all.extend(about.into_iter().filter(|(_, v)| !v.is_null()));
    let text = dumps(&Value::Object(all), Layout::Indent(2), false).replace('\n', "\r\n");
    let _ = std::fs::write(folder.join(SIGNATURE_FILENAME), text);
}
