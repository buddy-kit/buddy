use std::{env,fs,path::PathBuf};
fn main() {
    // Keep reviewable JSON in Git and only the compressed fixtures in the WASM.
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in ["ravenswatch-sun-wukong", "ravenswatch-snow-queen"] {
        let path = format!("fixtures/{name}.json");
        println!("cargo:rerun-if-changed={path}");
        let mut reader = flate2::read::GzEncoder::new(
            fs::File::open(path).unwrap(),
            flate2::Compression::default(),
        );
        let mut file = fs::File::create(out.join(format!("{name}.json.gz"))).unwrap();
        std::io::copy(&mut reader, &mut file).unwrap();
    }

    println!("cargo:rerun-if-env-changed=BUDDY_DEMO_ASSETS");
    let mut arms = String::new();
    let mut terrain = "None".to_owned();
    if let Some(dir) = env::var_os("BUDDY_DEMO_ASSETS").map(PathBuf::from) {
        println!("cargo:rerun-if-changed={}", dir.display());
        for kind in ["heroes", "items", "abilities"] {
            if let Ok(files) = fs::read_dir(dir.join(kind)) {
                let mut files: Vec<_> = files.flatten().collect(); files.sort_by_key(|e| e.file_name());
                for file in files {
                    let path = file.path();
                    if path.extension().and_then(|v| v.to_str()) != Some("png") { continue; }
                    let name = path.file_stem().unwrap().to_string_lossy();
                    if !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') { continue; }
                    arms.push_str(&format!("({kind:?}, {name:?}) => Some(include_bytes!({:?})),\n", path.to_string_lossy()));
                }
            }
        }
        let map = dir.join("terrain.jpg");
        if map.is_file() { terrain=format!("Some(include_bytes!({:?}))",map.to_string_lossy()); }
    }
    let source=format!("pub fn icon(kind: &str, name: &str) -> Option<&'static [u8]> {{ match (kind,name) {{ {arms} _=>None }} }}\npub fn terrain() -> Option<&'static [u8]> {{ {terrain} }}\n");
    fs::write(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("assets.rs"),source).unwrap();
}
