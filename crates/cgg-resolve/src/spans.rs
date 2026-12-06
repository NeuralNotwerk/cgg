//! Find the smallest definition containing a source byte. Binary search
//! skips later starts; a prefix maximum stops the backward scan when no
//! earlier span reaches the byte. The worst case is still a linear scan.

use cgg_core::DefRecord;

/// A definition-span index built once per file and queried per call site.
///
/// `order` sorts the definition indices by `(start, end, index desc)` —
/// start ascending so a partition point finds the last start at or
/// before the query. Equal starts sort by end, then by descending index
/// so identical spans are visited in ascending index order. When nested
/// spans share a start but not an end, overlap detection below selects the
/// exact linear rule. `reach[k]` is the greatest `end_byte`
/// in `order[..=k]`; the backward walk stops once no earlier span can
/// reach the query.
pub(crate) struct SpanIndex {
    order: Vec<usize>,
    reach: Vec<u32>,
    /// A span that overlaps another without being nested in it. Then the
    /// innermost can no longer be assumed to start latest, and the walk
    /// below falls back to an exact scan.
    pub(crate) overlapping: bool,
}

impl SpanIndex {
    pub(crate) fn build(defs: &[DefRecord]) -> Self {
        let mut order: Vec<usize> = (0..defs.len()).collect();
        order.sort_unstable_by(|&a, &b| {
            defs[a]
                .start_byte
                .cmp(&defs[b].start_byte)
                .then(defs[a].end_byte.cmp(&defs[b].end_byte))
                .then(b.cmp(&a))
        });
        let mut reach = Vec::with_capacity(order.len());
        let mut max = 0;
        for &i in &order {
            max = max.max(defs[i].end_byte);
            reach.push(max);
        }
        // Properly nested or disjoint spans are the normal shape; a
        // partial overlap (a misparse, a macro range) is detected here.
        let mut overlapping = false;
        let mut open: Vec<(u32, u32)> = Vec::new();
        for &i in &order {
            let (s, e) = (defs[i].start_byte, defs[i].end_byte);
            while open.last().is_some_and(|r| r.1 <= s) {
                open.pop();
            }
            if open.last().is_some_and(|r| e > r.1) {
                overlapping = true;
            }
            open.push((s, e));
        }
        SpanIndex {
            order,
            reach,
            overlapping,
        }
    }

    /// The smallest definition whose byte range contains `byte`, ties
    /// broken by the lower definition index.
    pub(crate) fn enclosing(&self, defs: &[DefRecord], byte: u32) -> Option<usize> {
        self.enclosing_filtered(defs, byte, &|_| true)
    }

    /// [`Self::enclosing`] over the definitions `keep` accepts.
    ///
    pub(crate) fn enclosing_filtered(
        &self,
        defs: &[DefRecord],
        byte: u32,
        keep: &dyn Fn(&DefRecord) -> bool,
    ) -> Option<usize> {
        if self.overlapping {
            // A span starting later is not necessarily shorter when two
            // overlap; keep the linear rule (smallest span, lowest index).
            let mut best: Option<(u32, usize)> = None;
            for (i, d) in defs.iter().enumerate() {
                if d.start_byte <= byte && byte < d.end_byte && keep(d) {
                    let span = d.end_byte - d.start_byte;
                    if best.is_none_or(|(bs, bi)| span < bs || (span == bs && i < bi)) {
                        best = Some((span, i));
                    }
                }
            }
            return best.map(|(_, i)| i);
        }
        // Nested or disjoint: the first containing span walking back from
        // the last start at or before `byte` is the innermost, because a
        // later start inside a container is a descendant of it.
        let mut k = self.order.partition_point(|&i| defs[i].start_byte <= byte);
        while k > 0 && self.reach[k - 1] > byte {
            k -= 1;
            let i = self.order[k];
            let d = &defs[i];
            if d.start_byte <= byte && byte < d.end_byte && keep(d) {
                return Some(i);
            }
        }
        None
    }
}
