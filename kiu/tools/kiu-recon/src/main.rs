//! Reviewable USA annotations over the existing funclist inventory.
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
    process::ExitCode,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Database {
    schema: u32,
    title: String,
    functions: Vec<Function>,
}

#[derive(Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord, Copy, Clone)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Identified,
    Analyzed,
    Typed,
    Reconstructed,
    BehaviorVerified,
    Active,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Confidence {
    Low,
    Medium,
    High,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Function {
    entry: String,
    mode: String,
    name: String,
    subsystem: String,
    stage: Stage,
    confidence: Confidence,
    finding: String,
    #[serde(default)]
    calls: Vec<String>,
    implementation: Option<String>,
    verification: Option<String>,
}

fn inventory(text: &str) -> Result<BTreeMap<&str, &str>, String> {
    let mut entries = BTreeMap::new();
    for (i, row) in text.lines().enumerate() {
        let mut fields = row.split_whitespace();
        let entry = fields.next().unwrap_or_default();
        let mode = fields.next().unwrap_or_default();
        if entry.len() != 8
            || !entry
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
            || !matches!(mode, "arm" | "thumb")
            || fields.next().is_some()
            || entries.insert(entry, mode).is_some()
        {
            return Err(format!("invalid or duplicate inventory line {}", i + 1));
        }
    }
    if entries.is_empty() {
        return Err("empty inventory".into());
    }
    Ok(entries)
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'_' || b.is_ascii_digit())
}

impl Database {
    fn validate(&self, entries: &BTreeMap<&str, &str>, findings: &str) -> Result<(), String> {
        if self.schema != 1 || self.title != "0004000000030100" {
            return Err("expected schema 1 and USA title".into());
        }
        let mut names = BTreeSet::new();
        let mut addresses = BTreeSet::new();
        let sections: BTreeMap<_, _> = findings
            .split("\n## ")
            .filter_map(|s| s.split_once('\n'))
            .collect();
        for f in &self.functions {
            if entries.get(f.entry.as_str()).copied() != Some(f.mode.as_str()) {
                return Err(format!("{}: unknown entry or incorrect mode", f.entry));
            }
            if !identifier(&f.name)
                || !identifier(&f.subsystem)
                || !names.insert(&f.name)
                || !addresses.insert(&f.entry)
            {
                return Err(format!(
                    "{}: invalid identifier or duplicate name/entry",
                    f.name
                ));
            }
            if !sections
                .get(f.finding.as_str())
                .is_some_and(|s| s.contains(&format!("0x{}", f.entry)))
            {
                return Err(format!("{}: missing FINDINGS section or address", f.name));
            }
            for (start, field, value) in [
                (Stage::Reconstructed, "implementation", &f.implementation),
                (Stage::BehaviorVerified, "verification", &f.verification),
            ] {
                if f.stage >= start && value.as_deref().is_none_or(|s| s.trim().is_empty()) {
                    return Err(format!("{} requires {field}", f.name));
                }
            }
        }
        for f in &self.functions {
            let mut seen = BTreeSet::new();
            for call in &f.calls {
                if !names.contains(call) || !seen.insert(call) {
                    return Err(format!("{}: unknown or duplicate callee {call}", f.name));
                }
            }
        }
        Ok(())
    }
}

fn run() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |p: &str| fs::read_to_string(root.join(p)).map_err(|e| format!("{p}: {e}"));
    let list = read("analysis/functions.txt")?;
    let entries = inventory(&list)?;
    let mut db: Database =
        serde_json::from_str(&read("reconstruction/usa.json")?).map_err(|e| e.to_string())?;
    db.validate(
        &entries,
        &read("analysis/FINDINGS.md")?.replace("\r\n", "\n"),
    )?;
    db.functions.sort_by(|a, b| a.entry.cmp(&b.entry));
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd] if cmd == "check" => println!(
            "OK: {} entries, {} annotations",
            entries.len(),
            db.functions.len()
        ),
        [cmd] if cmd == "report" => {
            println!(
                "USA entries: {}\nUnannotated: {}",
                entries.len(),
                entries.len() - db.functions.len()
            );
            let mut counts = BTreeMap::new();
            for f in &db.functions {
                *counts.entry((&f.subsystem, f.stage)).or_insert(0usize) += 1;
            }
            for ((subsystem, stage), count) in counts {
                println!("{subsystem} {stage:?}: {count}");
            }
            println!(
                "Verified or active: {}",
                db.functions
                    .iter()
                    .filter(|f| f.stage >= Stage::BehaviorVerified)
                    .count()
            );
        }
        [cmd, key] if cmd == "show" => {
            let addr = key.trim_start_matches("0x").to_ascii_uppercase();
            if let Some(f) = db
                .functions
                .iter()
                .find(|f| f.name == *key || f.entry == addr)
            {
                println!(
                    "{} {} {} ({})\n{:?}, {:?} confidence\nFINDINGS.md / {}\nCalls: {}",
                    f.entry,
                    f.mode,
                    f.name,
                    f.subsystem,
                    f.stage,
                    f.confidence,
                    f.finding,
                    f.calls.join(", ")
                );
                for note in [&f.implementation, &f.verification].into_iter().flatten() {
                    println!("{note}");
                }
            } else if let Some(mode) = entries.get(addr.as_str()) {
                println!("{addr} {mode} Unannotated");
            } else {
                return Err(format!("unknown function {key}"));
            }
        }
        [cmd] if cmd == "dot" => {
            println!("digraph calls {{");
            for f in &db.functions {
                println!("  \"{}\";", f.name);
                for call in &f.calls {
                    println!("  \"{}\" -> \"{call}\";", f.name);
                }
            }
            println!("}}");
        }
        [cmd] if cmd == "symbols" => {
            println!("entry\tmode\tname");
            for f in &db.functions {
                println!("{}\t{}\t{}", f.entry, f.mode, f.name);
            }
        }
        _ => {
            return Err(
                "usage: kiu-recon check | report | show NAME_OR_ENTRY | dot | symbols".into(),
            )
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn validate(change: impl FnOnce(&mut Database)) -> Result<(), String> {
        let mut db: Database = serde_json::from_str(
            r#"{
            "schema": 1, "title": "0004000000030100",
            "functions": [
                {"entry":"00001000","mode":"arm","name":"first","subsystem":"test",
                 "stage":"identified","confidence":"low","finding":"Sample"},
                {"entry":"00001004","mode":"thumb","name":"second","subsystem":"test",
                 "stage":"identified","confidence":"low","finding":"Sample","calls":["first"]}
            ]
        }"#,
        )
        .unwrap();
        change(&mut db);
        db.validate(
            &inventory("00001000 arm\n00001004 thumb")?,
            "# Notes\n## Sample\n0x00001000 and 0x00001004",
        )
    }

    #[test]
    fn checked_in_evidence() {
        let db: Database =
            serde_json::from_str(include_str!("../../../reconstruction/usa.json")).unwrap();
        db.validate(
            &inventory(include_str!("../../../analysis/functions.txt")).unwrap(),
            &include_str!("../../../analysis/FINDINGS.md").replace("\r\n", "\n"),
        )
        .unwrap();
    }

    #[test]
    fn verified_record_with_references() {
        validate(|d| {
            let f = &mut d.functions[0];
            f.stage = Stage::BehaviorVerified;
            f.implementation = Some("src/sample.rs".into());
            f.verification = Some("sample replay".into());
        })
        .unwrap();
    }

    #[test]
    fn rejects_bad_inventory() {
        for text in ["", "12345678 x", "12345678 arm\n12345678 thumb", "bad arm"] {
            assert!(inventory(text).is_err());
        }
    }
    #[test]
    fn rejects_drift() {
        assert!(validate(|d| d.functions[0].mode = "thumb".into()).is_err());
        assert!(validate(|d| d.functions[0].finding.clear()).is_err());
        assert!(validate(|d| d.functions[0].calls.push("missing".into())).is_err());
        assert!(validate(|d| d.functions[1].name = d.functions[0].name.clone()).is_err());
    }
    #[test]
    fn requires_evidence_to_promote() {
        assert!(validate(|d| d.functions[0].stage = Stage::Reconstructed)
            .unwrap_err()
            .contains("implementation"));
        assert!(validate(|d| {
            d.functions[0].stage = Stage::Active;
            d.functions[0].implementation = Some("path".into());
        })
        .unwrap_err()
        .contains("verification"));
    }
}
