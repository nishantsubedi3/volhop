fn main() {
    println!("cargo::rustc-check-cfg=cfg(has_system_opus)");
    println!("cargo::rerun-if-changed=build.rs");

    match pkg_config::Config::new()
        .atleast_version("1.3")
        .probe("opus")
    {
        Ok(_) => {
            println!("cargo::rustc-cfg=has_system_opus");
        }
        Err(err) => {
            println!("cargo::warning=system libopus not found ({err}); building stub OpusCodec fallback");
        }
    }
}
