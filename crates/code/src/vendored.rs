//! Perl and CUE grammars compiled from vendored MIT parser sources.
use tree_sitter::Language;
use tree_sitter_language::LanguageFn;

unsafe extern "C" {
    fn tree_sitter_perl() -> *const ();
    fn tree_sitter_cue() -> *const ();
}

pub fn perl() -> Language {
    Language::new(unsafe { LanguageFn::from_raw(tree_sitter_perl) })
}

pub fn cue() -> Language {
    Language::new(unsafe { LanguageFn::from_raw(tree_sitter_cue) })
}
