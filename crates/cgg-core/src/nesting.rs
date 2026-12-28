//! Byte ranges of one file and which of them hold a place.

/// Ranges that mostly lie inside or beside each other, as the bodies of a
/// source file do, indexed by place.
#[derive(Debug, Default)]
pub struct NestedSpans {
    spans: Vec<(u32, u32)>,
    /// Indices by start, the longer first at equal starts.
    order: Vec<u32>,
    /// The innermost range around each; `None` in all where two ranges
    /// overlap without one holding the other.
    parent: Option<Vec<Option<u32>>>,
}

impl NestedSpans {
    pub fn new(spans: Vec<(u32, u32)>) -> Self {
        // An empty range holds nothing and would only break the nesting.
        let mut order: Vec<u32> = (0..spans.len() as u32)
            .filter(|&i| spans[i as usize].0 < spans[i as usize].1)
            .collect();
        order.sort_by_key(|&i| {
            let (start, end) = spans[i as usize];
            (start, std::cmp::Reverse(end), i)
        });
        let mut parent: Option<Vec<Option<u32>>> = Some(vec![None; spans.len()]);
        let mut open: Vec<u32> = Vec::new();
        for &i in &order {
            let (start, end) = spans[i as usize];
            while open.last().is_some_and(|&o| spans[o as usize].1 <= start) {
                open.pop();
            }
            if let Some(&o) = open.last() {
                if spans[o as usize].1 < end {
                    parent = None;
                    break;
                }
                if let Some(p) = &mut parent {
                    p[i as usize] = Some(o);
                }
            }
            open.push(i);
        }
        NestedSpans {
            spans,
            order,
            parent,
        }
    }

    /// The ranges holding `at`, by index, in the order they were given.
    pub fn holding(&self, at: u32) -> Vec<u32> {
        let holds = |i: u32| {
            let (start, end) = self.spans[i as usize];
            start <= at && at < end
        };
        let Some(parent) = &self.parent else {
            return (0..self.spans.len() as u32).filter(|&i| holds(i)).collect();
        };
        let after = self
            .order
            .partition_point(|&i| self.spans[i as usize].0 <= at);
        // The last range starting at or before the place, or one around it.
        let mut cur = after.checked_sub(1).map(|p| self.order[p]);
        let mut out = Vec::new();
        while let Some(i) = cur {
            if holds(i) {
                out.push(i);
            }
            cur = parent[i as usize];
        }
        out.sort_unstable();
        out
    }

    /// The range at an index [`Self::holding`] gives.
    pub fn span(&self, i: u32) -> (u32, u32) {
        self.spans[i as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ranges_holding_a_place_are_those_a_scan_finds() {
        for spans in [
            // Nested, beside each other, equal, empty.
            &[(10, 20), (0, 100), (30, 60), (40, 50), (40, 50), (45, 45)][..],
            // Overlapping.
            &[(0, 50), (40, 80), (45, 60)],
            &[],
        ] {
            let index = NestedSpans::new(spans.to_vec());
            for at in 0..110 {
                let scan: Vec<u32> = (0..spans.len() as u32)
                    .filter(|&i| {
                        let (s, e) = spans[i as usize];
                        s <= at && at < e
                    })
                    .collect();
                assert_eq!(index.holding(at), scan, "{spans:?} at {at}");
            }
        }
    }
}
