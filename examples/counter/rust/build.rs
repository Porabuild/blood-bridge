//! With `--features live`, generates the bindings and builds the `counter_demo` Blood module.

use blood_bridge_build::{Bindgen, Module};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_LIVE").is_none() {
        return;
    }
    Module::new("counter_demo")
        .workspace("../../..")
        .bindgen(
            Bindgen::new("../schema.json")
                .blood_out("../blood/protocol_gen.blood")
                .exports_out("../blood/exports_gen.blood")
                .rust_out("src/protocol_gen.rs"),
        )
        .build();
}
