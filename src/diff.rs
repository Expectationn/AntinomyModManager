//! Comparing texts line by line. The comparison follows `difflib.SequenceMatcher` from Python's
//! standard library (see THIRD_PARTY_LICENSES.md).

use std::collections::HashMap;

/// Gives equal lines equal numbers, which are much quicker to compare.
#[derive(Default)]
pub struct Numbers<'a> {
    known: HashMap<&'a str, u32>,
    text: Vec<&'a str>,
}

impl<'a> Numbers<'a> {
    pub fn of(&mut self, lines: &'a [String]) -> Vec<u32> {
        lines
            .iter()
            .map(|l| {
                *self.known.entry(l).or_insert_with(|| {
                    self.text.push(l);
                    self.text.len() as u32 - 1
                })
            })
            .collect()
    }

    pub fn text(&self, number: u32) -> &'a str {
        self.text[number as usize]
    }
}

/// `a[a0..a1]` became `b[b0..b1]`, or stayed as it was.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub equal: bool,
    pub a0: usize,
    pub a1: usize,
    pub b0: usize,
    pub b1: usize,
}

struct Matcher<'a> {
    a: &'a [u32],
    b: &'a [u32],
    /// Where each line occurs in `b`.
    places: HashMap<u32, Vec<usize>>,
    /// Length of the match ending at each line of `b` (shifted by one), for this and the previous line of `a`.
    now: Vec<usize>,
    before: Vec<usize>,
}

impl<'a> Matcher<'a> {
    /// With `skip_popular`, lines that make up more than 1% of a long text don't start a match.
    fn new(a: &'a [u32], b: &'a [u32], skip_popular: bool) -> Self {
        let mut places: HashMap<u32, Vec<usize>> = HashMap::new();
        for (j, line) in b.iter().enumerate() {
            places.entry(*line).or_default().push(j);
        }
        if skip_popular && b.len() >= 200 {
            places.retain(|_, at| at.len() <= b.len() / 100 + 1);
        }
        Self { a, b, places, now: vec![0; b.len() + 1], before: vec![0; b.len() + 1] }
    }

    fn longest(&mut self, a0: usize, a1: usize, b0: usize, b1: usize) -> (usize, usize, usize) {
        let (mut i0, mut j0, mut size) = (a0, b0, 0);
        let (mut touched, mut touched_before) = (Vec::new(), Vec::new());
        for i in a0..a1 {
            for &j in self.places.get(&self.a[i]).into_iter().flatten() {
                if j < b0 {
                    continue;
                }
                if j >= b1 {
                    break;
                }
                let k = self.before[j] + 1;
                self.now[j + 1] = k;
                touched.push(j + 1);
                if k > size {
                    (i0, j0, size) = (i + 1 - k, j + 1 - k, k);
                }
            }
            for j in touched_before.drain(..) {
                self.before[j] = 0;
            }
            std::mem::swap(&mut self.now, &mut self.before);
            std::mem::swap(&mut touched, &mut touched_before);
        }
        for j in touched_before {
            self.before[j] = 0;
        }
        while i0 > a0 && j0 > b0 && self.a[i0 - 1] == self.b[j0 - 1] {
            (i0, j0, size) = (i0 - 1, j0 - 1, size + 1);
        }
        while i0 + size < a1 && j0 + size < b1 && self.a[i0 + size] == self.b[j0 + size] {
            size += 1;
        }
        (i0, j0, size)
    }

    fn matches(&mut self) -> Vec<(usize, usize, usize)> {
        let mut todo = vec![(0, self.a.len(), 0, self.b.len())];
        let mut found = Vec::new();
        while let Some((a0, a1, b0, b1)) = todo.pop() {
            let (i, j, k) = self.longest(a0, a1, b0, b1);
            if k == 0 {
                continue;
            }
            found.push((i, j, k));
            if a0 < i && b0 < j {
                todo.push((a0, i, b0, j));
            }
            if i + k < a1 && j + k < b1 {
                todo.push((i + k, a1, j + k, b1));
            }
        }
        found.sort_unstable();
        // Neighbouring matches become one
        let mut out: Vec<(usize, usize, usize)> = Vec::new();
        for (i, j, k) in found {
            match out.last_mut() {
                Some(last) if last.0 + last.2 == i && last.1 + last.2 == j => last.2 += k,
                _ => out.push((i, j, k)),
            }
        }
        out.push((self.a.len(), self.b.len(), 0));
        out
    }
}

/// How to turn `a` into `b`.
pub fn steps(a: &[u32], b: &[u32], skip_popular: bool) -> Vec<Step> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    for (a0, b0, size) in Matcher::new(a, b, skip_popular).matches() {
        if i < a0 || j < b0 {
            out.push(Step { equal: false, a0: i, a1: a0, b0: j, b1: b0 });
        }
        (i, j) = (a0 + size, b0 + size);
        if size > 0 {
            out.push(Step { equal: true, a0, a1: i, b0, b1: j });
        }
    }
    out
}

// ---------------------------------------------------------------- showing differences

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Same,
    Removed,
    Added,
    /// Replaced by another line. Only side by side.
    Changed,
    /// Which lines follow, or how many were left out.
    Note,
}

/// One line of a diff, with its line number on either side.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub kind: Kind,
    pub left_number: Option<usize>,
    pub left: String,
    pub right_number: Option<usize>,
    /// Empty in a unified diff, where `left` holds the line.
    pub right: String,
}

impl Row {
    fn note(text: String) -> Self {
        Self { kind: Kind::Note, left_number: None, left: text, right_number: None, right: String::new() }
    }
}

fn numbered(a: &[String], b: &[String]) -> Vec<Step> {
    let mut numbers = Numbers::default();
    let (a, b) = (numbers.of(a), numbers.of(b));
    steps(&a, &b, true)
}

/// The changes with four unchanged lines around them. Nothing if the texts are equal.
pub fn unified(a: &[String], b: &[String]) -> Vec<Row> {
    const AROUND: usize = 4;
    let mut all = numbered(a, b);
    if all.iter().all(|s| s.equal) {
        return Vec::new();
    }
    if let Some(s) = all.first_mut().filter(|s| s.equal) {
        s.a0 = s.a0.max(s.a1.saturating_sub(AROUND));
        s.b0 = s.b0.max(s.b1.saturating_sub(AROUND));
    }
    if let Some(s) = all.last_mut().filter(|s| s.equal) {
        s.a1 = s.a1.min(s.a0 + AROUND);
        s.b1 = s.b1.min(s.b0 + AROUND);
    }
    let mut groups: Vec<Vec<Step>> = vec![Vec::new()];
    for mut s in all {
        if s.equal && s.a1 - s.a0 > 2 * AROUND {
            groups.last_mut().unwrap().push(Step { a1: s.a0 + AROUND, b1: s.b0 + AROUND, ..s });
            groups.push(Vec::new());
            (s.a0, s.b0) = (s.a1 - AROUND, s.b1 - AROUND);
        }
        groups.last_mut().unwrap().push(s);
    }

    let range = |from: usize, to: usize| match to - from {
        1 => format!("{}", from + 1),
        0 => format!("{from},0"),
        n => format!("{},{n}", from + 1),
    };
    let mut out = Vec::new();
    for group in groups.iter().filter(|g| g.iter().any(|s| !s.equal)) {
        let (first, last) = (group[0], group[group.len() - 1]);
        out.push(Row::note(format!("@@ -{} +{} @@", range(first.a0, last.a1), range(first.b0, last.b1))));
        for s in group {
            if s.equal {
                out.extend((s.a0..s.a1).zip(s.b0..s.b1).map(|(i, j)| Row {
                    kind: Kind::Same,
                    left_number: Some(i + 1),
                    left: a[i].clone(),
                    right_number: Some(j + 1),
                    right: String::new(),
                }));
                continue;
            }
            out.extend((s.a0..s.a1).map(|i| Row {
                kind: Kind::Removed,
                left_number: Some(i + 1),
                left: a[i].clone(),
                right_number: None,
                right: String::new(),
            }));
            out.extend((s.b0..s.b1).map(|j| Row {
                kind: Kind::Added,
                left_number: None,
                left: b[j].clone(),
                right_number: Some(j + 1),
                right: String::new(),
            }));
        }
    }
    out
}

/// Both texts next to each other. Long unchanged stretches are cut to three lines at either end.
pub fn side_by_side(a: &[String], b: &[String]) -> Vec<Row> {
    let mut out = Vec::new();
    for s in numbered(a, b) {
        let (left, right) = (s.a1 - s.a0, s.b1 - s.b0);
        for k in 0..left.max(right) {
            if s.equal && left > 8 && (3..left - 3).contains(&k) {
                if k == 3 {
                    out.push(Row::note(format!("... {} unchanged lines ...", left - 6)));
                }
                continue;
            }
            let (l, r) = (k < left, k < right);
            out.push(Row {
                kind: match (s.equal, l, r) {
                    (true, ..) => Kind::Same,
                    (_, true, true) => Kind::Changed,
                    (_, true, false) => Kind::Removed,
                    _ => Kind::Added,
                },
                left_number: l.then_some(s.a0 + k + 1),
                left: if l { a[s.a0 + k].clone() } else { String::new() },
                right_number: r.then_some(s.b0 + k + 1),
                right: if r { b[s.b0 + k].clone() } else { String::new() },
            });
        }
    }
    out
}

// ---------------------------------------------------------------- merging

/// Lines `from..to` of the original replaced by `with`.
#[derive(Clone, PartialEq)]
struct Change {
    from: usize,
    to: usize,
    with: Vec<u32>,
}

fn changes(base: &[u32], other: &[u32]) -> Vec<Change> {
    let steps = steps(base, other, false);
    steps.iter().filter(|s| !s.equal).map(|s| Change { from: s.a0, to: s.a1, with: other[s.b0..s.b1].to_vec() }).collect()
}

/// Combines two edits of `base`. Returns the lines and how many places clash; `theirs` wins there,
/// as the later mod does in the game. Changes that touch each other count as a clash.
pub fn merge3(base: &[u32], ours: &[u32], theirs: &[u32]) -> (Vec<u32>, usize) {
    let mut all: Vec<(Change, bool)> = changes(base, ours).into_iter().map(|c| (c, false)).collect();
    all.extend(changes(base, theirs).into_iter().map(|c| (c, true)));
    all.sort_by_key(|(c, theirs)| (c.from, c.to, *theirs));

    let (mut out, mut clashes, mut at) = (Vec::new(), 0, 0);
    let mut rest = all.as_slice();
    while let Some((first, _)) = rest.first() {
        let (start, mut end) = (first.from, first.to);
        let mut n = 1;
        while n < rest.len() && rest[n].0.from <= end {
            end = end.max(rest[n].0.to);
            n += 1;
        }
        let side = |theirs: bool| rest[..n].iter().filter(move |(_, t)| *t == theirs).map(|(c, _)| c).collect::<Vec<_>>();
        let (a, b) = (side(false), side(true));
        if !a.is_empty() && !b.is_empty() && a != b {
            clashes += 1;
        }
        out.extend(&base[at..start]);
        at = start;
        for change in if b.is_empty() { a } else { b } {
            out.extend(&base[at..change.from]);
            out.extend(&change.with);
            at = change.to;
        }
        out.extend(&base[at..end]);
        at = end;
        rest = &rest[n..];
    }
    out.extend(&base[at..]);
    (out, clashes)
}

/// Every version combined in load order, or `None` if any of them clash.
pub fn merge_all(base: &[String], versions: &[Vec<String>]) -> Option<Vec<String>> {
    let mut numbers = Numbers::default();
    let base = numbers.of(base);
    let versions: Vec<_> = versions.iter().map(|v| numbers.of(v)).collect();
    let (first, others) = versions.split_first()?;
    let mut merged = first.clone();
    for next in others {
        let (lines, clashes) = merge3(&base, &merged, next);
        if clashes > 0 {
            return None;
        }
        merged = lines;
    }
    Some(merged.into_iter().map(|n| numbers.text(n).to_owned()).collect())
}
