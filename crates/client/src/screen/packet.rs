use std::collections::VecDeque;
use std::time::{Duration, Instant};

use t7_proto::voice::{MAX_ACCESS_UNIT, MAX_VIDEO_PAYLOAD};

use super::AccessUnit;

pub const FRAME_PACE: Duration = Duration::from_millis(16);
const MAX_BURST: usize = 32;
pub const STALE_AFTER: Duration = Duration::from_millis(100);
pub const PART_GAP_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoPart<'a> {
    pub frame: u32,
    pub part: u16,
    pub parts: u16,
    pub key: bool,
    pub payload: &'a [u8],
}

pub fn packetize(au: &AccessUnit) -> impl Iterator<Item = VideoPart<'_>> {
    debug_assert!(au.data.len() <= MAX_ACCESS_UNIT);
    let parts = au.data.len().div_ceil(MAX_VIDEO_PAYLOAD) as u16;
    au.data.chunks(MAX_VIDEO_PAYLOAD).enumerate().map(move |(i, payload)| VideoPart {
        frame: au.frame,
        part: i as u16,
        parts,
        key: au.key,
        payload,
    })
}

/// Spreads each access unit's parts evenly over [`FRAME_PACE`] from when it
/// arrives, so a keyframe doesn't leave in one burst. A newer access unit
/// makes the rest of the older ones due at once.
#[derive(Default)]
pub struct Pacer {
    queue: VecDeque<Sending>,
    skipping: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Pushed {
    Queued,
    TooLarge,
    Stale,
    Skipped,
}

struct Sending {
    au: AccessUnit,
    parts: usize,
    sent: usize,
    since: Instant,
}

impl Pacer {
    pub fn push(&mut self, au: AccessUnit, encoded_at: Instant, now: Instant) -> Pushed {
        if au.data.len() > MAX_ACCESS_UNIT {
            self.skipping = true;
            return Pushed::TooLarge;
        }
        let stale = !au.key && now.saturating_duration_since(encoded_at) > STALE_AFTER;
        if stale && !self.skipping {
            self.skipping = true;
            return Pushed::Stale;
        }
        if au.key {
            self.skipping = false;
            self.drop_unstarted();
        } else if self.skipping {
            return Pushed::Skipped;
        }
        let parts = au.data.len().div_ceil(MAX_VIDEO_PAYLOAD);
        if parts > 0 {
            self.queue.push_back(Sending { au, parts, sent: 0, since: now });
        }
        Pushed::Queued
    }

    fn drop_unstarted(&mut self) {
        self.queue.retain(|s| s.sent > 0);
    }

    pub fn next_at(&self) -> Option<Instant> {
        let first = self.queue.front()?;
        Some(if self.queue.len() > 1 { first.since } else { first.due_at(first.sent) })
    }

    /// Hands `send` the parts due by `now` in order, at most [`MAX_BURST`] of them.
    pub fn send_due(&mut self, now: Instant, mut send: impl FnMut(VideoPart<'_>)) {
        let mut budget = MAX_BURST;
        while budget > 0 {
            let superseded = self.queue.len() > 1;
            let Some(s) = self.queue.front_mut() else { return };
            let due = if superseded { s.parts } else { s.due_by(now) };
            let n = due.saturating_sub(s.sent).min(budget);
            packetize(&s.au).skip(s.sent).take(n).for_each(&mut send);
            s.sent += n;
            budget -= n;
            if s.sent < s.parts {
                return;
            }
            self.queue.pop_front();
        }
    }
}

impl Sending {
    fn due_at(&self, i: usize) -> Instant {
        let nanos = (FRAME_PACE.as_nanos() * i as u128).div_ceil(self.parts as u128);
        self.since + Duration::from_nanos(nanos as u64)
    }

    fn due_by(&self, now: Instant) -> usize {
        let elapsed = now.saturating_duration_since(self.since).as_nanos();
        ((elapsed * self.parts as u128 / FRAME_PACE.as_nanos()) as usize + 1).min(self.parts)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Assembled {
    /// The next access unit to decode: a keyframe, or the frame right after
    /// the last one handed out.
    Frame(AccessUnit),
    /// A frame was lost, so the ones after it can't be decoded. Nothing comes
    /// out until a keyframe does: ask the sharer for one.
    NeedKeyframe,
}

/// Puts one sharer's access units back together from their parts, which may
/// arrive in any order, twice, or not at all.
#[derive(Default)]
pub struct Assembler {
    pending: Option<Pending>,
    newest: Option<u32>,
    decodable: Option<u32>,
    abandoned: u32,
}

struct Pending {
    frame: u32,
    last_part_at: Instant,
    key: bool,
    parts: Vec<Option<Vec<u8>>>,
    missing: usize,
}

impl Assembler {
    pub fn push(&mut self, part: VideoPart<'_>, now: Instant) -> Option<Assembled> {
        if self.newest.is_some_and(|n| part.frame <= n) {
            return None;
        }
        match &self.pending {
            Some(p) if p.frame > part.frame => return None,
            Some(p) if p.frame < part.frame => self.abandon(),
            _ => {}
        }
        let p = self.pending.get_or_insert_with(|| Pending {
            frame: part.frame,
            last_part_at: now,
            key: part.key,
            parts: vec![None; usize::from(part.parts)],
            missing: usize::from(part.parts),
        });
        if p.key != part.key || p.parts.len() != usize::from(part.parts) {
            return None;
        }
        let Some(slot @ None) = p.parts.get_mut(usize::from(part.part)) else { return None };
        *slot = Some(part.payload.to_vec());
        p.last_part_at = now;
        p.missing -= 1;
        if p.missing > 0 {
            return None;
        }
        let p = self.pending.take().expect("just completed");
        Some(self.finish(p))
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|p| p.last_part_at + PART_GAP_TIMEOUT)
    }

    pub fn give_up_if_overdue(&mut self, now: Instant) {
        if self.deadline().is_some_and(|at| at <= now) {
            self.abandon();
        }
    }

    fn abandon(&mut self) {
        let p = self.pending.take().expect("a frame to abandon");
        self.newest = Some(p.frame);
        self.decodable = None;
        self.abandoned += 1;
    }

    pub fn abandoned(&self) -> u32 {
        self.abandoned
    }

    pub fn wait_for_keyframe(&mut self) {
        self.decodable = None;
    }

    pub fn waiting_for_keyframe(&self) -> bool {
        self.decodable.is_none()
    }

    fn finish(&mut self, p: Pending) -> Assembled {
        self.newest = Some(p.frame);
        let follows = self.decodable.and_then(|d| d.checked_add(1)) == Some(p.frame);
        if p.key || follows {
            self.decodable = Some(p.frame);
            let data = p.parts.into_iter().flatten().collect::<Vec<_>>().concat();
            Assembled::Frame(AccessUnit { frame: p.frame, key: p.key, data })
        } else {
            self.decodable = None;
            Assembled::NeedKeyframe
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sharer's frames of any size at any time, some held up on the way,
    /// sent whenever the pacer says something is due. Each frame leaves whole,
    /// in order and spread evenly over the frame interval, in small bursts;
    /// frames nobody could decode, or that a keyframe replaces, don't leave.
    #[test]
    fn frames_leave_whole_in_order_and_evenly_spread() {
        for seed in 0..60 {
            let mut rng = fastrand::Rng::with_seed(seed);
            let start = Instant::now() + Duration::from_secs(1);
            let mut pacer = Pacer::default();
            // By frame: when it came, how many parts, and how many left.
            let mut came: Vec<Option<(Instant, usize, usize)>> = Vec::new();
            let mut waiting: VecDeque<usize> = VecDeque::new();
            let mut broken = false;
            let mut now = start;
            let mut resumed = start;
            for frame in 0..60u32 {
                let key = rng.u8(..) < 40;
                let len = match rng.u8(..) {
                    0..30 => MAX_ACCESS_UNIT,
                    30..45 => MAX_ACCESS_UNIT + 1,
                    45..90 => rng.usize(1..=MAX_ACCESS_UNIT),
                    _ => rng.usize(1..=4 * MAX_VIDEO_PAYLOAD),
                };
                let age = STALE_AFTER * rng.u32(0..=110) / 100;
                let au = AccessUnit { frame, key, data: vec![frame as u8; len] };
                let queued = len <= MAX_ACCESS_UNIT && (key || !broken && age <= STALE_AFTER);
                let expected = match () {
                    () if len > MAX_ACCESS_UNIT => Pushed::TooLarge,
                    () if queued => Pushed::Queued,
                    () if broken => Pushed::Skipped,
                    () => Pushed::Stale,
                };
                assert_eq!(pacer.push(au, now.checked_sub(age).unwrap(), now), expected, "seed {seed}, frame {frame}");
                broken = !queued;
                if queued && key {
                    waiting.retain(|&f| came[f].is_some_and(|(.., left)| left > 0));
                }
                came.push(queued.then(|| (now, len.div_ceil(MAX_VIDEO_PAYLOAD), 0)));
                if queued {
                    waiting.push_back(frame as usize);
                }

                let next_frame = now + Duration::from_micros(rng.u64(0..40_000));
                // Now and then the thread that sends is held up, and frames wait.
                if rng.u8(0..4) == 0 {
                    (now, resumed) = (next_frame, next_frame);
                    continue;
                }
                while let Some(due) = pacer.next_at().filter(|&at| at <= next_frame) {
                    now = now.max(due);
                    let mut burst = 0;
                    pacer.send_due(now, |part| {
                        let sending = *waiting.front().expect("nothing else to send");
                        let superseded = waiting.len() > 1;
                        let (since, parts, left) = came[sending].as_mut().unwrap();
                        let what = (part.frame as usize, usize::from(part.part), usize::from(part.parts));
                        assert_eq!(what, (sending, *left, *parts), "seed {seed}: out of order");
                        let share = FRAME_PACE.mul_f64(*left as f64 / *parts as f64);
                        let early = (*since + share).saturating_duration_since(now);
                        assert!(superseded || early < Duration::from_micros(1), "seed {seed}: {early:?} early");
                        *left += 1;
                        if *left == *parts {
                            let late = now.saturating_duration_since((*since + FRAME_PACE).max(resumed));
                            assert!(superseded || late.is_zero(), "seed {seed}: {late:?} late");
                            waiting.pop_front();
                        }
                        burst += 1;
                    });
                    assert!((1..=32).contains(&burst), "seed {seed}: {burst} parts at once");
                }
                assert!(waiting.len() <= 1, "seed {seed}: a frame that a newer one overtook leaves at once");
                now = next_frame;
            }
        }
    }

    #[test]
    fn a_frame_missing_parts_is_given_up_on_after_its_deadline() {
        let t0 = Instant::now();
        let mut assembler = Assembler::default();
        assert_eq!(assembler.deadline(), None);

        let key = VideoPart { frame: 0, part: 0, parts: 1, key: true, payload: b"key" };
        assert!(matches!(assembler.push(key, t0), Some(Assembled::Frame(_))));
        assert!(!assembler.waiting_for_keyframe());
        assert_eq!(assembler.deadline(), None);

        let p0 = VideoPart { frame: 1, part: 0, parts: 3, key: false, payload: b"a" };
        assert_eq!(assembler.push(p0, t0), None);
        assert_eq!(assembler.deadline(), Some(t0 + PART_GAP_TIMEOUT));

        assembler.give_up_if_overdue((t0 + PART_GAP_TIMEOUT).checked_sub(Duration::from_millis(1)).unwrap());
        assert!(!assembler.waiting_for_keyframe());
        assert_eq!(assembler.deadline(), Some(t0 + PART_GAP_TIMEOUT));

        let t1 = t0 + PART_GAP_TIMEOUT / 2;
        let p1 = VideoPart { frame: 1, part: 1, parts: 3, key: false, payload: b"b" };
        assert_eq!(assembler.push(p1, t1), None);
        assert_eq!(assembler.deadline(), Some(t1 + PART_GAP_TIMEOUT));

        assembler.give_up_if_overdue(t0 + PART_GAP_TIMEOUT);
        assert!(!assembler.waiting_for_keyframe());

        assembler.give_up_if_overdue(t1 + PART_GAP_TIMEOUT);
        assert_eq!(assembler.deadline(), None);
        assert!(assembler.waiting_for_keyframe());

        let p2 = VideoPart { frame: 1, part: 2, parts: 3, key: false, payload: b"c" };
        assert_eq!(assembler.push(p2, t1 + PART_GAP_TIMEOUT + Duration::from_millis(5)), None);
        assert_eq!(assembler.deadline(), None);
        assert!(assembler.waiting_for_keyframe());

        let delta = VideoPart { frame: 2, part: 0, parts: 1, key: false, payload: b"d" };
        assert_eq!(
            assembler.push(delta, t1 + PART_GAP_TIMEOUT + Duration::from_millis(10)),
            Some(Assembled::NeedKeyframe)
        );

        let recovery = VideoPart { frame: 3, part: 0, parts: 1, key: true, payload: b"k2" };
        assert!(matches!(
            assembler.push(recovery, t1 + PART_GAP_TIMEOUT + Duration::from_millis(20)),
            Some(Assembled::Frame(au)) if au.frame == 3 && au.key && au.data == b"k2"
        ));
        assert!(!assembler.waiting_for_keyframe());
    }

    #[test]
    fn parts_that_disagree_with_their_frame_are_dropped() {
        let now = Instant::now();
        let mut assembler = Assembler::default();
        let p0 = VideoPart { frame: 0, part: 0, parts: 2, key: true, payload: b"head" };
        assert_eq!(assembler.push(p0, now), None);

        let wrong_count = VideoPart { part: 1, parts: 5, payload: b"bad1", ..p0 };
        assert_eq!(assembler.push(wrong_count, now), None);

        let wrong_key = VideoPart { part: 1, key: false, payload: b"bad2", ..p0 };
        assert_eq!(assembler.push(wrong_key, now), None);

        let out_of_range = VideoPart { part: 9, parts: 2, payload: b"bad3", ..p0 };
        assert_eq!(assembler.push(out_of_range, now), None);

        let p1 = VideoPart { part: 1, payload: b"tail", ..p0 };
        assert_eq!(
            assembler.push(p1, now),
            Some(Assembled::Frame(AccessUnit { frame: 0, key: true, data: b"headtail".to_vec() }))
        );
    }
}
