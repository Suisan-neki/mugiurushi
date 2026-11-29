//! 外部依存の代用・箱の提案が、読取の要求と保存済みの読取記録の経路で返ることを、架空のデータで確かめる。
use mugiurushi::{
    reader::{self, ReaderRequest},
    understanding::{Store, UnderstandRequest},
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

const COMMIT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/stand_ins")
        .join(name);
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn propose(name: &str) -> Value {
    reader::read(ReaderRequest::StandIns {
        snapshot: fixture(name),
    })
    .unwrap()
}

fn dependencies(output: &Value) -> &Vec<Value> {
    output["result"]["dependencies"].as_array().unwrap()
}

#[test]
fn s3_is_proposed_as_substitute_with_sdk_environment_and_lines() {
    let output = propose("s3-app.json");
    assert_eq!(output["schema_version"], 1);
    assert_eq!(output["snapshot"]["commit"], COMMIT);
    let s3 = dependencies(&output)
        .iter()
        .find(|d| d["kind"] == "substitute")
        .expect("S3の代用の提案");
    assert_eq!(s3["switch"]["method"], "sdk_environment");
    let reference = &s3["references"][0];
    assert!(reference["path"].as_str().is_some_and(|p| !p.is_empty()));
    assert!(reference["line"].as_u64().is_some_and(|n| n > 0));
    let draft = &output["result"]["recipe_draft"];
    assert_eq!(draft["status"], "draft");
    assert!(
        !draft["containers"]["substitutes"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn hardcoded_endpoint_is_not_proposed_and_leaves_no_substitute_in_draft() {
    let output = propose("hardcoded.json");
    let deps = dependencies(&output);
    assert!(
        deps.iter()
            .any(|d| d["kind"] == "not_proposed" && d["switch"]["method"] == "hardcoded")
    );
    assert!(deps.iter().all(|d| d["kind"] != "substitute"));
    let draft = &output["result"]["recipe_draft"];
    assert_eq!(draft["status"], "draft");
    assert!(
        draft["containers"]["substitutes"]
            .as_array()
            .is_none_or(|a| a.is_empty())
    );
}

#[test]
fn request_json_is_read_and_snapshot_bodies_are_rejected() {
    let request: UnderstandRequest = serde_json::from_value(json!({
        "operation": "stand_ins",
        "repository": "example/s3-app",
        "commit": COMMIT,
    }))
    .unwrap();
    assert!(matches!(request, UnderstandRequest::StandIns { .. }));
    for extra in ["snapshot", "files"] {
        let rejected = serde_json::from_value::<UnderstandRequest>(json!({
            "operation": "stand_ins",
            "repository": "example/s3-app",
            "commit": COMMIT,
            extra: {},
        }));
        assert!(rejected.is_err(), "{extra} を受け付けてはならない");
    }
}

#[test]
fn stored_snapshot_is_used_and_unknown_commit_is_an_error() {
    let base = std::env::temp_dir().join(format!("eel-stand-ins-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(base.join("example/s3-app")).unwrap();
    fs::write(
        base.join(format!("example/s3-app/{COMMIT}.json")),
        serde_json::to_vec(&fixture("s3-app.json")).unwrap(),
    )
    .unwrap();
    let store = Store::new(base.clone()).unwrap();
    let output = store
        .handle(UnderstandRequest::StandIns {
            repository: "example/s3-app".into(),
            commit: COMMIT.into(),
        })
        .unwrap();
    assert!(
        dependencies(&output)
            .iter()
            .any(|d| d["kind"] == "substitute")
    );
    assert_eq!(output["result"]["recipe_draft"]["status"], "draft");
    let missing = store.handle(UnderstandRequest::StandIns {
        repository: "example/s3-app".into(),
        commit: "f".repeat(40),
    });
    assert!(missing.is_err());
    let _ = fs::remove_dir_all(&base);
}
