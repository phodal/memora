//! Semantic language registry aligned with entire-graph's 36 parser-backed languages.
use std::path::Path;
use tree_sitter::Language;

pub const SEMANTIC_LANGUAGES: &[&str] = &[
    "Bash",
    "C",
    "C#",
    "C++",
    "CUE",
    "Clojure",
    "ClojureScript",
    "Dart",
    "Elixir",
    "Erlang",
    "F#",
    "Go",
    "Groovy",
    "HCL",
    "Haskell",
    "Java",
    "JavaScript",
    "Julia",
    "Kotlin",
    "Lua",
    "OCaml",
    "Objective-C",
    "PHP",
    "Perl",
    "Protocol Buffers",
    "Python",
    "R",
    "Ruby",
    "Rust",
    "SQL",
    "Scala",
    "Swift",
    "TypeScript",
    "YAML",
    "Zig",
    "Zsh",
];

pub fn name(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    Some(match ext {
        "sh" | "bash" => "Bash",
        "zsh" => "Zsh",
        "c" | "h" => "C",
        "cs" => "C#",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => "C++",
        "cue" => "CUE",
        "clj" | "cljc" | "edn" => "Clojure",
        "cljs" => "ClojureScript",
        "dart" => "Dart",
        "ex" | "exs" => "Elixir",
        "erl" | "hrl" => "Erlang",
        "fs" | "fsi" | "fsx" => "F#",
        "go" => "Go",
        "groovy" | "gradle" => "Groovy",
        "hcl" | "tf" => "HCL",
        "hs" => "Haskell",
        "java" => "Java",
        "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
        "jl" => "Julia",
        "kt" | "kts" => "Kotlin",
        "lua" => "Lua",
        "ml" | "mli" => "OCaml",
        "m" | "mm" => "Objective-C",
        "php" => "PHP",
        "pl" | "pm" => "Perl",
        "proto" => "Protocol Buffers",
        "py" => "Python",
        "r" => "R",
        "rb" => "Ruby",
        "rs" => "Rust",
        "sql" => "SQL",
        "scala" | "sc" => "Scala",
        "swift" => "Swift",
        "ts" | "mts" | "cts" | "tsx" => "TypeScript",
        "yaml" | "yml" => "YAML",
        "zig" => "Zig",
        _ => return None,
    })
}

pub fn grammar(path: &Path) -> Option<Language> {
    let ext = path.extension()?.to_str()?;
    Some(match ext {
        "rs" => tree_sitter_rust::LANGUAGE.into(),
        "js" | "jsx" | "cjs" | "mjs" => tree_sitter_javascript::LANGUAGE.into(),
        "ts" | "mts" | "cts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "py" => tree_sitter_python::LANGUAGE.into(),
        "sh" | "bash" => tree_sitter_bash::LANGUAGE.into(),
        "zsh" => tree_sitter_zsh::LANGUAGE.into(),
        "c" | "h" => tree_sitter_c::LANGUAGE.into(),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => tree_sitter_cpp::LANGUAGE.into(),
        "cs" => tree_sitter_c_sharp::LANGUAGE.into(),
        "clj" | "cljs" | "cljc" | "edn" => tree_sitter_clojure::LANGUAGE.into(),
        "dart" => tree_sitter_dart::LANGUAGE.into(),
        "ex" | "exs" => tree_sitter_elixir::LANGUAGE.into(),
        "erl" | "hrl" => tree_sitter_erlang::LANGUAGE.into(),
        "fs" | "fsi" | "fsx" => tree_sitter_fsharp::LANGUAGE_FSHARP.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        "groovy" | "gradle" => tree_sitter_groovy::LANGUAGE.into(),
        "hcl" | "tf" => tree_sitter_hcl::LANGUAGE.into(),
        "hs" => tree_sitter_haskell::LANGUAGE.into(),
        "java" => tree_sitter_java::LANGUAGE.into(),
        "jl" => tree_sitter_julia::LANGUAGE.into(),
        "kt" | "kts" => tree_sitter_kotlin_ng::LANGUAGE.into(),
        "lua" => tree_sitter_lua::LANGUAGE.into(),
        "ml" => tree_sitter_ocaml::LANGUAGE_OCAML.into(),
        "mli" => tree_sitter_ocaml::LANGUAGE_OCAML_INTERFACE.into(),
        "m" | "mm" => tree_sitter_objc::LANGUAGE.into(),
        "php" => tree_sitter_php::LANGUAGE_PHP.into(),
        "proto" => tree_sitter_proto::LANGUAGE.into(),
        "r" => tree_sitter_r::LANGUAGE.into(),
        "rb" => tree_sitter_ruby::LANGUAGE.into(),
        "sql" => tree_sitter_sequel::LANGUAGE.into(),
        "scala" | "sc" => tree_sitter_scala::LANGUAGE.into(),
        "swift" => tree_sitter_swift::LANGUAGE.into(),
        "yaml" | "yml" => tree_sitter_yaml::LANGUAGE.into(),
        "zig" => tree_sitter_zig::LANGUAGE.into(),
        "cue" => crate::vendored::cue(),
        "pl" | "pm" => crate::vendored::perl(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn semantic_languages_extract_symbols() {
        let cases = [
            ("a.sh", "greet() { echo hi; }\nmain() { greet; }\n"),
            ("a.zsh", "greet() { echo hi; }\nmain() { greet; }\n"),
            (
                "a.c",
                "int greet(void) { return 1; }\nint main(void) { return greet(); }\n",
            ),
            (
                "a.cpp",
                "int greet() { return 1; }\nint main() { return greet(); }\n",
            ),
            (
                "a.cs",
                "class Greeter { int Greet() { return 1; } int Main() { return Greet(); } }\n",
            ),
            ("a.cue", "greet: \"hi\"\n"),
            ("a.clj", "(defn greet [x] x)\n(defn run [] (greet 1))\n"),
            ("a.cljs", "(defn greet [x] x)\n(defn run [] (greet 1))\n"),
            (
                "a.dart",
                "int greet() { return 1; }\nint main() { return greet(); }\n",
            ),
            (
                "a.ex",
                "defmodule Greeter do\n  def greet(x), do: x\n  def run(), do: greet(1)\nend\n",
            ),
            (
                "a.erl",
                "-module(greeter).\n-export([greet/1, run/0]).\ngreet(X) -> X.\nrun() -> greet(1).\n",
            ),
            ("a.fs", "let greet x = x\n"),
            (
                "a.go",
                "package main\nfunc greet() int { return 1 }\nfunc main() { greet() }\n",
            ),
            (
                "a.groovy",
                "int greet() { return 1 }\nint main() { return greet() }\n",
            ),
            ("a.hcl", "variable \"greet\" { default = \"hi\" }\n"),
            ("a.hs", "greet x = x\n"),
            (
                "a.java",
                "class Greeter { int greet() { return 1; } int run() { return greet(); } }\n",
            ),
            ("a.jl", "greet(x) = x\nrun() = greet(1)\n"),
            (
                "a.kt",
                "fun greet(): Int { return 1 }\nfun main() { greet() }\n",
            ),
            (
                "a.lua",
                "function greet(x) return x end\nfunction run() return greet(1) end\n",
            ),
            ("a.ml", "let greet x = x\n"),
            (
                "a.m",
                "@implementation Greeter\n- (int)greet { return 1; }\n- (int)run { return [self greet]; }\n@end\n",
            ),
            (
                "a.php",
                "<?php function greet($x) { return $x; }\nfunction run() { return greet(1); }\n",
            ),
            ("a.pl", "sub greet { return 1; }\n"),
            (
                "a.proto",
                "syntax = \"proto3\";\nmessage Greeter { string name = 1; }\n",
            ),
            ("a.r", "greet <- function(x) x\n"),
            (
                "a.rb",
                "def greet(x)\n  x\nend\ndef run()\n  greet(1)\nend\n",
            ),
            ("a.sql", "CREATE TABLE greet (id INT);\n"),
            (
                "a.scala",
                "object Greeter { def greet(x: Int) = x\ndef run() = greet(1) }\n",
            ),
            (
                "a.swift",
                "func greet() -> Int { return 1 }\nfunc run() -> Int { return greet() }\n",
            ),
            ("a.yaml", "greet: hi\n"),
            (
                "a.zig",
                "fn greet() i32 { return 1; }\nfn run() i32 { return greet(); }\n",
            ),
            ("a.rs", "fn greet() {}\nfn run() { greet(); }\n"),
            (
                "a.py",
                "def greet():\n    return 1\ndef run():\n    return greet()\n",
            ),
            (
                "a.js",
                "function greet() { return 1; }\nfunction run() { return greet(); }\n",
            ),
            (
                "a.ts",
                "function greet(): number { return 1; }\nfunction run(): number { return greet(); }\n",
            ),
        ];
        let mut missing = Vec::new();
        for (path, src) in cases {
            let language = grammar(Path::new(path)).unwrap_or_else(|| panic!("grammar {path}"));
            let extended = !matches!(
                name(Path::new(path)),
                Some("Rust" | "JavaScript" | "TypeScript" | "Python")
            );
            let (symbols, _) = crate::parse::extract_with(language, src, extended).unwrap();
            let calls: usize = symbols.iter().map(|symbol| symbol.calls.len()).sum();
            let expects_call = src.contains("greet(")
                || src.contains("Greet()")
                || src.contains("(greet ")
                || src.contains("greet;")
                || path.ends_with(".sh")
                || path.ends_with(".zsh");
            if expects_call && calls == 0 {
                missing.push(path);
            }
            let expect =
                if path.ends_with(".cs") || path.ends_with(".scala") || path.ends_with(".proto") {
                    "greeter"
                } else {
                    "greet"
                };
            if !symbols.iter().any(|s| {
                s.name.eq_ignore_ascii_case(expect) || s.name.to_ascii_lowercase().contains(expect)
            }) {
                missing.push(path);
            }
        }
        assert!(missing.is_empty(), "no symbols: {missing:?}");
        assert_eq!(SEMANTIC_LANGUAGES.len(), 36);
    }
}
