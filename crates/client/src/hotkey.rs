//! Background shortcuts: chords that work while another app has focus.
//! Windows delivers a registered chord as `WM_HOTKEY` instead of a key press.

use crate::bindings::{Action, BackgroundShortcuts, Chord, Hotkey};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub chord: Chord,
    pub hotkey: Hotkey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    Off,
    Recording,
    Refused(String),
    Register(Target),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    Recording,
    Active,
    Failed(String),
}

pub trait Backend {
    fn register(&mut self, id: i32, hotkey: Hotkey) -> Result<(), String>;
    fn unregister(&mut self, id: i32);
    /// The id of a registered shortcut pressed since the last call.
    fn next_press(&mut self) -> Option<i32> {
        None
    }
}

struct Slot {
    state: State,
    attempted: Option<Target>,
    id: Option<i32>,
}

pub struct Hotkeys<B: Backend = Box<dyn Backend>> {
    backend: B,
    slots: [Slot; BackgroundShortcuts::ACTIONS.len()],
    next_id: i32,
}

impl Hotkeys {
    /// The system's shortcuts; `wake` tells the UI one was pressed.
    pub fn new(wake: crate::Wake) -> Self {
        Self::with_backend(Box::new(Os::new(wake)))
    }
}

impl Backend for Box<dyn Backend> {
    fn register(&mut self, id: i32, hotkey: Hotkey) -> Result<(), String> {
        (**self).register(id, hotkey)
    }

    fn unregister(&mut self, id: i32) {
        (**self).unregister(id);
    }

    fn next_press(&mut self) -> Option<i32> {
        (**self).next_press()
    }
}

impl<B: Backend> Hotkeys<B> {
    pub fn with_backend(backend: B) -> Self {
        let slots = std::array::from_fn(|_| Slot { state: State::Off, attempted: None, id: None });
        Self { backend, slots, next_id: 0 }
    }

    fn slot(&self, action: Action) -> Option<&Slot> {
        BackgroundShortcuts::ACTIONS.iter().position(|&a| a == action).map(|i| &self.slots[i])
    }

    pub fn state(&self, action: Action) -> &State {
        self.slot(action).map_or(&State::Off, |slot| &slot.state)
    }

    /// The id of a registered shortcut pressed since the last look.
    pub fn next_press(&mut self) -> Option<i32> {
        self.backend.next_press()
    }

    pub fn resolve(&self, id: i32) -> Option<(Action, Chord)> {
        BackgroundShortcuts::ACTIONS.iter().zip(&self.slots).find_map(|(&action, slot)| {
            match (slot.id, slot.attempted) {
                (Some(live), Some(target)) if live == id => Some((action, target.chord)),
                _ => None,
            }
        })
    }

    pub fn retry_failed(&mut self) {
        for slot in &mut self.slots {
            if matches!(slot.state, State::Failed(_)) {
                slot.attempted = None;
            }
        }
    }

    pub fn sync(&mut self, want: impl Fn(Action) -> Want) -> bool {
        let mut changed = false;
        for (slot, action) in self.slots.iter_mut().zip(BackgroundShortcuts::ACTIONS) {
            let before = slot.state.clone();
            match want(action) {
                Want::Register(target) if slot.attempted == Some(target) => {}
                Want::Register(target) => {
                    release(&mut self.backend, slot);
                    self.next_id = self.next_id % MAX_ID + 1;
                    slot.attempted = Some(target);
                    match self.backend.register(self.next_id, target.hotkey) {
                        Ok(()) => {
                            slot.id = Some(self.next_id);
                            slot.state = State::Active;
                        }
                        Err(why) => slot.state = State::Failed(why),
                    }
                }
                Want::Off => {
                    release(&mut self.backend, slot);
                    slot.state = State::Off;
                }
                Want::Recording => {
                    release(&mut self.backend, slot);
                    slot.state = State::Recording;
                }
                Want::Refused(why) => {
                    release(&mut self.backend, slot);
                    slot.state = State::Failed(why);
                }
            }
            changed |= slot.state != before;
        }
        changed
    }
}

/// Reserve two native IDs per shortcut within Windows' application ID range.
const MAX_ID: i32 = 0xBFFF / 2;

fn release(backend: &mut impl Backend, slot: &mut Slot) {
    if let Some(id) = slot.id.take() {
        backend.unregister(id);
    }
    slot.attempted = None;
}

impl<B: Backend> Drop for Hotkeys<B> {
    fn drop(&mut self) {
        for slot in &mut self.slots {
            release(&mut self.backend, slot);
        }
    }
}

#[cfg(windows)]
pub use windows_impl::Os;

#[cfg(windows)]
mod windows_impl {
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread::JoinHandle;

    use windows::Win32::Foundation::ERROR_HOTKEY_ALREADY_REGISTERED;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey, VK_NUMPAD0,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP, WM_HOTKEY,
    };

    use super::{Backend, MAX_ID};
    use crate::bindings::Hotkey;

    /// Background shortcuts on a thread of their own. `RegisterHotKey` with no
    /// window posts `WM_HOTKEY` to the thread that registered, and Rune owns
    /// the UI thread's message loop, so a worker thread registers, runs its
    /// own loop, and hands each press to the UI with a wake. The worker
    /// starts with the first registration.
    pub struct Os {
        wake: crate::Wake,
        worker: Option<Worker>,
    }

    impl Os {
        pub fn new(wake: crate::Wake) -> Self {
            Self { wake, worker: None }
        }

        fn worker(&mut self) -> Result<&Worker, String> {
            let worker = match self.worker.take() {
                Some(worker) => worker,
                None => Worker::spawn(self.wake.clone())?,
            };
            Ok(self.worker.insert(worker))
        }
    }

    impl Backend for Os {
        fn register(&mut self, id: i32, hotkey: Hotkey) -> Result<(), String> {
            self.worker()?.ask(Request::Register(id, hotkey))
        }

        fn unregister(&mut self, id: i32) {
            if let Some(worker) = &self.worker {
                let _ = worker.ask(Request::Unregister(id));
            }
        }

        fn next_press(&mut self) -> Option<i32> {
            self.worker.as_ref()?.presses.try_recv().ok()
        }
    }

    enum Request {
        Register(i32, Hotkey),
        Unregister(i32),
        Stop,
    }

    /// Tells the worker a request waits in its channel.
    const REQUEST: u32 = WM_APP;

    struct Worker {
        thread_id: u32,
        requests: Sender<Request>,
        replies: Receiver<Result<(), String>>,
        presses: Receiver<i32>,
        thread: Option<JoinHandle<()>>,
    }

    impl Worker {
        fn spawn(wake: crate::Wake) -> Result<Self, String> {
            let (requests, inbox) = mpsc::channel();
            let (reply, replies) = mpsc::channel();
            let (press, presses) = mpsc::channel();
            let (started, start) = mpsc::channel();
            let thread = std::thread::Builder::new()
                .name("t7-hotkeys".into())
                .spawn(move || {
                    let mut msg = empty_msg();
                    // SAFETY: `msg` is a live MSG. Peeking creates this
                    // thread's message queue, so a request posted before
                    // the first GetMessageW still arrives.
                    unsafe { PeekMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
                    // SAFETY: no arguments; reads the calling thread's id.
                    let _ = started.send(unsafe { GetCurrentThreadId() });
                    serve(&inbox, &reply, &press, &wake);
                })
                .map_err(|e| format!("Windows couldn't start the shortcut thread ({e})"))?;
            let thread_id = start.recv().map_err(|_| stopped())?;
            Ok(Self { thread_id, requests, replies, presses, thread: Some(thread) })
        }

        /// Runs `request` on the worker and waits for its answer.
        fn ask(&self, request: Request) -> Result<(), String> {
            self.requests.send(request).map_err(|_| stopped())?;
            // SAFETY: the message carries no pointers, to a thread whose queue exists.
            if unsafe { PostThreadMessageW(self.thread_id, REQUEST, 0, 0) } == 0 {
                return Err(format!("Windows refused it ({})", std::io::Error::last_os_error()));
            }
            self.replies.recv().map_err(|_| stopped())?
        }
    }

    impl Drop for Worker {
        fn drop(&mut self) {
            let _ = self.requests.send(Request::Stop);
            // SAFETY: as in `ask`. A failed post means the loop already ended.
            if unsafe { PostThreadMessageW(self.thread_id, REQUEST, 0, 0) } != 0
                && let Some(thread) = self.thread.take()
            {
                let _ = thread.join();
            }
        }
    }

    fn stopped() -> String {
        "the shortcut thread stopped".to_owned()
    }

    fn empty_msg() -> MSG {
        // SAFETY: MSG is plain data (integers, a handle and a point); all zeros is valid.
        unsafe { std::mem::zeroed() }
    }

    /// The worker's message loop: registration requests from the UI, and
    /// presses back to it. Ends when asked to or when the UI is gone.
    fn serve(inbox: &Receiver<Request>, reply: &Sender<Result<(), String>>, press: &Sender<i32>, wake: &crate::Wake) {
        let mut msg = empty_msg();
        // GetMessageW returns 0 for WM_QUIT and -1 on failure.
        // SAFETY: `msg` is a live MSG; a null window reads this thread's queue.
        while unsafe { GetMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
            match msg.message {
                REQUEST => {
                    for request in inbox.try_iter() {
                        let answer = match request {
                            Request::Register(id, hotkey) => register(id, hotkey),
                            Request::Unregister(id) => {
                                unregister(id);
                                Ok(())
                            }
                            Request::Stop => return,
                        };
                        if reply.send(answer).is_err() {
                            return;
                        }
                    }
                }
                WM_HOTKEY => {
                    if let Some(id) = shortcut_id(&msg) {
                        if press.send(id).is_err() {
                            return;
                        }
                        wake();
                    }
                }
                _ => {}
            }
        }
    }

    const ALREADY_REGISTERED: i32 = ERROR_HOTKEY_ALREADY_REGISTERED.0.cast_signed();

    fn native_ids(id: i32) -> [i32; 2] {
        [id * 2, id * 2 + 1]
    }

    fn registrations(id: i32, vk: u16) -> impl Iterator<Item = (i32, u32)> {
        let [primary_id, keypad_id] = native_ids(id);
        let primary = u32::from(vk);
        let zero = u32::from(b'0');
        let keypad =
            (zero..=u32::from(b'9')).contains(&primary).then(|| (keypad_id, u32::from(VK_NUMPAD0) + primary - zero));
        std::iter::once((primary_id, primary)).chain(keypad)
    }

    /// Registers `hotkey` for the calling thread, which must be the worker.
    fn register(id: i32, hotkey: Hotkey) -> Result<(), String> {
        let flags = [(hotkey.ctrl, MOD_CONTROL), (hotkey.alt, MOD_ALT), (hotkey.shift, MOD_SHIFT)]
            .into_iter()
            .filter(|&(on, _)| on)
            .fold(MOD_NOREPEAT, |flags, (_, flag)| flags | flag);
        for (index, (native_id, vk)) in registrations(id, hotkey.vk).enumerate() {
            // SAFETY: a null window registers for the calling thread's message queue.
            if unsafe { RegisterHotKey(std::ptr::null_mut(), native_id, flags, vk) } == 0 {
                let error = std::io::Error::last_os_error();
                if index != 0 {
                    unregister(id);
                }
                return Err(match error.raw_os_error() {
                    Some(ALREADY_REGISTERED) => "another app already uses it".to_owned(),
                    Some(code) => format!("Windows refused it (error {code})"),
                    None => "Windows refused it".to_owned(),
                });
            }
        }
        Ok(())
    }

    fn unregister(id: i32) {
        for native_id in native_ids(id) {
            // SAFETY: a null window addresses the calling thread's registrations.
            unsafe { UnregisterHotKey(std::ptr::null_mut(), native_id) };
        }
    }

    /// The shortcut a `WM_HOTKEY` is for; both of a digit's registrations
    /// (top row and keypad) name the same shortcut.
    fn shortcut_id(msg: &MSG) -> Option<i32> {
        if msg.message != WM_HOTKEY || !msg.hwnd.is_null() {
            return None;
        }
        let id = i32::try_from(msg.wParam / 2).ok()?;
        (1..=MAX_ID).contains(&id).then_some(id)
    }
}

#[cfg(not(windows))]
pub struct Os;

#[cfg(not(windows))]
impl Os {
    pub fn new(_: crate::Wake) -> Self {
        Self
    }
}

#[cfg(not(windows))]
impl Backend for Os {
    fn register(&mut self, _: i32, _: Hotkey) -> Result<(), String> {
        Err("background shortcuts need Windows".to_owned())
    }

    fn unregister(&mut self, _: i32) {}
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use super::*;
    use crate::keys::{Key, Mods};

    /// A system that other apps take shortcuts from now and then.
    #[derive(Clone, Default)]
    struct System(Rc<RefCell<Registered>>);

    #[derive(Default)]
    struct Registered {
        live: BTreeMap<i32, Hotkey>,
        /// Every id ever registered: a press can still be on its way after
        /// its shortcut is gone.
        ever: Vec<i32>,
        refuses: bool,
    }

    impl Backend for System {
        fn register(&mut self, id: i32, hotkey: Hotkey) -> Result<(), String> {
            let mut system = self.0.borrow_mut();
            // Windows gives apps the ids up to 0xBFFF, and each shortcut takes two.
            assert!((1..=0x5FFF).contains(&id), "{id} isn't an app's to use");
            assert!(!system.ever.contains(&id), "a late press of the old {id} would run the new one");
            if system.refuses {
                return Err("another app already uses it".into());
            }
            system.ever.push(id);
            system.live.insert(id, hotkey);
            Ok(())
        }

        fn unregister(&mut self, id: i32) {
            self.0.borrow_mut().live.remove(&id).expect("only what is registered is given back");
        }
    }

    /// Settings that change, shortcuts being recorded, and other apps that
    /// take one first: the system holds just the shortcuts that are asked for
    /// and were free, each press finds its action, and a shortcut that was
    /// refused is asked for again only on request.
    #[test]
    fn the_system_holds_the_shortcuts_that_are_on_and_no_others() {
        for seed in 0..40 {
            let mut rng = fastrand::Rng::with_seed(seed);
            let system = System::default();
            let mut hotkeys = Hotkeys::with_backend(system.clone());
            let mut wants = [Want::Off, Want::Off];
            let mut states = [State::Off, State::Off];
            // What each slot last asked the system for, while it still wants it.
            let mut asked: [Option<Target>; 2] = [None, None];
            for step in 0..200 {
                let case = format!("seed {seed}, step {step}");
                let refuses = rng.u8(0..4) == 0;
                system.0.borrow_mut().refuses = refuses;
                if rng.u8(0..6) == 0 {
                    hotkeys.retry_failed();
                    for (asked, state) in asked.iter_mut().zip(&states) {
                        asked.take_if(|_| matches!(state, State::Failed(_)));
                    }
                }
                wants[rng.usize(0..2)] = match rng.u8(0..8) {
                    0 => Want::Off,
                    1 => Want::Recording,
                    2 => Want::Refused("F11 also opens full screen".into()),
                    _ => {
                        let key = rng.choice([Key::M, Key::D, Key::F6]).unwrap();
                        let chord = Chord { mods: Mods::COMMAND_SHIFT, key };
                        Want::Register(Target { chord, hotkey: chord.hotkey().unwrap() })
                    }
                };

                let before = states.clone();
                for ((want, state), asked) in wants.iter().zip(&mut states).zip(&mut asked) {
                    let target = if let Want::Register(target) = want { Some(*target) } else { None };
                    match want {
                        Want::Off => *state = State::Off,
                        Want::Recording => *state = State::Recording,
                        Want::Refused(why) => *state = State::Failed(why.clone()),
                        Want::Register(_) if *asked == target => {}
                        Want::Register(_) if refuses => *state = State::Failed("another app already uses it".into()),
                        Want::Register(_) => *state = State::Active,
                    }
                    *asked = target;
                }
                let [mic, sound] = &wants;
                let changed =
                    hotkeys.sync(|action| if action == Action::ToggleMic { mic.clone() } else { sound.clone() });
                assert_eq!(changed, states != before, "{case}");
                let on = [Action::ToggleMic, Action::ToggleSound];
                assert_eq!(on.map(|action| hotkeys.state(action).clone()), states, "{case}");

                let system = system.0.borrow();
                let mut expected: Vec<_> = (on.into_iter().zip(&states).zip(&asked))
                    .filter(|((_, state), _)| **state == State::Active)
                    .map(|((action, _), target)| (action, target.expect("asked for").chord))
                    .collect();
                for id in &system.ever {
                    let found = hotkeys.resolve(*id);
                    assert_eq!(found.map(|(_, chord)| chord.hotkey().unwrap()), system.live.get(id).copied(), "{case}");
                    expected.retain(|&shortcut| Some(shortcut) != found);
                }
                assert!(expected.is_empty(), "{case}: nothing registered for {expected:?}");
            }
            drop(hotkeys);
            assert!(system.0.borrow().live.is_empty(), "seed {seed}: closing T7 gives them all back");
        }
    }
}
