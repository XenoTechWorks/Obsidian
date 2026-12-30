//! Compiles WGSL shaders to SPIR-V with naga (pure Rust, no system shader
//! compiler needed). Output lands in OUT_DIR and is embedded with include_bytes!.

use std::path::PathBuf;

const SHADERS: &[&str] = &["terrain", "sky", "composite", "hud"];

fn main() {
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    for name in SHADERS {
        let src_path = format!("shaders/{name}.wgsl");
        println!("cargo:rerun-if-changed={src_path}");
        println!("cargo:rerun-if-changed=shaders/common.wgsl");
        // Every shader starts with the shared definitions.
        let src = std::fs::read_to_string("shaders/common.wgsl").unwrap() + &std::fs::read_to_string(&src_path).unwrap();
        let module = naga::front::wgsl::parse_str(&src).unwrap_or_else(|e| panic!("{}", e.emit_to_string_with_path(&src, &src_path)));
        let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::IMMEDIATES)
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string_with_path(&src, &src_path)));
        // The projection matrix already flips Y for Vulkan, so naga must not.
        let options = naga::back::spv::Options { flags: naga::back::spv::WriterFlags::empty(), ..Default::default() };
        let words = naga::back::spv::write_vec(&module, &info, &options, None).unwrap();
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        std::fs::write(out.join(format!("{name}.spv")), bytes).unwrap();
    }
}
