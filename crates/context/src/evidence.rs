//! Source retrieval and wire metering shared by context and runtime projections.
use anyhow::Result;
use serde::Serialize;

pub trait EvidenceProvider<Host> {
    type Query<'a>;
    type Output;

    fn retrieve(&self, host: &Host, query: Self::Query<'_>, now: i64) -> Result<Self::Output>;
}

/// Context packs take up to eight code hits without session history.
#[cfg(feature = "code")]
pub struct CodeEvidenceProvider {
    pub semantic: bool,
}

#[cfg(feature = "code")]
impl EvidenceProvider<crate::ContextEngine<'_>> for CodeEvidenceProvider {
    type Query<'a> = &'a str;
    type Output = crate::code::CodeContext;

    fn retrieve(
        &self,
        engine: &crate::ContextEngine<'_>,
        query: &str,
        now: i64,
    ) -> Result<Self::Output> {
        engine.code(query, 8, self.semantic, false, now)
    }
}

/// Converge a self-reporting `used_bytes` field against the serialized JSON
/// length (since changing `used_bytes` from e.g. 99 to 100 adds 1 byte).
pub fn measure_fixed_point<T: Serialize>(
    value: &mut T,
    get_used: impl Fn(&T) -> usize,
    set_used: impl Fn(&mut T, usize),
) -> Result<String> {
    // Only the decimal width of one usize may change between measurements.
    for _ in 0..=usize::MAX.ilog10() + 2 {
        let wire = serde_json::to_string(value)?;
        if wire.len() == get_used(value) {
            return Ok(wire);
        }
        set_used(value, wire.len());
    }
    anyhow::bail!("serialized byte count did not converge")
}
