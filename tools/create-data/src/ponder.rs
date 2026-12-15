//! Checks the committed Ponder storyboards (`tools/ponder-storyboards`) against the port's registry
//! and, where it is at hand, Create's jar.

use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

fn create() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../create")
}

fn storyboards() -> Value {
    let file = create().join("src/engine/src/ponder/storyboards.rs");
    let text = std::fs::read_to_string(file).unwrap();
    let json = text
        .split_once("r#\"")
        .unwrap()
        .1
        .rsplit_once("\"#")
        .unwrap()
        .0;
    serde_json::from_str(json).unwrap()
}

fn texts(v: &Value) -> impl Iterator<Item = &str> {
    v.as_array().unwrap().iter().filter_map(Value::as_str)
}

/// Every Create item Ponder is about, or whose tag lists it, is one the port has.
#[test]
fn ponder_s_items_are_the_port_s() {
    let data = storyboards();
    let horizon = create().join("data/create/horizon");
    let has = |id: &str| {
        id.strip_prefix("create:").is_none_or(|name| {
            ["item", "block"]
                .into_iter()
                .any(|kind| horizon.join(format!("{kind}/{name}.json")).is_file())
        })
    };
    for entry in ["tags", "scenes"] {
        for e in data[entry].as_array().unwrap() {
            let missing: Vec<&str> = texts(&e["items"]).filter(|id| !has(id)).collect();
            assert!(missing.is_empty(), "{}: {missing:?}", e["id"]);
        }
    }
}

/// Every block a scene places is one the port has.
#[test]
fn ponder_s_blocks_are_the_port_s() {
    let horizon = create().join("data/create/horizon/block");
    let data = storyboards();
    for scene in data["scenes"].as_array().unwrap() {
        for op in scene["ops"].as_array().unwrap() {
            if op[1] != "block" {
                continue;
            }
            if let Some(name) = op[3].as_str().unwrap().strip_prefix("create:") {
                let file = horizon.join(format!("{name}.json"));
                assert!(file.is_file(), "{}: create:{name}", scene["path"]);
            }
        }
    }
}

/// The jar holds every schematic and text the storyboards name.
#[test]
fn the_jar_has_ponder_s_schematics_and_texts() {
    let Some(jar) = crate::jar::at_hand() else {
        eprintln!("no Create jar at hand ($CREATE_JAR or the prepare cache): skipped");
        return;
    };
    let mut zip = zip::ZipArchive::new(std::fs::File::open(jar).unwrap()).unwrap();
    let mut lang = Vec::new();
    zip.by_name("assets/create/lang/en_us.json")
        .unwrap()
        .read_to_end(&mut lang)
        .unwrap();
    let lang: Value = serde_json::from_slice(&lang).unwrap();
    let mut missing = Vec::new();
    let data = storyboards();
    for tag in data["tags"].as_array().unwrap() {
        let key = format!("create.ponder.tag.{}", tag["id"].as_str().unwrap());
        missing.extend(
            [key.clone(), format!("{key}.description")]
                .into_iter()
                .filter(|k| lang.get(k).is_none()),
        );
    }
    for scene in data["scenes"].as_array().unwrap() {
        let path = format!(
            "assets/create/ponder/{}.nbt",
            scene["path"].as_str().unwrap()
        );
        if zip.by_name(&path).is_err() {
            missing.push(path);
        }
        let prefix = format!("create.ponder.{}", scene["key"].as_str().unwrap());
        let captions = scene["ops"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|op| op[1] == "caption")
            .filter_map(|op| op[2].as_str());
        missing.extend(
            captions
                .chain([format!("{prefix}.header").as_str()])
                .filter(|k| lang.get(k).is_none())
                .map(str::to_owned),
        );
    }
    assert!(missing.is_empty(), "{missing:#?}");
}
