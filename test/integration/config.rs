//! `agt config show` and `agt config check`.

use std::process::Output;

use serde_json::Value;

use crate::support::{Env, OutputText};

fn config(env: &Env, args: &[&str]) -> Output {
    env.bin(&env.repo)
        .arg("config")
        .args(args)
        .output()
        .unwrap()
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{}", output.stdout_text()))
}

fn source<'a>(shown: &'a Value, key: &str) -> Option<&'a str> {
    shown["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["key"] == key)
        .map(|setting| setting["file"].as_str().unwrap())
}

#[test]
fn show_names_the_file_each_value_came_from() {
    let env = Env::new();
    env.write_config("[sync]\npush = \"manual\"\npull = \"auto\"\n");
    env.write_repo_config("[sync]\npull = \"manual\"\n");
    let output = config(&env, &["show"]);
    assert!(output.status.success(), "{}", output.stderr_text());
    let shown = json(&output);
    let global = env.path("config").join("agt").join("config.toml");
    let repo = env.repo.join(".config").join("agt.toml");
    assert_eq!(source(&shown, "sync.push"), global.to_str());
    assert_eq!(source(&shown, "sync.pull"), repo.to_str());
    assert_eq!(shown["count"], 2);
}

#[test]
fn a_repository_push_below_the_global_one_shows_the_global_file() {
    let env = Env::new();
    env.write_config("[sync]\npush = \"manual\"\n");
    env.write_repo_config("[sync]\npush = \"off\"\n");
    let shown = json(&config(&env, &["show"]));
    let global = env.path("config").join("agt").join("config.toml");
    assert_eq!(source(&shown, "sync.push"), global.to_str());
    let value = &shown["settings"][0]["value"];
    assert_eq!(value, "manual");
}

#[test]
fn check_passes_valid_files() {
    let env = Env::new();
    env.write_repo_config("[sync]\npull = \"manual\"\n");
    let output = config(&env, &["check"]);
    assert_eq!(output.status.code(), Some(0), "{}", output.stderr_text());
    let checked = json(&output);
    assert_eq!(checked["ok"], true);
    assert_eq!(checked["files"].as_array().unwrap().len(), 3);
}

#[test]
fn check_names_the_file_and_key_of_a_problem() {
    let env = Env::new();
    env.write_repo_config("[sync]\npush = \"sometimes\"\nbogus = 1\n");
    let output = config(&env, &["check"]);
    assert_eq!(output.status.code(), Some(1));
    let checked = json(&output);
    assert_eq!(checked["ok"], false);
    let repo = checked["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["name"] == "repo")
        .unwrap();
    let error = repo["error"].as_str().unwrap();
    assert!(
        error.contains("agt.toml") && error.contains("push"),
        "{error}"
    );
    assert_eq!(checked["files"][0]["ok"], true);
}

#[test]
fn check_names_the_key_of_a_value_of_the_wrong_type() {
    let env = Env::new();
    env.write_repo_config("[[tracker]]\nforge = 5\n");
    let output = config(&env, &["check"]);
    assert_eq!(output.status.code(), Some(1));
    let checked = json(&output);
    let error = checked["files"][1]["error"].as_str().unwrap();
    assert!(
        error.contains("agt.toml") && error.contains("forge = 5"),
        "{error}"
    );
}

#[test]
fn check_refuses_a_removed_key_in_the_global_file() {
    let env = Env::new();
    env.write_config("[sync]\nauto_push = true\n");
    let output = config(&env, &["check"]);
    assert_eq!(output.status.code(), Some(1));
    let error = json(&output)["files"][0]["error"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        error.contains("auto_push") && error.contains("config.toml"),
        "{error}"
    );
}
