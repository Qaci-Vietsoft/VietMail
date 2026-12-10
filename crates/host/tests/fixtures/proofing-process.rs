//! Standalone test executable for the proofing subprocess protocol.

use std::io::{Read, Write};
use std::time::Duration;

fn main() {
    let mut request = String::new();
    std::io::stdin().read_to_string(&mut request).unwrap();
    assert!(request.starts_with(r#"{"locale":"vi-VN","text":"#));
    if request.contains("STALL") {
        std::thread::sleep(Duration::from_secs(20));
    }
    if request.contains("EXIT_NONZERO") {
        std::process::exit(7);
    }
    if request.contains("OVERSIZED") {
        std::io::stdout().write_all(&vec![b' '; 256 * 1024 + 1]).unwrap();
        return;
    }
    if request.contains("MALFORMED") {
        print!("{{");
    } else if request.contains("ngừoi quyêt") {
        print!(
            "{}",
            r#"{"offset_unit":"unicode_scalars","diagnostics":[
          {"span":{"start":0,"end":5},"tier":"typo","suggestions":["người"]},
          {"span":{"start":6,"end":11},"tier":"tone_diacritic","suggestions":["quyết"]},
          {"span":{"start":0,"end":11},"tier":"grammar_style","suggestions":["người quyết định"]}]}"#
        );
    } else {
        print!("{}", r#"{"diagnostics":[]}"#);
    }
}
