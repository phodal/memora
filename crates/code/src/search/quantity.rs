//! Numeric constraints in prose and source. FTS phrases nominate passages,
//! but only the operators in the original text can establish a match.
use std::collections::BTreeSet;

mod evidence;
mod source;
pub(super) use source::Passage;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Quantity {
    Bytes(u64, Option<u64>),
    Millis(u64),
    Bounds(u64, u64),
}

// Keep decimals exact and reject values that cannot be represented in the
// target unit. In particular, never round a fractional byte or millisecond.
fn scaled(n: u64, divisor: u64, factor: u64) -> Option<u64> {
    let n = u128::from(n) * u128::from(factor);
    let divisor = u128::from(divisor);
    if n == 0 || !n.is_multiple_of(divisor) {
        return None;
    }
    (n / divisor).try_into().ok()
}

fn number(text: &str) -> Option<(u64, &str)> {
    let rest = text.trim_start_matches(|c: char| c.is_ascii_digit() || c == '_');
    let raw = &text[..text.len() - rest.len()];
    if raw.starts_with('_') || raw.ends_with('_') || raw.contains("__") {
        return None;
    }
    let n = if raw.contains('_') {
        raw.replace('_', "").parse().ok()?
    } else {
        raw.parse().ok()?
    };
    Some((n, rest))
}

fn identifier(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

// Do not restart in the middle of a product, shift, decimal, or identifier.
fn numbers(text: &str) -> impl Iterator<Item = (&str, u64, &str)> {
    text.match_indices(|c: char| c.is_ascii_digit())
        .filter_map(move |(i, _)| {
            let before = &text[..i];
            if before.ends_with(identifier) || before.ends_with('.') {
                return None;
            }
            let prefix = before.trim_end();
            if prefix.ends_with(['*', '/', '-', '+', '%'])
                || prefix.ends_with("<<")
                || prefix.ends_with(">>")
            {
                return None;
            }
            let (n, rest) = number(&text[i..])?;
            Some((prefix, n, rest))
        })
}

fn arithmetic(before: &str, mut value: u64, rest: &str) -> Option<u64> {
    let mut tail = rest.trim_start();
    if let Some(shift) = tail.strip_prefix("<<") {
        let (bits, after) = number(shift.trim_start())?;
        value = value.checked_mul(1u64.checked_shl(bits.try_into().ok()?)?)?;
        if after.starts_with(identifier) {
            return None;
        }
        tail = after.trim_start();
    } else {
        while let Some(factor) = tail.strip_prefix('*') {
            let (n, after) = number(factor.trim_start())?;
            if after.starts_with(identifier) {
                return None;
            }
            value = value.checked_mul(n)?;
            tail = after.trim_start();
        }
    }
    if rest.starts_with(identifier) {
        return None;
    }
    // Accept a trailing decimal point or a zero fraction, then check what
    // follows it too. A non-zero fraction or exponent changes the value.
    if let Some(fraction) = tail.strip_prefix('.') {
        tail = fraction.trim_start_matches('0');
        if tail.starts_with(identifier) || tail.starts_with('.') {
            return None;
        }
    }
    whole_expression(before, tail).then_some(value)
}

// A complete grouped limit is useful, an operand of a larger calculation
// is not. Comparisons and short-circuit operators delimit separate values.
fn whole_expression(before: &str, after: &str) -> bool {
    let left = before.trim_end_matches(|c: char| c.is_whitespace() || c == '(');
    let right = after.trim_start_matches(|c: char| c.is_whitespace() || c == ')');
    let operators = ['*', '/', '+', '-', '%', '^', '~'];
    !(left.ends_with(operators)
        || right.starts_with(operators)
        || ["<<", ">>"]
            .iter()
            .any(|op| left.ends_with(op) || right.starts_with(op))
        || (left.ends_with(['&', '|']) && !left.ends_with("&&") && !left.ends_with("||"))
        || (right.starts_with(['&', '|']) && !right.starts_with("&&") && !right.starts_with("||")))
}

// A zero multiplier means this constructor has an explicit unit that
// must not fall back to an untyped count.
fn duration_multiplier(name: &str) -> Option<u64> {
    match name {
        "from_secs" => Some(1000),
        "from_millis" => Some(1),
        "from_micros" | "from_nanos" | "from_secs_f32" | "from_secs_f64" => Some(0),
        _ => None,
    }
}

// Recognize an entire duration argument or multiplier. A similar identifier,
// or the first operand of a longer expression, is not the requested duration.
fn time_scale(before: &str, after: &str) -> Option<u64> {
    if before.ends_with('(') {
        let grouped = before.trim_end_matches(|c: char| c.is_whitespace() || c == '(');
        let name = grouped.rsplit(|c| !identifier(c)).next()?;
        if let Some(scale) = duration_multiplier(name) {
            let prefix = grouped.trim_end_matches(|c| identifier(c) || c == ':');
            return Some(
                if after.starts_with(')') && whole_expression(prefix, after) {
                    scale
                } else {
                    0
                },
            );
        }
    }
    for (unit, scale) in [("time.Second", 1000), ("time.Millisecond", 1)] {
        if let Some(rest) = after
            .strip_prefix('*')
            .and_then(|s| s.trim_start().strip_prefix(unit))
            && !rest.starts_with(identifier)
            && !rest.starts_with('.')
            && whole_expression(before, rest)
        {
            return Some(scale);
        }
    }
    None
}

fn with_unit(mut n: u64, mut rest: &str) -> Option<Quantity> {
    let mut divisor = 1;
    if let Some(frac) = rest.strip_prefix('.')
        && frac.starts_with(|c: char| c.is_ascii_digit())
    {
        let after = frac.trim_start_matches(|c: char| c.is_ascii_digit());
        let digits = &frac[..frac.len() - after.len()];
        divisor = 10u64.checked_pow(digits.len().try_into().ok()?)?;
        let digits = digits.parse::<u64>().ok()?;
        n = n.checked_mul(divisor)?.checked_add(digits)?;
        rest = after;
    }
    let unit = rest.trim_start();
    let millis = |factor| scaled(n, divisor, factor).map(Quantity::Millis);
    if unit.starts_with("毫秒") {
        return millis(1);
    }
    if unit.starts_with('秒') {
        return millis(1000);
    }
    if unit.starts_with("字节") {
        return Some(Quantity::Bytes(scaled(n, divisor, 1)?, None));
    }
    let end = unit.find(|c: char| !identifier(c)).unwrap_or(unit.len());
    if unit[end..].starts_with('/') {
        return None;
    }
    let suffix = unit[..end].to_ascii_lowercase();
    let power = match suffix.as_str() {
        "ms" | "millisecond" | "milliseconds" => return millis(1),
        "s" | "sec" | "second" | "seconds" => return millis(1000),
        "kb" | "kib" => 1,
        "mb" | "mib" => 2,
        "gb" | "gib" => 3,
        "tb" | "tib" => 4,
        "b" | "bytes" | "byte" => 0,
        _ => return None,
    };
    let binary = scaled(n, divisor, 1024u64.pow(power));
    if suffix.ends_with("ib") {
        Some(Quantity::Bytes(binary?, None))
    } else {
        let si = scaled(n, divisor, 1000u64.pow(power))?;
        Some(Quantity::Bytes(si, binary.filter(|&b| b != si)))
    }
}

impl Quantity {
    // A fractional duration is not a qualified access. Preserve an untyped
    // decimal (and e.g. a version number) as a literal clue.
    pub(super) fn decimal_unit(task: &str, token: &str) -> bool {
        task.substr_range(token)
            .and_then(|span| number(&task[span.start..]))
            .is_some_and(|(n, suffix)| suffix.starts_with('.') && with_unit(n, suffix).is_some())
    }

    pub(super) fn parse(text: &str) -> Vec<Self> {
        let mut quantities = Vec::new();
        if !text.bytes().any(|b| b.is_ascii_digit()) {
            return quantities;
        }
        let mut bounds = BTreeSet::new();
        for (before, n, rest) in numbers(text) {
            let next = with_unit(n, rest).or_else(|| {
                let value = arithmetic(before, n, rest)?;
                // Plain years, ordinals, protocol versions and small counts
                // should not initiate a search for numeric expressions.
                if value != 0
                    && (value.is_multiple_of(1024)
                        || (value >= 10_000 || value != n) && value.is_multiple_of(1000))
                {
                    return Some(Self::Bytes(value, None));
                }
                if value >= 10 && bounds.len() < 3 && !rest.starts_with(['.', '-']) {
                    bounds.insert(value);
                }
                None
            });
            if let Some(next) = next
                && !quantities.contains(&next)
            {
                quantities.push(next);
                // Bound the number of generated MATCH terms in long requests.
                if quantities.len() == 4 {
                    break;
                }
            }
        }
        if quantities.is_empty() && bounds.len() == 2 {
            quantities.push(Self::Bounds(
                *bounds.first().unwrap(),
                *bounds.last().unwrap(),
            ));
        }
        quantities
    }

    pub(super) fn expressions(self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        // Underscores in numeric literals split into separate FTS terms.
        let spellings = |n: u64| {
            let digits = n.to_string();
            let mut grouped = String::new();
            for (i, ch) in digits.chars().enumerate() {
                if i > 0 && (digits.len() - i).is_multiple_of(3) {
                    grouped.push(' ');
                }
                grouped.push(ch);
            }
            [digits, grouped]
        };
        let literal = |n| spellings(n).map(|s| format!("\"{s}\""));
        match self {
            Self::Bytes(value, alt) => {
                for bytes in [Some(value), alt].into_iter().flatten() {
                    out.extend(literal(bytes));
                    for base in [1000u64, 1024] {
                        for power in 1..=4 {
                            let factor = base.pow(power);
                            if !bytes.is_multiple_of(factor) {
                                break;
                            }
                            // Include the usual thousands separators on
                            // operands as well as on the folded byte count.
                            for n in spellings(bytes / factor) {
                                for operand in spellings(factor) {
                                    out.insert(format!("\"{n} {operand}\""));
                                    out.insert(format!("\"{operand} {n}\""));
                                }
                                for operand in spellings(base) {
                                    let factors = vec![operand; power as usize].join(" ");
                                    out.insert(format!("\"{n} {factors}\""));
                                    out.insert(format!("\"{factors} {n}\""));
                                }
                                if base == 1024 {
                                    out.insert(format!("\"{n} {}\"", power * 10));
                                }
                            }
                        }
                    }
                    if bytes.is_power_of_two() {
                        out.insert(format!("\"1 {}\"", bytes.ilog2()));
                    }
                }
            }
            Self::Millis(n) => {
                out.extend(literal(n));
                if n.is_multiple_of(1000) {
                    for s in spellings(n / 1000) {
                        out.insert(format!("\"{s} time second\""));
                        out.insert(format!("\"from secs {s}\""));
                    }
                }
            }
            Self::Bounds(a, b) => {
                out.insert(format!("(\"{a}\" AND \"{b}\")"));
            }
        }
        out
    }

    // A pair of plain numbers only counts when both form a local comparison.
    // Decimal units retain their SI reading alongside the conventional binary
    // fallback. A literal byte count never crosses that boundary.
    fn quality(self, line: &str) -> Option<bool> {
        let mut found = (false, false);
        let mut quality = None;
        for (before, n, rest) in numbers(line) {
            let after = rest.trim_start();
            if let Some(factor) = time_scale(before, after) {
                if matches!(self, Self::Millis(ms) if n.checked_mul(factor) == Some(ms)) {
                    return Some(true);
                }
                continue;
            }
            let Some(value) = arithmetic(before, n, rest) else {
                continue;
            };
            match self {
                Self::Bounds(a, b) => {
                    let left = before.strip_suffix('=').unwrap_or(before);
                    let right = after.starts_with(['<', '>'])
                        && !after.starts_with(">>")
                        && !after.starts_with("<<");
                    if left.ends_with(['<', '>']) || right {
                        found.0 |= value == a;
                        found.1 |= value == b;
                    }
                }
                Self::Bytes(v, _) if value == v => return Some(true),
                Self::Millis(v) if value == v && n == value => return Some(true),
                Self::Bytes(_, Some(alt)) if value == alt => quality = Some(false),
                _ => {}
            }
        }
        if found.0 && found.1 && line.matches(['<', '>']).count() >= 2 {
            return Some(true);
        }
        quality
    }

    pub(super) fn matches(self, line: &str) -> bool {
        line.bytes().any(|c| c.is_ascii_digit())
            && self.quality(&crate::navigation::code_line(line)).is_some()
    }

    fn declaration(self, source: &str, name: &str) -> Option<usize> {
        let mut found = source.lines().enumerate().filter_map(|(i, line)| {
            if !line.contains(name) {
                return None;
            }
            let code = crate::navigation::code_line(line);
            let (left, value) = code.split_once('=')?;
            let binding = left.split(':').next()?.trim();
            if binding != name
                && binding
                    .strip_prefix("pub ")
                    .unwrap_or(binding)
                    .strip_prefix("const ")
                    .is_none_or(|n| n.trim() != name)
            {
                return None;
            }
            if value.starts_with('=') || self.quality(value).is_none() {
                return None;
            }
            Some(i + 1)
        });
        let line = found.next()?;
        found.next().is_none().then_some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::Quantity::{self, Bounds, Bytes, Millis};

    #[test]
    fn exact_units_and_untyped_counts_do_not_cross_the_si_boundary() {
        let binary = Bytes(7 * 1024 * 1024, None);
        for text in [
            "7 MiB",
            "7MiB的上限",
            "7_340_032",
            "7 * 1024 * 1024",
            "7<<20",
        ] {
            assert_eq!(Quantity::parse(text), [binary], "{text}");
        }
        let si = Quantity::parse("7 MB")[0];
        assert_eq!(si.quality("size > 7_000_000"), Some(true));
        assert_eq!(si.quality("size > 7 * 1024 * 1024"), Some(false));
        assert!(!binary.matches("size > 7_000_000"));
        assert!(!Quantity::parse("7000000")[0].matches("7 << 20"));
        assert_eq!(Quantity::parse("上限为1.5 KiB"), [Bytes(1536, None)]);
        assert_eq!(Quantity::parse("1536字节"), [Bytes(1536, None)]);
        assert_eq!(Quantity::parse("4096"), Quantity::parse("4 KiB"));
        assert_eq!(Quantity::parse("8_192"), Quantity::parse("1 << 13"));
    }

    #[test]
    fn time_scales_are_exact_and_explicit_dimensions_take_precedence() {
        for text in [
            "2.5 s",
            "等待2.50秒",
            "2500 毫秒",
            "2_500ms",
            "2500 milliseconds",
        ] {
            assert_eq!(Quantity::parse(text), [Millis(2500)]);
        }
        let ms = Millis(2500);
        for code in ["elapsed >= 2500.", "wait(2_500)", "2500 * time.Millisecond"] {
            assert!(ms.matches(code), "{code}");
        }
        assert!(!ms.matches("elapsed > 2500.01"));
        assert!(!ms.matches("2500 * time.Second"));
        assert!(Millis(5000).matches("Duration::from_secs(5)"));
        assert!(Millis(5000).matches("Duration::from_secs ((5))"));
        assert!(ms.matches("Duration::from_millis ((2500))"));
        assert!(Millis(5000).matches("5 * time.Second"));
        for code in [
            "5 * time.Secondary",
            "5 * time.Second * 3",
            "5 * time.Second.value",
            "Duration::from_secs(5 + delay)",
            "not_from_secs(5)",
        ] {
            assert!(!Millis(5000).matches(code), "{code}");
        }
        assert!(!Millis(2048).matches("let size = 2 * 1024;"));
        assert!(!Bytes(5000, None).matches("Duration::from_millis(5000)"));
        assert!(ms.matches("sleep(2500)"));
        for code in [
            "Duration::from_secs((2500))",
            "Duration::from_secs (2500)",
            "Duration::from_micros(2500)",
            "Duration::from_nanos(2500)",
            "Duration::from_secs_f64(2500.0)",
            "Duration::from_millis(2500) + jitter",
            "3 * Duration::from_millis(2500)",
            "2 * (2500 * time.Millisecond)",
        ] {
            assert!(!ms.matches(code), "{code}");
        }
        assert_eq!(
            Quantity::parse("2s, 2000ms and 9 KiB"),
            [Millis(2000), Bytes(9216, None)]
        );
    }

    #[test]
    fn numeric_evidence_needs_the_whole_expression() {
        let q = Bytes(48 * 1024, None);
        for code in [
            "if payload.len() > (48 << 10) - 1 { abort(); }",
            "if size > (48 * 1024) * 1024 {",
            "const CAP = ((48 * 1024)) / 2;",
            "const CAP = 2 * (48 << 10);",
            "const CAP = base + ((49152));",
            "let cap = -(49152);",
            "let cap = 49152.0 + 10.0;",
            "let cap = (49152.00) % 10;",
            "let cap = 49152 | mask;",
            "let cap = mask & (49152);",
            "let cap = 49152.0e2;",
        ] {
            assert!(!q.matches(code), "{code}");
        }
        for code in [
            "const CAP = (48 * 1024);",
            "if (size > ((48 << 10)) && enabled) {",
            "if (enabled && 49152.0 <= size) {",
            "read(49152);",
            "if size > 49152 || expired {",
        ] {
            assert!(q.matches(code), "{code}");
        }
    }

    #[test]
    fn unsafe_or_ambiguous_numeric_fragments_are_not_constraints() {
        for text in [
            "v1.2.3",
            "192.0.2.17",
            "adapter48KiB",
            "128-bit",
            "release 2000",
            "3 MB/s",
            "0.0001 seconds",
            "0.1 KiB",
            "9__000 bytes",
            "0 MiB",
            "-48 KiB",
            "1 << 64",
            "1 << 4294967296",
            "18446744073709551615 * 1024",
            "18446744073709551615 TiB",
            "1.00000000000000000000 seconds",
        ] {
            assert!(Quantity::parse(text).is_empty(), "{text}");
        }
        let qty = Bytes(48 * 1024, None);
        for text in [
            "size > 48 + 1024",
            "48 * 1024 * 1024",
            "48 * 1024 + 7",
            "limit + 49152",
            "48 << 10 - 1",
            "48 << 10 << 10",
            "48 >> 10",
            "/* 48 * 1024 */",
            "load(0 /* 48 << 10 */)",
            "log(\"48 * 1024\")",
            "n = 0 // 48 * 1024",
            "factor * 48 * 1024",
            "n = 49152.5",
            "id_49152",
            "49152items",
        ] {
            assert!(!qty.matches(text), "{text}");
        }
        assert!(qty.matches("load(1 /* old size */, 48 * 1024)"));
    }

    #[test]
    fn both_bounds_need_comparisons_on_the_same_line() {
        let range = Bounds(23, 91);
        assert_eq!(Quantity::parse("outside 23 and 91"), [range]);
        assert!(range.matches("if key <= 23 || key >= 91 {"));
        assert!(range.matches("if 23 < token && token < 91 {"));
        for line in [
            "if level < 23 { foo(91) }",
            "mask >> 23 | mask >> 91",
            "a(23, 91) && x < y && y > z",
        ] {
            assert!(!range.matches(line), "{line}");
        }
    }

    #[test]
    fn a_shared_limit_requires_one_unambiguous_declaration() {
        let size = Bytes(6144, None);
        let name = "FRAME_LIMIT";
        let decl = "pub const FRAME_LIMIT: usize = 6 * 1024;";
        assert_eq!(size.declaration(decl, name), Some(1));
        assert_eq!(size.declaration(&format!("{decl}\n{decl}"), name), None);
        for source in [
            "use limits::FRAME_LIMIT; // 6144",
            "const OTHER_FRAME_LIMIT: usize = 6144;",
            "const FRAME_LIMIT: usize = 6 + 1024;",
            "FRAME_LIMIT == 6144",
            "const FRAME_LIMIT: &str = \"6144\";",
        ] {
            assert_eq!(size.declaration(source, name), None, "{source}");
        }
    }
}
