//! Offline mutation campaigns. Keep every input small and replayable.
use rand::{Rng, SeedableRng, rngs::StdRng};

pub fn cases(seed: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    let key = std::env::var("PULSE_FUZZ_SEED").map_or(17, |s| s.parse::<u64>().unwrap());
    let rounds = std::env::var("PULSE_FUZZ_CASES").map_or(512, |s| s.parse::<usize>().unwrap());
    assert!((1..=1_000_000).contains(&rounds));
    let mut rng = StdRng::seed_from_u64(key);
    (0..rounds).map(move |i| {
        let mut b = seed.to_vec();
        let pos = rng.gen_range(0..b.len());
        match i % 8 {
            0 if i == 0 => {}
            0 => b[pos..].fill(0xff),
            1 => b.truncate(pos),
            2 => b[pos] ^= 1 << rng.gen_range(0..8),
            3 => {
                b.remove(pos);
            }
            4 => b.insert(pos, rng.r#gen()),
            5 => rng.fill(&mut b[..]),
            6 => b.extend_from_within(pos..),
            _ => rng.fill(&mut b[pos..]),
        }
        b
    })
}
