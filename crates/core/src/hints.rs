//! Click-by-hint labels (Mac `WindowHintKeys`).

pub const ALPHABET: &str = "sadfjklewcmpgh";

/// `count` distinct, prefix-free labels, shortest first, so typing a whole
/// label always picks exactly one target (same algorithm as the Mac app).
pub fn labels(count: usize) -> Vec<String> {
    let alphabet: Vec<String> = ALPHABET.chars().map(|c| c.to_string()).collect();
    if count == 0 {
        return vec![];
    }
    let mut labels = vec![String::new()];
    let mut offset = 0;
    while labels.len() - offset < count || labels.len() == 1 {
        let parent = labels[offset].clone();
        offset += 1;
        for a in &alphabet {
            labels.push(format!("{a}{parent}"));
        }
    }
    let mut chosen: Vec<String> = labels[offset..offset + count].to_vec();
    chosen.sort();
    chosen.into_iter().map(|l| l.chars().rev().collect()).collect()
}

/// Outcome of typing `typed` against `labels`.
#[derive(Debug, PartialEq)]
pub enum Pick {
    Exact(usize),
    Narrow,
    None,
}

pub fn pick(labels: &[String], typed: &str) -> Pick {
    if let Some(i) = labels.iter().position(|l| l == typed) {
        return Pick::Exact(i);
    }
    if labels.iter().any(|l| l.starts_with(typed)) { Pick::Narrow } else { Pick::None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_prefix_free_and_short() {
        for n in [1, 5, 14, 15, 60, 196] {
            let l = labels(n);
            assert_eq!(l.len(), n);
            for (i, a) in l.iter().enumerate() {
                for (j, b) in l.iter().enumerate() {
                    if i != j {
                        assert!(!b.starts_with(a.as_str()), "{a} is a prefix of {b} (n={n})");
                    }
                }
            }
        }
        assert!(labels(14).iter().all(|l| l.len() == 1));
        assert!(labels(20).iter().all(|l| l.len() <= 2));
    }

    #[test]
    fn picking() {
        let l = labels(20);
        assert_eq!(pick(&l, &l[3]), Pick::Exact(3));
        assert_eq!(pick(&l, "zz"), Pick::None);
    }
}
