//! Small alphabets with few repeated substrings defeat a match-based codec.
//! A page-local 64-byte dictionary maps four bytes to three six-bit codes.
const HEADER: usize = 64;

pub(super) fn pack(input: &[u8], out: &mut Vec<u8>) -> bool {
    if input.len() < 512 {
        return false;
    }
    let mut present = [false; 256];
    for &b in input {
        present[b as usize] = true;
    }
    let mut index = [0u8; 256];
    let mut dictionary = [0u8; HEADER];
    let mut n = 0;
    for (b, &used) in present.iter().enumerate() {
        if used {
            if n == HEADER {
                return false;
            }
            dictionary[n] = b as u8;
            index[b] = n as u8;
            n += 1;
        }
    }
    out.clear();
    out.extend_from_slice(&dictionary);
    let encode = |group: [u8; 4]| {
        let [a, b, c, d] = group.map(|x| index[x as usize]);
        [a << 2 | b >> 4, b << 4 | c >> 2, c << 6 | d]
    };
    let (groups, tail) = input.as_chunks::<4>();
    out.resize(HEADER + groups.len() * 3, 0);
    for (dest, &group) in out[HEADER..].as_chunks_mut::<3>().0.iter_mut().zip(groups) {
        *dest = encode(group);
    }
    if !tail.is_empty() {
        let mut group = [0; 4];
        group[..tail.len()].copy_from_slice(tail);
        out.extend_from_slice(&encode(group));
    }
    true
}

pub(super) fn unpack(input: &[u8], out: &mut [u8]) -> bool {
    if input.len() != HEADER + out.len().div_ceil(4) * 3 {
        return false;
    }
    let (dict, data) = input.split_at(HEADER);
    let (groups, tail) = out.as_chunks_mut::<4>();
    let mut chunks = data.as_chunks::<3>().0.iter().copied();
    let decode = |[a, b, c]: [u8; 3]| {
        [
            a >> 2,
            (a & 3) << 4 | b >> 4,
            (b & 15) << 2 | c >> 6,
            c & 63,
        ]
        .map(|i| dict[i as usize])
    };
    for (dest, chunk) in groups.iter_mut().zip(&mut chunks) {
        *dest = decode(chunk);
    }
    if let Some(chunk) = chunks.next() {
        tail.copy_from_slice(&decode(chunk)[..tail.len()]);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_alphabet_bounds_and_partial_groups() {
        let mut packed = Vec::new();
        for len in 512..520 {
            let original = (0..len)
                .map(|i| ((i % 64) * 4 + 3) as u8)
                .collect::<Vec<_>>();
            assert!(pack(&original, &mut packed));
            let mut out = vec![0; len];
            assert!(!unpack(&packed[1..], &mut out));
            assert!(unpack(&packed, &mut out));
            assert_eq!(out, original);
        }
        assert!(!pack(
            &(0..520).map(|i| (i % 65) as u8).collect::<Vec<_>>(),
            &mut packed
        ));
    }
}
