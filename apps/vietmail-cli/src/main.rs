//! `vietmail-cli`: headless composition root (task 6.1). Until then it only reports its version.
#![forbid(unsafe_code)]

fn main() {
    println!("vietmail-cli {}", env!("CARGO_PKG_VERSION"));
}
