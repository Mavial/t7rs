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

    #[test]
    fn digit_registrations_have_distinct_native_ids_and_dispatch_to_one_shortcut() {
        let ids: Vec<_> = registrations(MAX_ID, u16::from(b'7')).collect();
        assert_eq!(ids, [(0xBFFE, 0x37), (0xBFFF, 0x67)]);
        for (native_id, _) in ids {
            let msg = MSG { message: WM_HOTKEY, wParam: native_id as usize, ..empty_msg() };
            assert_eq!(shortcut_id(&msg), Some(MAX_ID));
        }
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
    use std::collections::BTreeSet;
    use std::rc::Rc;

    use super::*;
    use crate::keys::{Key, Mods};

    #[derive(Clone, Default)]
    struct Fake {
        live: Rc<RefCell<BTreeSet<i32>>>,
        refuse: Rc<RefCell<bool>>,
    }

    impl Backend for Fake {
        fn register(&mut self, id: i32, _: Hotkey) -> Result<(), String> {
            if *self.refuse.borrow() {
                return Err("another app already uses it".into());
            }
            self.live.borrow_mut().insert(id);
            Ok(())
        }

        fn unregister(&mut self, id: i32) {
            self.live.borrow_mut().remove(&id);
        }
    }

    fn target(key: Key) -> Target {
        let chord = Chord { mods: Mods::COMMAND_SHIFT, key };
        Target { chord, hotkey: chord.hotkey().unwrap() }
    }

    fn sync(hotkeys: &mut Hotkeys<Fake>, mic: Want, sound: Want) -> bool {
        hotkeys.sync(|action| if action == Action::ToggleMic { mic.clone() } else { sound.clone() })
    }

    #[test]
    fn a_registration_is_kept_until_something_about_it_changes() {
        let fake = Fake::default();
        let mut hotkeys = Hotkeys::with_backend(fake.clone());
        let (m, d) = (target(Key::M), target(Key::D));
        assert!(sync(&mut hotkeys, Want::Register(m), Want::Off));
        let id = *fake.live.borrow().first().unwrap();
        assert_eq!(hotkeys.resolve(id), Some((Action::ToggleMic, m.chord)));

        assert!(sync(&mut hotkeys, Want::Register(m), Want::Register(d)));
        assert!(!sync(&mut hotkeys, Want::Register(m), Want::Register(d)));
        assert_eq!(fake.live.borrow().len(), 2);
        assert_eq!(hotkeys.resolve(id), Some((Action::ToggleMic, m.chord)));
        assert_eq!(hotkeys.state(Action::ToggleMic), &State::Active);

        sync(&mut hotkeys, Want::Off, Want::Register(d));
        assert_eq!(fake.live.borrow().len(), 1);
        assert_eq!(hotkeys.state(Action::ToggleMic), &State::Off);
        assert_eq!(hotkeys.resolve(id), None);
    }

    #[test]
    fn recording_a_shortcut_releases_everything_and_drops_late_messages() {
        let fake = Fake::default();
        let mut hotkeys = Hotkeys::with_backend(fake.clone());
        let (m, d) = (target(Key::M), target(Key::D));
        sync(&mut hotkeys, Want::Register(m), Want::Register(d));
        let stale: Vec<i32> = fake.live.borrow().iter().copied().collect();

        hotkeys.sync(|_| Want::Recording);
        assert!(fake.live.borrow().is_empty());
        assert_eq!(hotkeys.state(Action::ToggleSound), &State::Recording);

        sync(&mut hotkeys, Want::Register(m), Want::Register(d));
        assert!(stale.iter().all(|&id| hotkeys.resolve(id).is_none()), "ids are not reused");
        let live: Vec<i32> = fake.live.borrow().iter().copied().collect();
        assert!(live.iter().all(|&id| hotkeys.resolve(id).is_some()));
    }

    #[test]
    fn a_refused_registration_reports_why_and_is_not_retried_until_asked() {
        let fake = Fake::default();
        let mut hotkeys = Hotkeys::with_backend(fake.clone());
        let m = target(Key::M);
        *fake.refuse.borrow_mut() = true;
        sync(&mut hotkeys, Want::Register(m), Want::Off);
        assert_eq!(hotkeys.state(Action::ToggleMic), &State::Failed("another app already uses it".into()));

        *fake.refuse.borrow_mut() = false;
        sync(&mut hotkeys, Want::Register(m), Want::Off);
        assert!(fake.live.borrow().is_empty());
        hotkeys.retry_failed();
        sync(&mut hotkeys, Want::Register(m), Want::Off);
        assert_eq!(hotkeys.state(Action::ToggleMic), &State::Active);

        sync(&mut hotkeys, Want::Refused("F11 also opens full screen in the Screens window".into()), Want::Off);
        assert!(fake.live.borrow().is_empty());
        assert!(matches!(hotkeys.state(Action::ToggleMic), State::Failed(_)));
    }
}
