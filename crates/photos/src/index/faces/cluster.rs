//! Groups faces into persons: average-link agglomerative clustering on the cosine similarity.
//!
//! It is the method that held best on a library with four and a half years of the same children
//! and adults (see the benchmark in the changelog): a child's face changes slowly, so the faces of
//! one year resemble those of the next ones, and the average of all the pairs of two groups still
//! says "the same person" while a single pair of look-alikes does not merge two persons. Chaining
//! the faces that are close in time instead (single link with a time window) fused different
//! persons into one group, and is not offered.
//!
//! The matrix of the similarities is kept in memory: `n²` numbers. It suits a family library per
//! space (a few thousand faces, tens of megabytes); a bigger one must first be cut (by year, or
//! by the persons already named) before it is grouped.

/// The group of each vector (a number from 0, in order of first appearance); two vectors are in the
/// same group when the average similarity of the groups they belong to is at least `threshold`.
/// The vectors are expected to be unit vectors.
pub fn average_link(vectors: &[Vec<f32>], threshold: f32) -> Vec<usize> {
    let n = vectors.len();
    let mut sim = vec![f32::NEG_INFINITY; n * n];
    for i in 0..n {
        for j in 0..i {
            let s: f32 = vectors[i].iter().zip(&vectors[j]).map(|(a, b)| a * b).sum();
            sim[i * n + j] = s;
            sim[j * n + i] = s;
        }
    }
    let mut size = vec![1usize; n];
    let mut alive = vec![true; n];
    let mut owner: Vec<usize> = (0..n).collect();
    // For each live group, the live group it resembles most.
    let best_of = |sim: &[f32], alive: &[bool], i: usize| {
        let mut best = (usize::MAX, f32::NEG_INFINITY);
        for j in 0..n {
            if j != i && alive[j] && sim[i * n + j] > best.1 {
                best = (j, sim[i * n + j]);
            }
        }
        best
    };
    let mut best: Vec<(usize, f32)> = (0..n).map(|i| best_of(&sim, &alive, i)).collect();
    while let Some((a, &(b, s))) = best
        .iter()
        .enumerate()
        .filter(|(i, (j, _))| alive[*i] && *j != usize::MAX)
        .max_by(|x, y| x.1 .1.total_cmp(&y.1 .1))
    {
        if s < threshold {
            break;
        }
        // `b` joins `a`.
        let (sa, sb) = (size[a] as f32, size[b] as f32);
        for c in 0..n {
            if c != a && c != b && alive[c] {
                let merged = (sa * sim[a * n + c] + sb * sim[b * n + c]) / (sa + sb);
                sim[a * n + c] = merged;
                sim[c * n + a] = merged;
            }
        }
        alive[b] = false;
        size[a] += size[b];
        for o in owner.iter_mut().filter(|o| **o == b) {
            *o = a;
        }
        best[a] = best_of(&sim, &alive, a);
        for c in 0..n {
            if alive[c]
                && c != a
                && (best[c].0 == a || best[c].0 == b || sim[c * n + a] > best[c].1)
            {
                best[c] = best_of(&sim, &alive, c);
            }
        }
    }
    let mut number = std::collections::HashMap::new();
    owner
        .into_iter()
        .map(|o| {
            let next = number.len();
            *number.entry(o).or_insert(next)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(v: [f32; 2]) -> Vec<f32> {
        let n = (v[0] * v[0] + v[1] * v[1]).sqrt();
        vec![v[0] / n, v[1] / n]
    }

    #[test]
    fn close_vectors_are_one_person_and_far_ones_are_not() {
        let v = [
            [1.0, 0.0],
            [0.98, 0.1],
            [0.95, -0.1],
            [0.0, 1.0],
            [0.1, 0.97],
            [-1.0, -1.0],
        ]
        .map(unit);
        let groups = average_link(&v, 0.8);
        assert_eq!(groups, vec![0, 0, 0, 1, 1, 2]);
    }

    #[test]
    fn a_slow_drift_stays_one_person_while_a_chain_of_two_does_not_pull_a_stranger_in() {
        // Ten faces turning by 6° each: the first and the last are 54° apart (cosine 0.59), but the
        // average of the pairs of the two halves stays high.
        let drift: Vec<Vec<f32>> = (0..10)
            .map(|k| {
                let a = (k as f32 * 6.0).to_radians();
                vec![a.cos(), a.sin()]
            })
            .collect();
        assert!(average_link(&drift, 0.7).iter().all(|g| *g == 0));
        // A stranger at 90° from the start is not pulled in by the chain.
        let mut with_stranger = drift;
        with_stranger.push(vec![0.0, 1.0].into_iter().map(|x: f32| x).collect());
        let groups = average_link(&with_stranger, 0.9);
        assert_ne!(groups[0], groups[10]);
    }

    #[test]
    fn nothing_and_one_are_handled() {
        assert!(average_link(&[], 0.5).is_empty());
        assert_eq!(average_link(&[vec![1.0, 0.0]], 0.5), vec![0]);
    }
}
