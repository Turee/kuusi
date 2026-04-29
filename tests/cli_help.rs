use assert_cmd::Command;
use predicates::prelude::*;

fn kuusi() -> Command {
    Command::cargo_bin("kuusi").expect("kuusi binary should build")
}

#[test]
fn root_help_advertises_index_without_override_flags() {
    let forbidden_flags = ["--config", "--api-key", "--model", "--root", "--path"];

    let output = kuusi()
        .arg("--help")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).expect("help output should be UTF-8");

    assert!(
        stdout.contains("index"),
        "root help should advertise the index subcommand: {stdout}"
    );
    for flag in forbidden_flags {
        assert!(
            !stdout.contains(flag),
            "root help must not advertise {flag}: {stdout}"
        );
    }
}

#[test]
fn index_help_is_argument_free_and_has_no_override_flags() {
    let forbidden_flags = ["--config", "--api-key", "--model", "--root", "--path"];

    let output = kuusi()
        .args(["index", "--help"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).expect("help output should be UTF-8");

    for flag in forbidden_flags {
        assert!(
            !stdout.contains(flag),
            "index help must not advertise {flag}: {stdout}"
        );
    }
}

#[test]
fn unknown_override_flags_are_rejected() {
    kuusi()
        .args(["--config", "/tmp/kuusi.json", "index"])
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("unexpected argument '--config'")
                .or(predicate::str::contains("unrecognized option '--config'")),
        );
}

#[test]
fn index_rejects_positional_arguments() {
    kuusi()
        .args(["index", "/tmp/project"])
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("unexpected argument '/tmp/project'").or(
                predicate::str::contains("unrecognized subcommand '/tmp/project'"),
            ),
        );
}
