//! Measured diversity and bounded pair protection for opt-in task evidence.
use super::{
    Anchor, Candidate, ContextEnvelope, EvidenceFormat, EvidenceRef, EvidenceSource,
    ProviderResult, digest, wire,
};
use crate::retrieval::budget::BudgetLimits;
use anyhow::{Result, ensure};
use memora_code::{Compact, TaskPlan, token_count};
use serde_json::json;
use std::collections::{HashSet, VecDeque};
use std::ops::Range;

pub(super) struct BudgetAllocator {
    pub(super) bytes: usize,
    pub(super) tokens: Option<usize>,
}

impl BudgetAllocator {
    pub(super) fn new(bytes: usize, tokens: Option<usize>) -> Result<Self> {
        let limits = BudgetLimits::new(bytes, tokens)?;
        Ok(Self {
            bytes: limits.bytes,
            tokens: limits.tokens,
        })
    }

    fn fits(&self, output: &mut ContextEnvelope) -> Result<bool> {
        BudgetLimits {
            bytes: self.bytes,
            tokens: self.tokens,
        }
        .fits_envelope(output, |e| e.used_bytes, |e, n| e.used_bytes = n)
    }

    /// For a code-only query, price the exact versioned response before
    /// dropping any source intervals. For multiple providers the final
    /// allocator separately charges every candidate in the shared envelope.
    pub(super) fn plan_code(
        &self,
        source: &mut TaskPlan,
        output: &ContextEnvelope,
        exact_single: bool,
    ) -> Result<(Range<usize>, Vec<Candidate>)> {
        if matches!(output.format, EvidenceFormat::CompactLocations) {
            let head = output.head.as_deref();
            let baseline = self
                .source_usage(&[], output, exact_single, source.lines())?
                .unwrap_or_default();
            source.prioritize_location_functions(
                self.bytes.saturating_sub(baseline.0),
                self.tokens.map(|max| max.saturating_sub(baseline.1)),
                false,
                |page| self.location_charge(page, output.format, head),
            )?;
            return self.fit_code_prefix(source, output, exact_single, None);
        }
        // The wire format must not change which whole functions win a
        // reservation. Plan once against canonical v1 costs; v2 then extends
        // the verified v1 range using the remaining shared bytes/tokens.
        let mut canonical = output.clone();
        canonical.format = EvidenceFormat::ExpandedProbe;
        let head = canonical.head.as_deref();
        let baseline = self
            .source_usage(&[], &canonical, exact_single, source.lines())?
            .unwrap_or_default();
        source.prioritize_functions(
            self.bytes.saturating_sub(baseline.0),
            self.tokens.map(|max| max.saturating_sub(baseline.1)),
            |page| {
                let wire = wire::source_fragment(&records(page, head), canonical.format, head)?;
                // Charge the record and one separator, not a whole envelope
                // for each independent candidate interval.
                Ok((
                    wire.len().saturating_sub(1),
                    self.tokens.map_or(0, |_| token_count(&wire)),
                ))
            },
        )?;
        let (range, _) = self.fit_code_prefix(source, &canonical, exact_single, None)?;
        self.fit_code_prefix(source, output, exact_single, Some(range))
    }

    fn fit_code_prefix(
        &self,
        source: &mut TaskPlan,
        output: &ContextEnvelope,
        exact_single: bool,
        floor: Option<Range<usize>>,
    ) -> Result<(Range<usize>, Vec<Candidate>)> {
        let head = output.head.as_deref();
        let measure = |plan: &TaskPlan, range: Range<usize>| -> Result<_> {
            let unmaterialized = plan.lines() - range.len();
            let records = records(plan.page(range)?, head);
            // Mirrors the navigation session's hard interval safety limit.
            if records.len() > 256 {
                return Ok(None);
            }
            Ok(self
                .source_usage(&records, output, exact_single, unmaterialized)?
                .map(|cost| (records, cost)))
        };
        // Native tail packing rotates the plan's remaining blocks. Only the
        // canonical pass may rotate; the compact pass reads the same plan.
        let canonical_pass = floor.is_none();
        let floor = match floor {
            Some(range) if measure(source, range.clone())?.is_some() => Some(range),
            _ => None,
        };
        let (start, mut low) = if let Some(range) = &floor {
            (range.start, range.end)
        } else {
            let mut start = 0;
            while start < source.lines().min(64) && measure(source, start..start + 1)?.is_none() {
                start += 1;
            }
            (start, start)
        };
        let mut high = source.lines();
        while low < high {
            let mid = (low + high).div_ceil(2);
            if measure(source, start..mid)?.is_some() {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        let end = source
            .complete_end(start..low)
            .max(floor.as_ref().map_or(0, |r| r.end));
        let mut selection = start..low;
        if end < low && measure(source, start..end)?.is_some() {
            selection = start..end;
        }
        let Some((items, (bytes, tokens))) = measure(source, selection.clone())? else {
            return Ok((start..start, Vec::new()));
        };
        if !canonical_pass {
            return Ok((selection, items));
        }
        let bytes = self.bytes.saturating_sub(bytes);
        let tokens = self.tokens.map(|max| max.saturating_sub(tokens));
        let packed = if matches!(output.format, EvidenceFormat::CompactLocations) {
            source.pack_location_tail(selection.clone(), bytes, tokens, |page| {
                self.location_charge(page, output.format, head)
            })?
        } else {
            source.pack_tail(selection.clone(), bytes, tokens)?
        };
        if packed != selection
            && let Some((items, _)) = measure(source, packed.clone())?
        {
            Ok((packed, items))
        } else {
            Ok((selection, items))
        }
    }

    fn location_charge(
        &self,
        page: Compact,
        format: EvidenceFormat,
        head: Option<&str>,
    ) -> Result<(usize, usize)> {
        let wire = wire::source_fragment(&records(page, head), format, head)?;
        Ok((wire.len(), self.tokens.map_or(0, |_| token_count(&wire))))
    }

    fn source_usage(
        &self,
        items: &[Candidate],
        output: &ContextEnvelope,
        exact_single: bool,
        unmaterialized: usize,
    ) -> Result<Option<(usize, usize)>> {
        let head = output.head.as_deref();
        let wire = if exact_single {
            let mut preview = output.clone();
            let mut coverage = ProviderResult::new(
                EvidenceSource::Code,
                Ok((vec![], head.map(str::to_owned), 0)),
                unmaterialized,
            )
            .coverage;
            if !items.is_empty() {
                coverage.state = super::ProviderState::Available;
                coverage.selected = items.len();
                coverage.candidates = items.len();
            }
            preview.providers.push(coverage);
            preview.evidence = items.to_vec();
            if !self.fits(&mut preview)? {
                return Ok(None);
            }
            serde_json::to_string(&preview)?
        } else {
            wire::source_fragment(items, output.format, head)?
        };
        let bytes = wire.len();
        let tokens = self.tokens.map_or(0, |_| token_count(&wire));
        Ok(
            (bytes <= self.bytes && self.tokens.is_none_or(|max| tokens <= max))
                .then_some((bytes, tokens)),
        )
    }

    /// Reserve one proof pair per relevant source when it fits alongside
    /// measured representatives of other live sources, not a fixed share.
    /// A failed reservation restores the exact original candidate order.
    fn protect_pairs(
        &self,
        output: &mut ContextEnvelope,
        batches: &mut [ProviderResult],
    ) -> Result<()> {
        for source in [EvidenceSource::Code, EvidenceSource::Knowledge] {
            let Some(index) = batches.iter().position(|b| b.coverage.source == source) else {
                continue;
            };
            let Some((first, second)) = evidence_pair(source, &batches[index].items) else {
                continue;
            };
            let items = &mut batches[index].items;
            let right = items.remove(second).expect("pair right index");
            let left = items.remove(first).expect("pair left index");
            output.evidence.extend([left.clone(), right.clone()]);
            output.providers[index].selected += 2;
            output.providers[index].budget_omitted -= 2;

            // Required proof pairs take precedence over incidental candidates.
            // If the pair cannot fit alongside earlier required pairs, evict
            // only non-required candidates before giving up on the pair.
            while !self.fits(output)? {
                let removable = output
                    .evidence
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(i, item)| {
                        let required = match item.reference.provider {
                            EvidenceSource::Code => {
                                matches!(item.kind.as_str(), "changed_symbol" | "test_call")
                            }
                            EvidenceSource::Knowledge => {
                                matches!(item.kind.as_str(), "rule" | "relation")
                            }
                            _ => false,
                        };
                        (!required).then_some(i)
                    });
                let Some(position) = removable else {
                    break;
                };
                let removed = output.evidence.remove(position);
                let provider = output
                    .providers
                    .iter_mut()
                    .find(|coverage| coverage.source == removed.reference.provider)
                    .expect("candidate provider coverage");
                provider.selected -= 1;
                provider.budget_omitted += 1;
            }

            if self.fits(output)? {
                output.protected_pairs += 1;
            } else {
                let right = output.evidence.pop().expect("pair right item");
                let left = output.evidence.pop().expect("pair left item");
                let provider = &mut output.providers[index];
                provider.selected -= 2;
                provider.budget_omitted += 2;
                items.insert(first, left);
                items.insert(second, right);
            }
        }
        Ok(())
    }

    fn select(&self, output: &mut ContextEnvelope, index: usize, item: Candidate) -> Result<bool> {
        output.evidence.push(item);
        output.providers[index].selected += 1;
        output.providers[index].budget_omitted -= 1;
        if self.fits(output)? {
            Ok(true)
        } else {
            output.evidence.pop();
            output.providers[index].selected -= 1;
            output.providers[index].budget_omitted += 1;
            Ok(false)
        }
    }

    pub(super) fn pack(
        &self,
        output: &mut ContextEnvelope,
        batches: &mut [ProviderResult],
    ) -> Result<()> {
        let mut seen = HashSet::new();
        for batch in &mut *batches {
            let coverage = &mut batch.coverage;
            batch
                .items
                .retain(|candidate| seen.insert(candidate.reference.clone()));
            coverage.deduplicated =
                coverage.candidates - coverage.filtered_unverifiable - batch.items.len();
            coverage.budget_omitted = batch.items.len();
            output.providers.push(coverage.clone());
        }
        ensure!(self.fits(output)?, "task evidence metadata exceeds budget");
        // At most one candidate per source per round. During review, history
        // is promoted ahead of incidental code tail records so the changed
        // revision remains paired with its live implementation evidence.
        let mut order: Vec<usize> = (0..batches.len()).collect();
        if output.review.is_some() {
            order.sort_by_key(|index| match batches[*index].coverage.source {
                EvidenceSource::History => 0,
                EvidenceSource::ApprovedMemory => 1,
                EvidenceSource::Code => 2,
                EvidenceSource::Knowledge => 3,
            });
        }
        if output.review.is_some() {
            self.protect_pairs(output, batches)?;
            if output.protected_pairs > 0 {
                // Give sources priced into reservations their first record
                // before adding a third record to an already covered source.
                for i in order.iter().copied() {
                    if output.providers[i].selected != 0 {
                        continue;
                    }
                    while let Some(item) = batches[i].items.pop_front() {
                        if self.select(output, i, item)? {
                            break;
                        }
                    }
                }
            }
        }
        while batches.iter().any(|batch| !batch.items.is_empty()) {
            for index in &order {
                let Some(item) = batches[*index].items.pop_front() else {
                    continue;
                };
                self.select(output, *index, item)?;
            }
        }
        ensure!(self.fits(output)?, "task evidence exceeds budget");
        Ok(())
    }
}

fn evidence_pair(source: EvidenceSource, items: &VecDeque<Candidate>) -> Option<(usize, usize)> {
    for (a, item) in items.iter().enumerate() {
        // Prefer actual test-call source over another production caller when
        // both refer to this specific changed symbol.
        let b = match source {
            EvidenceSource::Code if item.kind == "changed_symbol" => {
                let symbol = item.excerpt["symbol"].as_str()?;
                items.iter().enumerate().skip(a + 1)
                    .filter(|(_, c)| matches!(&c.reference.anchor, Anchor::CodeEdge { to, .. } if to == symbol))
                    .min_by_key(|(_, c)| c.kind != "test_call")
                    .map(|(i, _)| i)
            }
            EvidenceSource::Knowledge if item.kind == "rule" => items
                .iter()
                .enumerate()
                .skip(a + 1)
                .find(|(_, c)| {
                    c.kind == "relation"
                        && (c.excerpt["from"].as_str() == Some(&item.reference.record)
                            || c.excerpt["to"].as_str() == Some(&item.reference.record))
                })
                .map(|(i, _)| i),
            _ => None,
        };
        if let Some(b) = b {
            return Some((a, b));
        }
    }
    None
}

fn records(page: Compact, head: Option<&str>) -> Vec<Candidate> {
    let mut items = Vec::new();
    for file in page.entries {
        let kind = file.category();
        for range in file.ranges {
            items.push(Candidate {
                reference: EvidenceRef {
                    provider: EvidenceSource::Code,
                    record: file.path.clone(),
                    revision: head.unwrap_or("unborn").into(),
                    digest: Some(digest(&range.text)),
                    anchor: Anchor::Lines {
                        start: range.start,
                        end: range.end,
                    },
                },
                kind: kind.into(),
                provenance: "working_tree",
                rank: items.len() + 1,
                excerpt: json!(range.text),
                handle: Some(range.handle),
            });
        }
    }
    items
}
