//! Minimal, faithful port of the parts of Python `difflib` the legacy report
//! engine uses: `SequenceMatcher.ratio` (Ratcliff/Obershelp) and
//! `get_close_matches` (cutoff + n, nlargest tie semantics).

use std::collections::HashMap;

/// `SequenceMatcher(None, a, b).ratio()` over Unicode code points.
pub fn ratio(left: &str, right: &str) -> f64 {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    let total = left.len() + right.len();
    if total == 0 {
        return 1.0;
    }
    2.0 * matching_chars(&left, &right) as f64 / total as f64
}

/// `real_quick_ratio`: an upper bound on `ratio`, used as a cheap filter.
pub fn real_quick_ratio(left: &str, right: &str) -> f64 {
    let total = left.chars().count() + right.chars().count();
    if total == 0 {
        return 1.0;
    }
    2.0 * left.chars().count().min(right.chars().count()) as f64 / total as f64
}

/// `quick_ratio`: character-count upper bound, used as a cheap filter.
pub fn quick_ratio(left: &str, right: &str) -> f64 {
    let total = left.chars().count() + right.chars().count();
    if total == 0 {
        return 1.0;
    }
    let mut counts: HashMap<char, isize> = HashMap::new();
    for character in right.chars() {
        *counts.entry(character).or_insert(0) += 1;
    }
    let mut matches = 0usize;
    for character in left.chars() {
        if let Some(count) = counts.get_mut(&character) {
            if *count > 0 {
                matches += 1;
                *count -= 1;
            }
        }
    }
    2.0 * matches as f64 / total as f64
}

fn matching_chars(left: &[char], right: &[char]) -> usize {
    let mut queue = vec![(0usize, left.len(), 0usize, right.len())];
    let mut total = 0usize;
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, size) = longest_match(left, right, alo, ahi, blo, bhi);
        if size > 0 {
            total += size;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + size < ahi && j + size < bhi {
                queue.push((i + size, ahi, j + size, bhi));
            }
        }
    }
    total
}

/// `find_longest_match`: earliest start in `a`, then earliest in `b`.
fn longest_match(
    left: &[char],
    right: &[char],
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> (usize, usize, usize) {
    let mut positions: HashMap<char, Vec<usize>> = HashMap::new();
    for j in blo..bhi {
        positions.entry(right[j]).or_default().push(j);
    }
    let mut best = (alo, blo, 0usize);
    for i in alo..ahi {
        let Some(candidates) = positions.get(&left[i]) else {
            continue;
        };
        for &j in candidates {
            if j < blo {
                continue;
            }
            let mut size = 0usize;
            while i + size < ahi && j + size < bhi && left[i + size] == right[j + size] {
                size += 1;
            }
            if size > best.2 {
                best = (i, j, size);
            }
        }
    }
    best
}

/// Python `difflib.get_close_matches`. Ties follow `heapq.nlargest` on
/// `(score, candidate)` tuples: the lexicographically larger name first.
pub fn get_close_matches(
    word: &str,
    possibilities: &[String],
    n: usize,
    cutoff: f64,
) -> Vec<String> {
    if n == 0 || possibilities.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(f64, String)> = Vec::new();
    for candidate in possibilities {
        if real_quick_ratio(word, candidate) < cutoff {
            continue;
        }
        if quick_ratio(word, candidate) < cutoff {
            continue;
        }
        let score = ratio(word, candidate);
        if score >= cutoff {
            scored.push((score, candidate.clone()));
        }
    }
    scored.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| right.1.cmp(&left.1))
    });
    scored.into_iter().take(n).map(|(_, name)| name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratio_matches_python() {
        assert_eq!(ratio("abcde", "abcde"), 1.0);
        assert!((ratio("abcd", "bcde") - 0.75).abs() < 1e-12);
        assert!((ratio("леска 3,0мм", "леска 3,0 мм") - 0.9565).abs() < 1e-4);
        assert!(
            (ratio(
                "материнская плата",
                "материнская плата kllisre b75 m.2 lga 1155"
            ) - 0.5763)
                .abs()
                < 1e-4
        );
    }

    #[test]
    fn close_matches_matches_python_order() {
        let possibilities = ["ape", "apple", "peach", "puppy"]
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            get_close_matches("appel", &possibilities, 3, 0.6),
            vec!["apple".to_string(), "ape".to_string()]
        );
        assert!(get_close_matches("appel", &possibilities, 3, 0.9).is_empty());
    }

    #[test]
    fn quick_ratios_bound_the_real_ratio() {
        let pairs = [("abcde", "abcde"), ("abcd", "bcde"), ("", "abc"), ("леска", "лес")];
        for (left, right) in pairs {
            let real = ratio(left, right);
            assert!(real_quick_ratio(left, right) + 1e-12 >= real);
            assert!(quick_ratio(left, right) + 1e-12 >= real);
            assert!(quick_ratio(left, right) <= real_quick_ratio(left, right) + 1e-12);
        }
    }
}
