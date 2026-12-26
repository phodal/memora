//! Shared JSON byte and BPE token budget validation and fixed-point metering.
use anyhow::{Result, ensure};
use memora_code::token_count;
use serde::Serialize;

pub const MIN_BUDGET_BYTES: usize = 1024;
pub const MAX_BUDGET_BYTES: usize = 65536;
pub const MIN_BUDGET_TOKENS: usize = 512;
pub const MAX_BUDGET_TOKENS: usize = 32768;

#[derive(Clone, Copy, Debug)]
pub struct BudgetLimits {
    pub bytes: usize,
    pub tokens: Option<usize>,
}

impl BudgetLimits {
    pub fn new(bytes: usize, tokens: Option<usize>) -> Result<Self> {
        ensure!(
            (MIN_BUDGET_BYTES..=MAX_BUDGET_BYTES).contains(&bytes),
            "expected budget {MIN_BUDGET_BYTES}..{MAX_BUDGET_BYTES} bytes"
        );
        ensure!(
            tokens.is_none_or(|n| (MIN_BUDGET_TOKENS..=MAX_BUDGET_TOKENS).contains(&n)),
            "expected budget_tokens {MIN_BUDGET_TOKENS}..{MAX_BUDGET_TOKENS}"
        );
        Ok(Self { bytes, tokens })
    }

    /// Return remaining token headroom if `value` fits within both byte and
    /// optional token limits, or `None` if either limit is exceeded.
    pub fn remaining_tokens<T: Serialize>(
        &self,
        value: &mut T,
        get_used: impl Fn(&T) -> usize,
        set_used: impl Fn(&mut T, usize),
    ) -> Result<Option<usize>> {
        let wire = crate::evidence::measure_fixed_point(value, get_used, set_used)?;
        if wire.len() > self.bytes {
            return Ok(None);
        }
        Ok(match self.tokens {
            Some(max) => max.checked_sub(token_count(&wire)),
            None => Some(usize::MAX),
        })
    }

    pub fn fits_envelope<T: Serialize>(
        &self,
        value: &mut T,
        get_used: impl Fn(&T) -> usize,
        set_used: impl Fn(&mut T, usize),
    ) -> Result<bool> {
        Ok(self.remaining_tokens(value, get_used, set_used)?.is_some())
    }
}
