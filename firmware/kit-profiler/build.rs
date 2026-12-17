// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;

fn main() {
    let firmware_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .parent()
        .unwrap()
        .to_path_buf();
    println!("cargo:rustc-link-search={}", firmware_dir.display());
    println!("cargo:rerun-if-changed=../memory.x");
}
