//! Relation and change provenance derived from existing resolution metadata.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provenance {
    Extracted,
    Inferred,
    Ambiguous,
}

impl Provenance {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Extracted => "extracted",
            Self::Inferred => "inferred",
            Self::Ambiguous => "ambiguous",
        }
    }
}

/// Map Memora call `resolution` labels onto extracted / inferred / ambiguous.
pub fn from_resolution(resolution: Option<&str>, confidence: Option<f64>) -> Provenance {
    match resolution.unwrap_or("") {
        "explicit_import" | "qualified_name" | "path_dependency" | "local_scope"
        | "imported_impl" | "resolved" | "call" => Provenance::Extracted,
        "closure_parameter" | "receiver_type" | "field_type" | "local_type" | "parameter_type"
        | "constructor" | "implicit_interface" | "trait_dispatch" => Provenance::Inferred,
        "unique_name" | "heuristic" => Provenance::Ambiguous,
        "" => {
            if confidence.unwrap_or(0.0) >= 0.9 {
                Provenance::Extracted
            } else if confidence.unwrap_or(0.0) >= 0.6 {
                Provenance::Inferred
            } else {
                Provenance::Ambiguous
            }
        }
        _ => Provenance::Ambiguous,
    }
}

pub fn http_route() -> Provenance {
    Provenance::Inferred
}

pub fn cochange() -> Provenance {
    Provenance::Ambiguous
}
