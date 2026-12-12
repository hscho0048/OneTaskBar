use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

fn has_hangul(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c))
}

fn trimmed_char_count(text: &str) -> usize {
    text.trim_matches([' ', '\t', '\n']).chars().count()
}

fn verify_identical_key_sets(tables: &[(&str, &BTreeMap<String, String>)]) {
    let union: BTreeSet<&String> = tables.iter().flat_map(|(_, m)| m.keys()).collect();
    let mut diffs = Vec::new();
    for (lang, map) in tables {
        let missing: Vec<&str> = union
            .iter()
            .filter(|k| !map.contains_key(**k))
            .map(|k| k.as_str())
            .collect();
        if !missing.is_empty() {
            diffs.push(format!(
                "{lang} is missing {} key(s): {:?}",
                missing.len(),
                missing
            ));
        }
    }
    if !diffs.is_empty() {
        panic!("i18n key set mismatch across assets/i18n/*.json:\n{}", diffs.join("\n"));
    }
}

fn write_table(out: &mut BufWriter<File>, name: &str, entries: &BTreeMap<String, String>) {
    write!(
        out,
        "static {name}: phf::Map<&'static str, &'static str> = "
    )
    .unwrap();
    let mut map = phf_codegen::Map::new();
    for (k, v) in entries {
        map.entry(k.as_str(), &format!("{v:?}"));
    }
    writeln!(out, "{};", map.build()).unwrap();
}

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
    let i18n_dir = Path::new(&manifest_dir).join("../../assets/i18n");

    let ko_path = i18n_dir.join("ko.json");
    let en_path = i18n_dir.join("en.json");
    let ja_path = i18n_dir.join("ja.json");
    let zh_path = i18n_dir.join("zh.json");

    for p in [&ko_path, &en_path, &ja_path, &zh_path] {
        println!("cargo:rerun-if-changed={}", p.display());
    }

    let ko: BTreeMap<String, String> =
        serde_json::from_reader(File::open(&ko_path).unwrap()).unwrap();
    let en: BTreeMap<String, String> =
        serde_json::from_reader(File::open(&en_path).unwrap()).unwrap();
    let ja: BTreeMap<String, String> =
        serde_json::from_reader(File::open(&ja_path).unwrap()).unwrap();
    let zh: BTreeMap<String, String> =
        serde_json::from_reader(File::open(&zh_path).unwrap()).unwrap();

    verify_identical_key_sets(&[("ko", &ko), ("en", &en), ("ja", &ja), ("zh", &zh)]);

    let mut pieces: Vec<&str> = en
        .keys()
        .filter(|k| trimmed_char_count(k) >= 3 && has_hangul(k))
        .map(String::as_str)
        .collect();
    pieces.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then(a.cmp(b)));

    let out_dir = env::var("OUT_DIR").unwrap();
    let dest = Path::new(&out_dir).join("i18n_tables.rs");
    let mut out = BufWriter::new(File::create(dest).unwrap());

    write_table(&mut out, "EN_MAP", &en);
    write_table(&mut out, "JA_MAP", &ja);
    write_table(&mut out, "ZH_MAP", &zh);

    writeln!(out, "static PIECES: &[&str] = &[").unwrap();
    for p in pieces {
        writeln!(out, "    {p:?},").unwrap();
    }
    writeln!(out, "];").unwrap();
}
