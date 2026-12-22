const IDR: u8 = 5;
const SPS: u8 = 7;
const PPS: u8 = 8;

pub fn units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = start_code(data).map_or(&[][..], |at| &data[at + 3..]);
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let (unit, next) = match start_code(rest) {
            Some(at) => (&rest[..at], &rest[at + 3..]),
            None => (rest, &[][..]),
        };
        rest = next;
        // A four-byte start code's leading zero trails the unit before it.
        let end = unit.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        Some(&unit[..end])
    })
    .filter(|unit| !unit.is_empty())
}

fn start_code(data: &[u8]) -> Option<usize> {
    data.windows(3).position(|w| w == [0, 0, 1])
}

fn kind(unit: &[u8]) -> u8 {
    unit[0] & 0x1f
}

pub fn is_key(data: &[u8]) -> bool {
    units(data).any(|u| kind(u) == IDR)
}

/// The newest SPS and PPS, so every keyframe can carry them and a viewer that
/// joins mid-share can start at any keyframe.
#[derive(Default)]
pub struct ParamSets(Vec<u8>);

impl ParamSets {
    pub fn complete(&mut self, au: &mut Vec<u8>) {
        let mut sets = Vec::new();
        for unit in units(au).filter(|u| matches!(kind(u), SPS | PPS)) {
            sets.extend_from_slice(&[0, 0, 0, 1]);
            sets.extend_from_slice(unit);
        }
        if !sets.is_empty() {
            self.0 = sets;
        } else if is_key(au) {
            au.splice(0..0, self.0.iter().copied());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Any unit of this kind. As encoders make sure, it has no start code
    /// inside and doesn't end with a zero.
    fn unit(kind: u8, rng: &mut fastrand::Rng) -> Vec<u8> {
        let mut unit = vec![rng.u8(..4) << 5 | kind];
        for _ in 0..rng.usize(..20) {
            let zeros = rng.usize(..3);
            unit.extend_from_slice(&[0, 0][..zeros]);
            unit.push(rng.u8(2..));
        }
        unit
    }

    /// A stream as an encoder writes one: frames of several units after start
    /// codes of either length, with parameter sets only now and then. The
    /// units read back as they were written, and once there were any sets,
    /// every keyframe has the newest ones, so a viewer can start at it.
    /// Nothing else changes.
    #[test]
    fn a_viewer_can_start_at_any_keyframe() {
        let mut rng = fastrand::Rng::with_seed(1);
        for _ in 0..100 {
            let (mut sets, mut newest) = (ParamSets::default(), Vec::new());
            for frame in 0..30 {
                let key = frame == 0 || rng.u8(..5) == 0;
                let own_sets = frame == 0 || rng.u8(..5) == 0;
                let mut written = Vec::new();
                if own_sets {
                    newest = vec![unit(SPS, &mut rng), unit(PPS, &mut rng)];
                    written.clone_from(&newest);
                }
                let slice = if key { IDR } else { 1 };
                written.extend([6, slice, slice].map(|kind| unit(kind, &mut rng)));
                let mut au = Vec::new();
                for unit in &written {
                    au.extend_from_slice(if rng.bool() { &[0, 0, 0, 1] } else { &[0, 0, 1] });
                    au.extend_from_slice(unit);
                }
                assert!(units(&au).eq(written.iter().map(Vec::as_slice)), "{au:?}");
                assert_eq!(is_key(&au), key, "{au:?}");

                let before = au.clone();
                sets.complete(&mut au);
                if key && !own_sets {
                    assert!(units(&au).eq(newest.iter().chain(&written).map(Vec::as_slice)), "{au:?}");
                } else {
                    assert_eq!(au, before);
                }
            }
        }
    }
}
