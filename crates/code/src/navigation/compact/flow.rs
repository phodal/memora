//! Corroborate a query field with reads, writes and calls in verified syntax.
//! A shared spelling is a retrieval hint, never a resolved graph edge.
use super::{candidates::Seed, *};
use tree_sitter::Node;

// Keep source coordinates only. The layout is built from the same redacted
// lines used to emit evidence. Comments and string literals have no access node.
pub(super) fn access(node: Node<'_>) -> Option<(usize, usize, usize, Role)> {
    let (key, initializer) = match node.kind() {
        "field_initializer" => ("field", true),
        "pair" if node.parent()?.kind() == "object" => ("key", true),
        "field_expression" | "field_access" | "selector_expression" => ("field", false),
        "member_expression" => ("property", false),
        "attribute" => ("attribute", false),
        _ => return None,
    };
    let id = node.child_by_field_name(key)?;
    if !matches!(
        id.kind(),
        "identifier" | "field_identifier" | "property_identifier"
    ) {
        return None;
    }
    let role = if initializer {
        Role::Write
    } else {
        let mut target = node;
        let mut parent = target.parent()?;
        // Go wraps both sides of an assignment in expression lists. Only
        // transparent wrappers preserve the role of the selected field.
        while matches!(
            parent.kind(),
            "expression_list" | "parenthesized_expression"
        ) {
            target = parent;
            parent = target.parent()?;
        }
        if parent.child_by_field_name("function") == Some(target) {
            Role::Call
        } else if parent.child_by_field_name("left") == Some(target)
            && matches!(
                parent.kind(),
                "assignment"
                    | "assignment_expression"
                    | "assignment_statement"
                    | "compound_assignment_expr"
                    | "augmented_assignment"
                    | "augmented_assignment_expression"
            )
        {
            Role::Write
        } else {
            Role::Read
        }
    };
    let a = id.start_position();
    let b = id.end_position();
    (a.row == b.row && a.column < b.column).then_some((a.row + 1, a.column, b.column, role))
}

#[derive(Default)]
struct Field {
    roles: HashSet<Role>,
    counts: HashMap<(usize, Role), usize>,
    sites: Vec<(usize, usize, usize, Role)>,
}

impl Plan {
    pub(super) fn flows(&mut self, cache: &Layouts, focus: impl Fn(&str) -> usize) {
        let scale = self.search_scale();
        if scale == 0. {
            return;
        }
        let mut fields = std::collections::BTreeMap::<String, Field>::new();
        let mut budget = 1024 * 1024;
        for (file, f) in self.files.iter().enumerate() {
            let size = f.lines.iter().map(|s| s.len() + 1).sum::<usize>();
            if size > budget || supplement::test_file(&f.path) {
                continue;
            }
            budget -= size;
            let layout = cache.get(f);
            let mut seen = HashSet::new();
            for &(n, start, end, role) in &layout.accesses {
                let Some(word) = f.lines.get(n - 1).and_then(|s| s.get(start..end)) else {
                    continue;
                };
                if layout.tests[n - 1] || !seen.insert((n, word, role)) {
                    continue;
                }
                let name = word.to_ascii_lowercase();
                if focus(&name) == 0 {
                    continue;
                }
                let field = fields.entry(name).or_default();
                field.roles.insert(role);
                *field.counts.entry((file, role)).or_default() += 1;
                let stop = layout.statement_at(n).map_or(n, |s| s.1);
                field.sites.push((file, n, stop, role));
            }
        }
        fields.retain(|_, f| f.roles.contains(&Role::Write) && f.roles.len() > 1);
        let Some(peak) = fields.keys().map(|name| focus(name)).max() else {
            return;
        };
        let mut offers = Vec::new();
        for (name, field) in &fields {
            // The strongest match has the weight of the leading search hit.
            // Share support across repeated observations of the same role.
            let weight = scale * focus(name) as f32 / peak as f32;
            for &(file, start, end, role) in &field.sites {
                let score = weight / (field.counts[&(file, role)] as f32).sqrt();
                offers.push((score, name, file, start, end, role));
            }
        }
        offers.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (score, name, file, start, end, role) in
            offers.into_iter().take(structural::BLOCK_LIMIT)
        {
            let seed = Seed {
                file,
                start,
                end,
                role,
                symbol: name.clone(),
                score,
                confidence: 1.,
                origin: Origin::Companion,
            };
            self.offer(&seed, start, end, score);
        }
    }
}
