const MIN_PIECE: u64 = 512 * 1024;

/// An inclusive byte range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Span {
    pub start: u64,
    pub end: u64,
}

impl Span {
    /// Reversed spans are empty. Only 0..=u64::MAX has to saturate.
    pub fn length(&self) -> u64 {
        self.end
            .checked_sub(self.start)
            .map_or(0, |n| n.saturating_add(1))
    }

    pub fn remaining(&self, done: u64) -> Option<Span> {
        let start = self.start.checked_add(done)?;
        (start <= self.end).then_some(Span { start, ..*self })
    }
}

/// Divide extra bytes among the earliest spans so resume boundaries are stable.
pub fn split(total: u64, connections: usize) -> Vec<Span> {
    if total == 0 {
        return Vec::new();
    }
    let count = (total / MIN_PIECE).clamp(1, connections.clamp(1, 16) as u64);
    let (base, extra) = (total / count, total % count);
    let mut spans = Vec::with_capacity(count as usize);
    let mut start = 0;
    for i in 0..count {
        let next = start + base + u64::from(i < extra);
        spans.push(Span {
            start,
            end: next - 1,
        });
        start = next;
    }
    spans
}

/// Check exact coverage independently of the current connection settings.
pub fn validate(total: u64, spans: &[Span]) -> bool {
    let mut next = 0;
    for span in spans {
        if span.start != next || span.end < span.start || span.end >= total {
            return false;
        }
        next = span.end + 1; // end < total, even when total is u64::MAX
    }
    next == total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partitions_are_balanced_and_resumable() {
        let boundaries = (1..=17).map(|i| i * MIN_PIECE);
        let totals =
            boundaries
                .flat_map(|n| [n - 1, n, n + 1])
                .chain([0, 1, u64::MAX - 1, u64::MAX]);
        for total in totals {
            for connections in (0..=17).chain([usize::MAX]) {
                let spans = split(total, connections);
                assert!(validate(total, &spans));
                if total == 0 {
                    assert!(spans.is_empty());
                    continue;
                }
                let count = spans.len() as u64;
                let limit = connections.clamp(1, 16) as u64;
                assert!((1..=limit).contains(&count));
                assert!(count == limit || total < (count + 1) * MIN_PIECE);
                assert!(count == 1 || spans.last().unwrap().length() >= MIN_PIECE);
                for (i, span) in spans.iter().enumerate() {
                    let len = span.length();
                    assert_eq!(len, total / count + u64::from((i as u64) < total % count));
                    for done in [0, len / 2, len - 1] {
                        let rest = span.remaining(done).unwrap();
                        assert_eq!(rest.end, span.end);
                        assert_eq!(rest.length(), len - done);
                    }
                    assert_eq!(span.remaining(len), None);
                    assert_eq!(span.remaining(u64::MAX), None);
                }
            }
        }
    }

    #[test]
    fn rejects_invalid_coverage_without_wrapping() {
        let s = |start, end| Span { start, end };
        assert!(validate(3, &[s(0, 0), s(1, 2)]));
        assert!(!validate(0, &[s(0, u64::MAX)]));
        assert!(!validate(1, &[]));
        assert!(!validate(3, &[s(1, 2)]));
        assert!(!validate(3, &[s(0, 1)]));
        assert!(!validate(3, &[s(0, 0), s(2, 2)]));
        assert!(!validate(3, &[s(0, 1), s(1, 2)]));
        assert!(!validate(3, &[s(0, 1), s(2, 1), s(2, 2)]));
        assert!(!validate(u64::MAX, &[s(0, u64::MAX)]));
        assert_eq!(s(2, 1).length(), 0);
        assert_eq!(s(2, 1).remaining(0), None);
        assert_eq!(s(0, u64::MAX).length(), u64::MAX);
        assert_eq!(s(u64::MAX, u64::MAX).remaining(1), None);
    }
}
