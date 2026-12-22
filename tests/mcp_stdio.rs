// SPDX-License-Identifier: BSD-3-Clause
//! T1310: the MCP stdio loop survives oversize, non-UTF-8 and CRLF lines.
use aeon::mcp::{MAX_LINE, PARSE_ERROR, serve};
use serde_json::Value;
use std::io::BufReader;
use std::path::Path;

fn run(input: &[u8]) -> Vec<Value> {
    run_with(input, 8192)
}

fn run_with(input: &[u8], cap: usize) -> Vec<Value> {
    let mut out = Vec::new();
    serve(
        Path::new("."),
        BufReader::with_capacity(cap, input),
        &mut out,
    )
    .unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn ping(id: u64) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping"}}"#)
}

fn is_parse_error(v: &Value) -> bool {
    v["error"]["code"] == PARSE_ERROR && v["id"].is_null()
}

/// A valid ping padded with trailing spaces to exactly `len` bytes.
fn padded_ping(id: u64, len: usize) -> Vec<u8> {
    let mut line = ping(id).into_bytes();
    line.resize(len, b' ');
    line
}

#[test]
fn oversize_line_gets_a_parse_error_and_serving_goes_on() {
    for cap in [16, 4096, 65536] {
        let mut input = vec![b'x'; MAX_LINE * 2 + 7];
        input.push(b'\n');
        input.extend(ping(41).bytes());
        input.push(b'\n');
        let out = run_with(&input, cap);
        assert_eq!(out.len(), 2, "cap {cap}");
        assert!(is_parse_error(&out[0]));
        assert_eq!(out[1]["id"], 41);
        assert!(out[1]["result"].is_object());
    }
}

#[test]
fn the_cap_is_exact() {
    for (len, ok) in [
        (MAX_LINE - 1, true),
        (MAX_LINE, true),
        (MAX_LINE + 1, false),
    ] {
        let mut input = padded_ping(3, len);
        input.extend(b"\r\n");
        input.extend(ping(4).bytes());
        let out = run(&input);
        assert_eq!(out.len(), 2, "len {len}");
        if ok {
            assert_eq!(out[0]["id"], 3, "len {len}");
        } else {
            assert!(is_parse_error(&out[0]), "len {len}");
        }
        assert_eq!(out[1]["id"], 4);
    }
}

#[test]
fn invalid_utf8_gets_a_parse_error_and_serving_goes_on() {
    let mut input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"\xff\xfe\"}\n".to_vec();
    input.extend(ping(9).bytes());
    input.push(b'\n');
    let out = run(&input);
    assert_eq!(out.len(), 2);
    assert!(is_parse_error(&out[0]));
    assert_eq!(out[1]["id"], 9);
}

#[test]
fn crlf_blank_lines_last_line_and_notifications() {
    let input = format!(
        "\r\n{}\r\n   \n{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}}\r\n\n{}",
        ping(5),
        ping(6)
    );
    let out = run(input.as_bytes());
    let ids: Vec<_> = out.iter().map(|v| v["id"].clone()).collect();
    assert_eq!(ids, [5, 6]);
    assert!(out.iter().all(|v| v["result"].is_object()));
}

#[test]
fn empty_input_and_lone_cr() {
    assert!(run(b"").is_empty());
    assert!(run(b"\r").is_empty());
    assert!(run(b"\n\r\n").is_empty());
}
