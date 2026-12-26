//! Where the time of a Native Stereo pair goes, in `vr.log` every five
//! seconds. Sums of atomics; nothing here waits or changes the order of work.
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Stage {
    /// From the end of a pair to the start of the next, on the render thread.
    Between,
    /// The title's draw lists of an eye, until all are recorded and handed on.
    RecordLeft,
    /// From there until the eye was presented and the title may go on.
    WaitLeft,
    RecordRight,
    WaitRight,
    /// Within the waits, on the presenting thread: the frame cap and the present.
    Present,
    /// The card finishing the eye before.
    Card,
    /// The flights of the eye before landing.
    Landing,
    /// Submissions waiting for the translation of their lists.
    Lists,
    /// The rest of a submission on the title's thread.
    Submit,
    /// The present waiting for `larp-submit-ahead`.
    Ahead,
    /// The parts of the last three while the render thread waits for the left eye.
    TailLists,
    TailSubmit,
    TailAhead,
}
const STAGES: usize = Stage::TailAhead as usize + 1;
/// When the render thread began to wait for the left eye, 0 while it does not.
static WAIT_FROM_US: AtomicU64 = AtomicU64::new(0);
fn now_us() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64 + 1
}
/// How much of the last `took` lies after `from` (0: none).
fn tail(now: u64, took: u64, from: u64) -> u64 {
    if from == 0 { 0 } else { took.min(now.saturating_sub(from)) }
}
/// The title's draw list types, the last for all above.
const TYPES: usize = 128;

static STAGE_US: [AtomicU64; STAGES] = [const { AtomicU64::new(0) }; STAGES];
static LIST_US: [[AtomicU64; TYPES]; 2] = [const { [const { AtomicU64::new(0) }; TYPES] }; 2];

pub(crate) fn add(stage: Stage, took: Duration) {
    STAGE_US[stage as usize].fetch_add(took.as_micros() as u64, Relaxed);
}

/// Adds the time until it is dropped.
pub(crate) struct Timed(Option<(Stage, Instant)>);
impl Timed {
    pub(crate) fn new(stage: Stage) -> Self {
        let on = super::stereo_hooks::dual_pass_active_eye().is_some();
        if on && matches!(stage, Stage::WaitLeft) {
            WAIT_FROM_US.store(now_us(), Relaxed);
        }
        Self(on.then(|| (stage, Instant::now())))
    }
}
impl Drop for Timed {
    fn drop(&mut self) {
        let Some((stage, start)) = self.0 else { return };
        let took = start.elapsed();
        add(stage, took);
        let part = match stage {
            Stage::WaitLeft => {
                WAIT_FROM_US.store(0, Relaxed);
                return;
            }
            Stage::Lists => Stage::TailLists,
            Stage::Submit => Stage::TailSubmit,
            Stage::Ahead => Stage::TailAhead,
            _ => return,
        };
        let us = tail(now_us(), took.as_micros() as u64, WAIT_FROM_US.load(Relaxed));
        add(part, Duration::from_micros(us));
    }
}

/// A draw list recorded by one of the title's threads.
pub(super) struct ListTimed(Option<(usize, usize, Instant)>);
impl ListTimed {
    pub(super) fn new(list: u32) -> Self {
        let eye = super::stereo_hooks::dual_pass_active_eye();
        Self(eye.map(|e| (e & 1, (list as usize).min(TYPES - 1), Instant::now())))
    }
}
impl Drop for ListTimed {
    fn drop(&mut self) {
        if let Some((eye, list, start)) = self.0 {
            LIST_US[eye][list].fetch_add(start.elapsed().as_micros() as u64, Relaxed);
        }
    }
}

struct Window {
    start: Option<Instant>,
    ended: Option<Instant>,
    pairs: u32,
    cpu: Option<[u64; 3]>,
}
static WINDOW: Mutex<Window> = Mutex::new(Window { start: None, ended: None, pairs: 0, cpu: None });

pub(super) fn begin_pair() {
    let w = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    // A menu or a cutscene in between is not a part of a pair.
    if let Some(gap) = w.ended.map(|e| e.elapsed()).filter(|g| *g < Duration::from_millis(250)) {
        add(Stage::Between, gap);
    }
}

pub(super) fn end_pair() {
    let now = Instant::now();
    let mut w = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    let resumed = w.ended.is_none_or(|e| now - e > Duration::from_secs(1));
    w.ended = Some(now);
    w.pairs += 1;
    let Some(start) = w.start.filter(|_| !resumed) else {
        take();
        (w.start, w.pairs, w.cpu) = (Some(now), 0, cpu_times());
        return;
    };
    let took = now - start;
    if took < Duration::from_secs(5) {
        return;
    }
    let cpu = cpu_times();
    let (stages, lists) = take();
    let waited = waits(w.pairs);
    let decals = super::decal::visibility::counts();
    super::super::vr_log(&format!(
        "{} | waited for: {waited} | right decals [lists,claimed,cleared]={decals:?}",
        line(w.pairs, took, stages, &lists, w.cpu.zip(cpu)),
    ));
    (w.start, w.pairs, w.cpu) = (Some(now), 0, cpu);
}

/// What submissions stood at: time per draw list type of the recording
/// waited for, asleep and translating it themselves.
static WAITED_US: [[AtomicU64; TYPES]; 2] = [const { [const { AtomicU64::new(0) }; TYPES] }; 2];
pub(crate) fn waited(list: u32, inline: bool, took: Duration) {
    WAITED_US[usize::from(inline)][(list as usize).min(TYPES - 1)].fetch_add(took.as_micros() as u64, Relaxed);
}
fn waits(pairs: u32) -> String {
    let ms = |us: u64| us as f64 / 1000. / f64::from(pairs.max(1));
    let mut all: Vec<(u64, u64, usize)> = (0..TYPES)
        .map(|i| (WAITED_US[0][i].swap(0, Relaxed), WAITED_US[1][i].swap(0, Relaxed), i))
        .filter(|w| w.0 + w.1 != 0)
        .collect();
    all.sort_unstable_by_key(|w| std::cmp::Reverse(w.0 + w.1));
    let top: Vec<String> = all.iter().take(8).map(|&(s, i, l)| format!("dl{l}={:.1}+{:.1}", ms(s), ms(i))).collect();
    top.join(" ")
}

type Lists = Vec<(u64, u64, usize)>;
fn take() -> ([u64; STAGES], Lists) {
    let stages = std::array::from_fn(|i| STAGE_US[i].swap(0, Relaxed));
    let mut lists: Lists = (0..TYPES)
        .map(|i| (LIST_US[0][i].swap(0, Relaxed), LIST_US[1][i].swap(0, Relaxed), i))
        .filter(|l| l.0 + l.1 != 0)
        .collect();
    lists.sort_unstable_by_key(|l| std::cmp::Reverse(l.0 + l.1));
    (stages, lists)
}

fn line(pairs: u32, took: Duration, s: [u64; STAGES], lists: &Lists, cpu: Option<([u64; 3], [u64; 3])>) -> String {
    let ms = |us: u64| us as f64 / 1000. / f64::from(pairs.max(1));
    let all = lists.iter().fold((0, 0), |a, l| (a.0 + l.0, a.1 + l.1));
    let top: Vec<String> =
        lists.iter().take(12).map(|&(l, r, i)| format!("dl{i}={:.1}/{:.1}", ms(l), ms(r))).collect();
    let cpu = cpu.map_or("n/a".into(), |(a, b)| {
        let d: [f64; 3] = std::array::from_fn(|i| b[i].saturating_sub(a[i]) as f64);
        // 100 ns units; idle is a part of the system's kernel time.
        format!("{:.1}cores,{:.0}%system", d[0] / 1e7 / took.as_secs_f64(), 100. * (1. - d[1] / d[2].max(1.)))
    });
    format!(
        "vr: Native cost, ms a pair: total={:.1} between={:.1} record={:.1}/{:.1} wait={:.1}/{:.1} [present={:.1} card={:.1} landing={:.1} lists={:.1}] submit={:.1} ahead={:.1} left_tail[lists={:.1} submit={:.1} ahead={:.1}] threads={:.1}/{:.1} cpu={cpu} {}",
        took.as_secs_f64() * 1000. / f64::from(pairs.max(1)),
        ms(s[Stage::Between as usize]),
        ms(s[Stage::RecordLeft as usize]),
        ms(s[Stage::RecordRight as usize]),
        ms(s[Stage::WaitLeft as usize]),
        ms(s[Stage::WaitRight as usize]),
        ms(s[Stage::Present as usize]),
        ms(s[Stage::Card as usize]),
        ms(s[Stage::Landing as usize]),
        ms(s[Stage::Lists as usize]),
        ms(s[Stage::Submit as usize]),
        ms(s[Stage::Ahead as usize]),
        ms(s[Stage::TailLists as usize]),
        ms(s[Stage::TailSubmit as usize]),
        ms(s[Stage::TailAhead as usize]),
        ms(all.0),
        ms(all.1),
        top.join(" "),
    )
}

/// This process's processor time, the system's idle time and all of it.
#[cfg(windows)]
fn cpu_times() -> Option<[u64; 3]> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let [mut created, mut exited, mut kernel, mut user, mut idle, mut all_kernel, mut all_user] = [zero; 7];
    // SAFETY: plain out parameters of this process and the system.
    let ok = unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) != 0
            && GetSystemTimes(&mut idle, &mut all_kernel, &mut all_user) != 0
    };
    let t = |f: FILETIME| u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime);
    ok.then(|| [t(kernel) + t(user), t(idle), t(all_kernel) + t(all_user)])
}
#[cfg(not(windows))]
fn cpu_times() -> Option<[u64; 3]> {
    None
}

#[test]
fn only_the_part_after_the_wait_began_is_its_tail() {
    assert_eq!(tail(100, 40, 0), 0);
    assert_eq!(tail(100, 40, 90), 10);
    assert_eq!(tail(100, 40, 20), 40);
}

#[test]
fn a_line_gives_means_of_a_pair() {
    let mut s = [0; STAGES];
    s[Stage::RecordLeft as usize] = 1_000_000;
    s[Stage::WaitRight as usize] = 500_000;
    let lists = vec![(300_000, 200_000, 82), (0, 100_000, 1)];
    let cpu = Some(([0, 0, 0], [40_000_000, 20_000_000, 80_000_000]));
    let l = line(100, Duration::from_secs(4), s, &lists, cpu);
    assert!(l.contains("total=40.0 between=0.0 record=10.0/0.0 wait=0.0/5.0"), "{l}");
    assert!(l.contains("threads=3.0/3.0 cpu=1.0cores,75%system dl82=3.0/2.0 dl1=0.0/1.0"), "{l}");
}
