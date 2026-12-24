#![cfg(feature = "voice")]
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn exposes_only_the_read_only_clock() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_chameleon"))
        .arg("voice-clock")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for (i, name) in ["run_command", "clock"].into_iter().enumerate() {
        writeln!(input,"{}",json!({"jsonrpc":"2.0","id":i,"method":"tools/call","params":{"name":name,"arguments":{}}})).unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let results: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["result"]["isError"], true);
    assert_eq!(results[1]["result"]["isError"], false);
    assert_eq!(results[1]["result"]["content"][0]["text"].as_str().unwrap().len(), 5);
}
