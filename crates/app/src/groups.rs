use std::collections::BTreeMap;

const PASSES_MAX: usize = 32;
const ROUNDS_MAX: usize = 24;
const SHARE_LEAST: f64 = 0.03;
const _: () = {
    assert!(PASSES_MAX > 1);
    assert!(ROUNDS_MAX > 1);
    assert!(SHARE_LEAST < 0.1);
};

pub type Pairs = BTreeMap<(usize, usize), f64>;

struct Web {
    held: Vec<Vec<usize>>,
    near: Vec<BTreeMap<usize, f64>>,
    inner: Vec<f64>,
}

impl Web {
    fn new(count: usize, pairs: &Pairs) -> Self {
        let mut near = vec![BTreeMap::new(); count];
        for ((a, b), pull) in pairs {
            assert!(a < b && *b < count);
            near[*a].insert(*b, *pull);
            near[*b].insert(*a, *pull);
        }
        assert_eq!(near.len(), count);
        Self {
            held: (0..count).map(|each| vec![each]).collect(),
            near,
            inner: vec![0.0; count],
        }
    }

    fn settle(&self) -> Option<Vec<usize>> {
        let count = self.held.len();
        let own = |at: usize| self.near[at].values().sum::<f64>() + self.inner[at];
        let weights: Vec<f64> = (0..count).map(own).collect();
        let all = weights.iter().sum::<f64>().max(1.0);
        let mut home: Vec<usize> = (0..count).collect();
        let mut totals = weights.clone();
        let mut moved = false;
        for _ in 0..PASSES_MAX {
            let mut calm = true;
            for at in 0..count {
                let mut pulls: BTreeMap<usize, f64> = BTreeMap::new();
                for (other, pull) in &self.near[at] {
                    *pulls.entry(home[*other]).or_default() += pull;
                }
                totals[home[at]] -= weights[at];
                let gain = |group: usize, pull: f64| pull - weights[at] * totals[group] / all;
                let stay = pulls.get(&home[at]).copied().unwrap_or(0.0);
                let mut best = (home[at], gain(home[at], stay));
                for (group, pull) in &pulls {
                    let won = gain(*group, *pull);
                    if won > best.1 + 1e-9 {
                        best = (*group, won);
                    }
                }
                totals[best.0] += weights[at];
                calm &= best.0 == home[at];
                home[at] = best.0;
            }
            moved |= !calm;
            if calm {
                break;
            }
        }
        assert_eq!(home.len(), count);
        assert!(home.iter().all(|group| *group < count));
        moved.then_some(home)
    }

    fn fold(&self, home: &[usize]) -> Self {
        assert_eq!(home.len(), self.held.len());
        let mut places: Vec<usize> = home.to_vec();
        places.sort_unstable();
        places.dedup();
        let place = |group: usize| places.partition_point(|each| *each < group);
        let mut out = Self {
            held: vec![vec![]; places.len()],
            near: vec![BTreeMap::new(); places.len()],
            inner: vec![0.0; places.len()],
        };
        for (at, group) in home.iter().enumerate() {
            let to = place(*group);
            out.held[to].extend(&self.held[at]);
            out.inner[to] += self.inner[at];
            for (other, pull) in &self.near[at] {
                let far = place(home[*other]);
                if far == to {
                    out.inner[to] += pull;
                } else {
                    *out.near[to].entry(far).or_default() += pull;
                }
            }
        }
        assert!(out.held.len() <= self.held.len());
        out
    }

    fn smallest(&self, sizes: &[u64], most: usize) -> Option<Vec<usize>> {
        let count = self.held.len();
        let size = |at: usize| self.held[at].iter().map(|file| sizes[*file]).sum::<u64>() as f64;
        let all = sizes.iter().sum::<u64>() as f64;
        let least = (0..count).min_by(|a, b| size(*a).total_cmp(&size(*b)))?;
        if count <= 2 || (count <= most && size(least) >= all * SHARE_LEAST) {
            return None;
        }
        let pull = |at: usize| {
            let own = self.near[least].get(&at).copied().unwrap_or(0.0);
            own / size(at).max(1.0).sqrt()
        };
        let others = (0..count).filter(|at| *at != least);
        let into = others.max_by(|a, b| {
            let nearer = pull(*a).total_cmp(&pull(*b));
            nearer.then(size(*b).total_cmp(&size(*a)))
        })?;
        assert!(into != least);
        assert!(into < count);
        Some(
            (0..count)
                .map(|at| if at == least { into } else { at })
                .collect(),
        )
    }
}

pub fn groups(sizes: &[u64], pairs: &Pairs, most: usize) -> Vec<Vec<usize>> {
    assert!(most > 1);
    let mut web = Web::new(sizes.len(), pairs);
    for _ in 0..ROUNDS_MAX {
        let Some(home) = web.settle() else {
            break;
        };
        web = web.fold(&home);
    }
    for _ in 0..sizes.len() {
        let Some(home) = web.smallest(sizes, most) else {
            break;
        };
        web = web.fold(&home);
    }
    let mut held = web.held;
    for files in &mut held {
        files.sort_unstable();
    }
    let size = |files: &[usize]| files.iter().map(|file| sizes[*file]).sum::<u64>();
    held.sort_by(|a, b| size(b).cmp(&size(a)).then(a.cmp(b)));
    assert_eq!(held.iter().map(Vec::len).sum::<usize>(), sizes.len());
    held
}
