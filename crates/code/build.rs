fn main() {
    compile("perl", "tree-sitter-perl");
    compile("cue", "tree-sitter-cue");
}

fn compile(dir: &str, lib: &str) {
    let src = std::path::Path::new("vendor").join(dir);
    let mut build = cc::Build::new();
    build
        .std("c11")
        .include(&src)
        .flag_if_supported("-Wno-unused-value")
        .file(src.join("parser.c"))
        .file(src.join("scanner.c"));
    println!("cargo:rerun-if-changed={}", src.join("parser.c").display());
    println!("cargo:rerun-if-changed={}", src.join("scanner.c").display());
    build.compile(lib);
}
