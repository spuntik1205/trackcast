//! Every text passed to `t` or `tf` must have a Czech translation.

use std::{fs, path::Path};
use trackcast_core::i18n::czech;

fn collect(folder: &Path, texts: &mut Vec<String>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, texts);
        } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("i18n.rs") {
            let source = fs::read_to_string(&path).unwrap();
            for call in ["t(", "tf("] {
                for (at, _) in source.match_indices(call) {
                    let before = source[..at].chars().next_back();
                    let is_other = before.is_some_and(|c| c.is_alphanumeric() || "_!.".contains(c));
                    let argument = source[at + call.len()..].trim_start();
                    if let (false, Some(text)) = (is_other, argument.strip_prefix('"')) {
                        texts.push(text[..text.find('"').unwrap()].to_string());
                    }
                }
            }
        }
    }
}

#[test]
fn all_texts_are_translated() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut texts = Vec::new();
    collect(&crates.join("app/src"), &mut texts);
    collect(&crates.join("core/src"), &mut texts);
    assert!(texts.len() > 150, "found only {}", texts.len());
    let missing: Vec<_> = texts.iter().filter(|text| czech(text).is_none()).collect();
    assert!(missing.is_empty(), "{missing:#?}");
}
