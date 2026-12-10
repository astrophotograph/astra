fn main() {
    // Only libraries the daemon actually references end up in its DT_NEEDED
    // list; with the `daemon` profile's LTO that excludes the desktop stack.
    println!("cargo:rustc-link-arg-bin=astra_daemon=-Wl,--as-needed");
    tauri_build::build()
}
