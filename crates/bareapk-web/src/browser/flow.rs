//! When a picture of a page is asked for. The browser sends pictures by itself while a page moves, but it leaves some out while
//! others are on their way, also the last one before the page is still. It sends none of a page that does not change.

use std::time::{Duration, Instant};

/// Pictures that come closer than this belong to a movement.
const MOVEMENT: Duration = Duration::from_millis(120);
/// The same on a computer that needs very long for a picture.
const LONGEST: Duration = Duration::from_secs(2);
/// After this time without a picture, one is asked for.
const STILL: Duration = Duration::from_millis(80);
/// So many pictures of a movement make the page a fast one.
const FEW: u32 = 3;
/// So often in a row one is asked for.
const TRIES: u32 = 5;
/// So long after a question one picture also comes by itself, if any do.
const SIGN: Duration = Duration::from_millis(500);
/// So often in a row the browser is told again to send pictures.
const STARTS: u32 = 3;
/// For a question the browser draws the page again and sends that too, often twice, until so long after the answer.
const ECHO: Duration = Duration::from_millis(500);
/// A question that has no answer after this time never gets one.
const UNANSWERED: Duration = Duration::from_secs(5);

/// Whether the browser took a picture only because of the last question. It can differ a little from the answer, and it is no
/// movement of the page.
pub fn is_echo(taken: Instant, asked: Option<Instant>, answered: Option<Instant>) -> bool {
    asked.is_some_and(|asked| {
        let is_open = answered.is_none_or(|at| at < asked) && taken < asked + UNANSWERED;
        taken >= asked && (is_open || answered.is_some_and(|at| at >= asked && taken < at + ECHO))
    })
}

#[derive(Debug)]
struct Wish {
    /// A picture has to be newer than this.
    since: Instant,
    due: Instant,
}

/// What to do now for the picture of a page.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Look again at this time.
    Wait(Instant),
    /// Ask for a picture.
    Ask,
    /// Tell the browser again to send pictures: sharp ones, because the page is still, or because it has stopped to send them.
    Start,
    Nothing,
}

/// How pictures come: sharp ones of a still page, fast ones of a moving page.
#[derive(Debug, Default)]
pub struct Flow {
    is_fast: bool,
    /// When the browser took the newest picture.
    last: Option<Instant>,
    /// The same for the newest one that was no cursor.
    moved: Option<Instant>,
    /// The same for the newest one that changed only a cursor, for the newest one that changed something else, and for the
    /// newest one that differs from the one before it at all. A browser also sends some that differ in nothing.
    blinked: Option<Instant>,
    changed: Option<Instant>,
    differed: Option<Instant>,
    /// When the picture before was read here, and when the one before that. The browser sends three without an answer. It throws
    /// the next ones away, and nobody hears of it.
    read: Option<Instant>,
    read_before: Option<Instant>,
    close_ones: u32,
    /// Without a picture for this time the movement is over.
    pause: Duration,
    wish: Option<Wish>,
    /// When one was asked for. The browser draws the page again for that, and so another one comes by itself.
    asked: Option<Instant>,
    tries: u32,
    starts: u32,
    /// There was a question since the page has changed.
    has_looked: bool,
}

impl Flow {
    pub fn is_fast(&self) -> bool {
        self.is_fast
    }

    /// Wants a picture of the page as it is now. Gives the time to look for it.
    pub fn want(&mut self, now: Instant) -> Instant {
        self.wish = Some(Wish { since: now, due: now + STILL });
        now + STILL
    }

    /// Wants a picture again, if that has not been in vain too often.
    pub fn want_again(&mut self, now: Instant) -> Option<Instant> {
        (self.tries < TRIES).then(|| self.want(now))
    }

    /// Counts a picture that came by itself. `is_new` is false for one that shows nothing new, or only came because of a
    /// question. True if the page needs fast pictures from now on.
    pub fn came(&mut self, taken: Instant, now: Instant, is_new: bool) -> bool {
        self.has_looked &= !is_new;
        if is_new {
            self.changed = self.changed.max(Some(taken));
        }
        let was_asked_for = self.asked.take_if(|asked| *asked <= taken).is_some();
        self.starts = 0;
        // Three can be on their way at the same time.
        self.pause = (now.saturating_duration_since(taken) * FEW).clamp(MOVEMENT, LONGEST);
        let gap = self.last.map(|last| taken.saturating_duration_since(last));
        self.last = self.last.max(Some(taken));
        self.moved = self.last;
        let is_before = |read: Option<Instant>| read.is_some_and(|read| taken < read);
        // A change behind three pictures is lost for certain. So a question is right, whatever came of the one before.
        let (can_miss_one, was_third) = (is_before(self.read), is_before(self.read_before));
        self.reads(now);
        let is_alone = !can_miss_one && (was_asked_for || gap.is_none_or(|gap| gap >= self.pause));
        // An animation that nobody sees is no movement. But behind an equal picture the browser can have left out a new one.
        if !is_new && !self.is_fast {
            if was_third || can_miss_one && !self.has_looked {
                self.wish = Some(Wish { since: taken, due: taken + self.pause });
            }
            return false;
        }
        // Without this, each question about a still page would lead to the next one.
        if self.has_looked || is_alone {
            self.close_ones = 0;
            return false;
        }
        (self.close_ones, self.tries) = (self.close_ones + 1, 0);
        let turns = !self.is_fast && self.close_ones >= FEW;
        self.is_fast |= turns;
        if !self.is_fast && self.wish.as_ref().is_none_or(|wish| wish.since < taken) {
            self.wish = Some(Wish { since: taken, due: taken + self.pause });
        }
        turns
    }

    fn reads(&mut self, now: Instant) {
        (self.read_before, self.read) = (self.read, Some(now));
    }

    /// Counts a picture of a cursor that blinks. It ends no movement and makes none.
    pub fn blinked(&mut self, taken: Instant, now: Instant) {
        self.asked.take_if(|asked| *asked <= taken);
        self.reads(now);
        (self.starts, self.close_ones) = (0, 0);
        self.last = self.last.max(Some(taken));
        self.blinked = self.blinked.max(Some(taken));
    }

    /// Counts a small picture of a page at rest. It shows that pictures come, and it is none for the screen.
    pub fn beats(&mut self, taken: Instant, now: Instant) {
        self.asked.take_if(|asked| *asked <= taken);
        self.reads(now);
        self.starts = 0;
    }

    /// Whether only a cursor has changed after this time. Then the page looks as it did, and a question about it that has no
    /// answer yet tells nothing new. On a busy computer a browser can leave one open for many seconds.
    pub fn rests_since(&self, asked: Instant) -> bool {
        self.blinked.is_some_and(|at| at >= asked && self.changed.is_none_or(|changed| changed <= at))
    }

    /// Notes a picture that is not the same as the one before it.
    pub fn differs(&mut self, taken: Instant) {
        self.differed = self.differed.max(Some(taken));
    }

    /// Whether pictures have been the same for this time.
    pub fn was_still(&self, taken: Instant, time: Duration) -> bool {
        self.differed.is_some_and(|last| taken >= last + time)
    }

    /// If no picture that was taken later has come.
    pub fn is_newest(&self, taken: Instant) -> bool {
        self.last.is_none_or(|last| last <= taken)
    }

    /// Counts a picture that was asked for at this time.
    pub fn answered(&mut self, asked: Instant) {
        if self.is_newest(asked) {
            self.last = Some(asked);
            self.is_right();
        }
    }

    /// Somebody asks for a picture now, whatever is wanted. Another one comes by itself with the answer.
    pub fn asks(&mut self, now: Instant) {
        (self.asked, self.has_looked) = (Some(now), true);
    }

    /// Nobody sees the page any more, so nobody wants a picture.
    pub fn is_hidden(&mut self) {
        (self.wish, self.asked) = (None, None);
    }

    /// Whether a picture is wanted that nobody has asked for yet.
    pub fn is_awaited(&self) -> bool {
        self.wish.is_some()
    }

    /// The picture that shows is the present one.
    pub fn is_right(&mut self) {
        self.tries = 0;
    }

    pub fn next(&mut self, now: Instant) -> Step {
        if self.wish.as_ref().is_some_and(|wish| self.last.is_some_and(|last| last > wish.since)) {
            self.wish = None;
        }
        if let Some(wish) = &self.wish {
            if now < wish.due {
                return Step::Wait(wish.due);
            }
            self.wish = None;
            self.asks(now);
            self.tries += 1;
            return Step::Ask;
        }
        if let Some(asked) = self.asked {
            if now < asked + SIGN {
                return Step::Wait(asked + SIGN);
            }
            self.asked = None;
            if self.starts < STARTS {
                self.starts += 1;
                return Step::Start;
            }
        }
        match self.moved {
            Some(moved) if self.is_fast => {
                if now < moved + self.pause {
                    return Step::Wait(moved + self.pause);
                }
                let Flow { last, blinked, changed, differed, .. } = *self;
                *self = Flow { last, blinked, changed, differed, ..Flow::default() };
                Step::Start
            }
            _ => Step::Nothing,
        }
    }
}

/// Questions for a picture. A browser can leave one without an answer, for example while the document changes, and answer the next
/// one. So only the newest counts.
#[derive(Debug, Default)]
pub struct Questions {
    pub newest: Option<Instant>,
    /// The newest one that has an outcome.
    ended: Option<Instant>,
    /// Those for which the browser still makes a picture.
    at_work: Vec<Instant>,
}

impl Questions {
    pub fn ends(&mut self, asked: Instant) {
        self.ended = self.ended.max(Some(asked));
    }

    pub fn begins(&mut self, asked: Instant) {
        self.newest = Some(asked);
        self.at_work.push(asked);
    }

    /// The browser has given an answer, whatever it is. It gives none to an older question after that.
    pub fn is_told(&mut self, asked: Instant) {
        self.at_work.retain(|other| *other > asked);
    }

    /// Until when the browser may be at work for a question.
    pub fn busy_until(&self, now: Instant) -> Option<Instant> {
        self.at_work.last().map(|asked| *asked + UNANSWERED).filter(|until| *until > now)
    }

    /// When the question was asked that somebody still waits for.
    pub fn open(&self) -> Option<Instant> {
        self.newest.filter(|asked| self.ended.is_none_or(|ended| ended < *asked))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times() -> impl Fn(u64) -> Instant {
        let start = Instant::now();
        move |ms| start + Duration::from_millis(ms)
    }

    #[test]
    fn a_lost_question_is_open_only_until_the_next_one_ends() {
        let at = times();
        let mut asked = Questions::default();
        assert_eq!(asked.open(), None);
        for ms in [0, 80] {
            asked.newest = Some(at(ms));
            assert_eq!(asked.open(), Some(at(ms)));
        }
        // The first one never ends.
        asked.ends(at(80));
        assert_eq!(asked.open(), None);
        // An answer that comes late ends no newer question.
        asked.newest = Some(at(1500));
        asked.ends(at(0));
        assert_eq!(asked.open(), Some(at(1500)));
        asked.ends(at(1500));
        assert_eq!(asked.open(), None);
    }

    #[test]
    fn the_browser_is_at_work_until_it_answers() {
        let at = times();
        let mut asked = Questions::default();
        assert_eq!(asked.busy_until(at(0)), None);
        asked.begins(at(0));
        asked.begins(at(100));
        assert_eq!(asked.busy_until(at(200)), Some(at(5100)));
        asked.is_told(at(0));
        assert_eq!(asked.busy_until(at(200)), Some(at(5100)));
        // The browser has lost it.
        assert_eq!(asked.busy_until(at(5100)), None);
        asked.begins(at(6000));
        asked.is_told(at(6000));
        assert_eq!(asked.busy_until(at(6001)), None);
    }

    #[test]
    fn a_hidden_page_wants_no_picture() {
        let at = times();
        let mut flow = Flow::default();
        flow.want(at(0));
        flow.is_hidden();
        assert_eq!(flow.next(at(500)), Step::Nothing);
    }

    #[test]
    fn asks_for_a_picture_of_a_still_page() {
        let at = times();
        let mut flow = Flow::default();
        assert_eq!(flow.want(at(0)), at(80));
        assert_eq!(flow.next(at(10)), Step::Wait(at(80)));
        assert_eq!(flow.next(at(80)), Step::Ask);
        assert!(!flow.came(at(85), at(95), true));
        flow.answered(at(80));
        assert_eq!(flow.next(at(100)), Step::Nothing);
        // One that came by itself is as good.
        flow.want(at(200));
        flow.came(at(210), at(230), true);
        assert_eq!(flow.next(at(300)), Step::Nothing);
    }

    #[test]
    fn asks_after_a_short_movement() {
        let at = times();
        let mut flow = Flow::default();
        assert!(!flow.came(at(0), at(20), true));
        assert_eq!(flow.next(at(500)), Step::Nothing);
        assert!(!flow.came(at(1000), at(1020), true) && !flow.came(at(1016), at(1040), true));
        assert_eq!(flow.next(at(1040)), Step::Wait(at(1136)));
        assert_eq!(flow.next(at(1136)), Step::Ask);
        // The browser draws the page for the question. That is no movement, and so the questions end.
        assert!(!flow.came(at(1140), at(1160), true));
        assert!(!flow.is_newest(at(1136)));
        flow.answered(at(1136));
        flow.is_right();
        assert_eq!(flow.next(at(1200)), Step::Nothing);
    }

    #[test]
    fn a_slow_computer_gets_more_time() {
        let at = times();
        let mut flow = Flow::default();
        // Each picture needs 300 ms, so these three belong together.
        assert!(!flow.came(at(0), at(300), true) && !flow.came(at(400), at(700), true));
        assert_eq!(flow.next(at(700)), Step::Wait(at(1300)));
    }

    #[test]
    fn asks_after_a_standstill() {
        let at = times();
        let mut flow = Flow::default();
        // Nobody read the first picture until the second one was there, so the browser can have left out a third one.
        assert!(!flow.came(at(0), at(3000), true) && !flow.came(at(2500), at(3010), true));
        assert!(matches!(flow.next(at(3010)), Step::Wait(_)));
        assert_eq!(flow.next(at(4100)), Step::Ask);
        // The answer is read before the next one is taken, and that is the end.
        assert!(!flow.came(at(4110), at(4130), true));
        flow.answered(at(4100));
        assert_eq!(flow.next(at(5000)), Step::Nothing);
    }

    #[test]
    fn asks_behind_three_equal_pictures() {
        let at = times();
        let mut flow = Flow::default();
        assert!(!flow.came(at(0), at(20), true));
        flow.asks(at(1000));
        flow.answered(at(1000));
        // Two pictures come because of the question. The page looks as before, and that is the end.
        assert!(!flow.came(at(1010), at(1100), false) && !flow.came(at(1030), at(1120), false));
        assert_eq!(flow.next(at(1120)), Step::Nothing);
        // A third one left while nobody had read the first two. What changed after it has no picture.
        assert!(!flow.came(at(1050), at(1140), false));
        assert!(matches!(flow.next(at(1140)), Step::Wait(_)));
        assert_eq!(flow.next(at(1500)), Step::Ask);
        flow.answered(at(1500));
        assert_eq!(flow.next(at(1500) + SIGN), Step::Start);
    }

    #[test]
    fn a_page_that_moves_gets_fast_pictures() {
        let at = times();
        let mut flow = Flow::default();
        let turns: Vec<_> = (0..6).map(|i| flow.came(at(i * 16), at(i * 16 + 10), true)).collect();
        assert_eq!(turns, [false, false, false, true, false, false]);
        flow.want(at(81));
        flow.came(at(96), at(106), true);
        assert_eq!(flow.next(at(106)), Step::Wait(at(216)));
        assert_eq!(flow.next(at(216)), Step::Start);
        assert!(!flow.is_fast());
    }

    #[test]
    fn a_cursor_is_no_movement() {
        let at = times();
        // The computer needs 200 ms for a picture, which is long for two that are 500 ms apart.
        let blinks = |flow: &mut Flow, from: u64| {
            (0..20)
                .filter(|i| {
                    let taken = from + i * 500;
                    flow.blinked(at(taken), at(taken + 200));
                    (taken + 200..taken + 700).step_by(20).any(|ms| flow.next(at(ms)) == Step::Ask)
                })
                .count()
        };
        let mut flow = Flow::default();
        assert!(!flow.came(at(0), at(200), true) && !flow.came(at(500), at(700), true));
        // What has changed before is asked for once.
        assert!(flow.is_awaited());
        assert_eq!(flow.next(at(1100)), Step::Ask);
        flow.answered(at(1100));
        assert!(!flow.rests_since(at(1100)));
        assert_eq!(blinks(&mut flow, 1500), 0);
        assert!(flow.rests_since(at(1100)) && !flow.rests_since(at(11_001)));
        flow.came(at(11_016), at(11_200), false);
        assert!(flow.rests_since(at(1100)), "this picture is the same as the one before it");
        flow.came(at(11_500), at(11_700), true);
        assert!(!flow.rests_since(at(1100)), "something else has changed");
        flow.differs(at(11_500));
        let time = Duration::from_millis(250);
        assert!(!flow.was_still(at(11_600), time) && flow.was_still(at(11_750), time));
        // A movement ends, although the cursor goes on.
        let turns = (0..6).any(|i| flow.came(at(20_000 + i * 16), at(20_010 + i * 16), true));
        assert!(turns && flow.is_fast());
        assert_eq!(blinks(&mut flow, 20_400), 0);
        assert!(!flow.is_fast() && !flow.is_awaited());
    }

    #[test]
    fn starts_again_when_nothing_comes_by_itself() {
        let at = times();
        let mut flow = Flow::default();
        for round in 0..4 {
            let start = round * 1000;
            flow.want(at(start));
            assert_eq!(flow.next(at(start + 80)), Step::Ask);
            flow.answered(at(start + 80));
            assert_eq!(flow.next(at(start + 100)), Step::Wait(at(start + 580)));
            let expected = if round < 3 { Step::Start } else { Step::Nothing };
            assert_eq!(flow.next(at(start + 580)), expected);
        }
        flow.want(at(5000));
        flow.came(at(5010), at(5020), true);
        assert_eq!(flow.next(at(5080)), Step::Nothing);
    }

    #[test]
    fn a_still_page_ends_the_questions() {
        let at = times();
        let mut flow = Flow::default();
        flow.came(at(0), at(20), true);
        flow.came(at(16), at(40), true);
        let mut asked = Vec::new();
        for ms in (40..20_000).step_by(10) {
            if flow.next(at(ms)) == Step::Ask {
                asked.push(ms);
                // The browser took the second one before anybody read the first one.
                flow.came(at(ms + 10), at(ms + 40), false);
                flow.came(at(ms + 25), at(ms + 45), false);
            }
        }
        assert_eq!(asked, [140]);
        // The page moves again.
        flow.came(at(30_000), at(30_020), true);
        flow.came(at(30_016), at(30_040), true);
        assert_eq!(flow.next(at(30_200)), Step::Ask);
    }

    #[test]
    fn knows_what_only_a_question_has_caused() {
        let at = times();
        let is_echo = |taken, answered: Option<u64>| is_echo(at(taken), Some(at(1000)), answered.map(&at));
        assert!(!is_echo(990, None) && !is_echo(990, Some(1300)), "it is from before the question");
        assert!(is_echo(1010, None) && is_echo(1010, Some(400)), "nobody has answered yet");
        assert!(is_echo(1010, Some(1300)) && is_echo(1700, Some(1300)));
        assert!(!is_echo(1900, Some(1300)), "the page has changed later");
        assert!(!is_echo(6100, None), "nobody will answer");
        assert!(!super::is_echo(at(5), None, None));
    }

    #[test]
    fn does_not_ask_for_ever() {
        let at = times();
        let mut flow = Flow::default();
        flow.want(at(0));
        let mut asked = 0;
        for i in 1..20 {
            if flow.next(at(i * 100)) == Step::Ask {
                asked += 1;
                flow.want_again(at(i * 100));
            }
        }
        assert_eq!(asked, TRIES);
    }
}
