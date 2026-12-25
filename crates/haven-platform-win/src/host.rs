//! One thread with a Win32 message loop and a mailbox of jobs. Every window an adapter owns is
//! created and touched on its thread; other threads send jobs. All threads block when idle.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use haven_api::{Clock, PlatformError, PlatformEvent, PlatformResult};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::HBRUSH;
use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE,
    MWMO_INPUTAVAILABLE, MSG, MsgWaitForMultipleObjectsEx, PM_NOREMOVE, PM_REMOVE, PeekMessageW,
    PostThreadMessageW, QS_ALLINPUT, RegisterClassW, TranslateMessage, WM_APP, WM_QUIT, WNDCLASSW,
};

use crate::util::{SinkCell, wide};

const WM_WAKE: u32 = WM_APP + 0x40;
/// Waits shorter than this need the 1 ms timer resolution.
const FINE_TICK_MS: u32 = 15;

/// What an adapter's thread does. Lives on its thread only (no `Send` needed).
pub trait Handler: 'static {
    /// Creates windows and registrations; runs first on the new thread.
    fn init(&mut self) -> PlatformResult<()> {
        Ok(())
    }
    /// A window message (or a thread message, `hwnd` null). `None` = default processing.
    fn message(&mut self, _hwnd: HWND, _msg: u32, _wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        None
    }
    /// While `Some(ms)`, `tick` runs every `ms` milliseconds; while `None` the thread blocks.
    fn tick_ms(&self) -> Option<u32> {
        None
    }
    fn tick(&mut self) {}
    /// An out-of-context `WinEvent` (see `host_win_event`).
    fn win_event(&mut self, _event: u32, _hwnd: HWND, _id_object: i32) {}
}

thread_local! {
    static CURRENT: Cell<Option<*const RefCell<dyn Handler>>> = const { Cell::new(None) };
    static PANICKED: Cell<bool> = const { Cell::new(false) };
}

/// Window procedure shared by all adapter windows: forwards to the thread's `Handler`.
pub unsafe extern "system" fn host_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let handled = CURRENT.with(|c| {
        let p = c.get()?;
        // SAFETY: the pointer is set by `pump` for the time the `RefCell` lives on its stack
        // and cleared before it goes away; this runs on that same thread.
        let cell = unsafe { &*p };
        // A re-entrant call (a handler method that made Windows send a message) is borrowed.
        let mut h = cell.try_borrow_mut().ok()?;
        if let Ok(r) = catch_unwind(AssertUnwindSafe(|| h.message(hwnd, msg, wp, lp))) {
            r
        } else {
            PANICKED.with(|f| f.set(true));
            None
        }
    });
    match handled {
        Some(r) => r,
        // SAFETY: forwarding the window's own message with its own arguments.
        None => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// `WinEvent` callback: forwards to the thread's `Handler::win_event`.
pub unsafe extern "system" fn host_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    CURRENT.with(|c| {
        let Some(p) = c.get() else { return };
        // SAFETY: see `host_wndproc`.
        let cell = unsafe { &*p };
        if let Ok(mut h) = cell.try_borrow_mut() {
            if catch_unwind(AssertUnwindSafe(|| h.win_event(event, hwnd, id_object))).is_err() {
                PANICKED.with(|f| f.set(true));
            }
        }
    });
}

/// Registers a window class that uses `host_wndproc`; a repeated registration is harmless.
pub fn register_class(name: &str) -> Vec<u16> {
    register_class_with_brush(name, ptr::null_mut())
}

/// Like `register_class`, with a background brush (null = none).
pub fn register_class_with_brush(name: &str, brush: HBRUSH) -> Vec<u16> {
    let class = wide(name);
    // SAFETY: a null module name returns this module; the class struct and the name outlive the
    // call.
    unsafe {
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(host_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(ptr::null()),
            hIcon: ptr::null_mut(),
            hCursor: ptr::null_mut(),
            hbrBackground: brush,
            lpszMenuName: ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&raw const wc);
    }
    class
}

/// Creates a hidden message-only window of `class` (see `register_class`).
pub fn create_message_window(class: &[u16]) -> PlatformResult<HWND> {
    // SAFETY: class is NUL-terminated and registered; no parameters are passed.
    let h = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        )
    };
    if h.is_null() {
        Err(crate::util::last_error("CreateWindowExW (message window)"))
    } else {
        Ok(h)
    }
}

type Job<H> = Box<dyn FnOnce(&mut H) + Send>;

struct Mailbox<H> {
    queue: Mutex<VecDeque<Job<H>>>,
    thread_id: AtomicU32,
    alive: AtomicBool,
}

/// Owner of one adapter thread.
pub struct LoopThread<H: Handler> {
    mailbox: Arc<Mailbox<H>>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl<H: Handler> LoopThread<H> {
    /// Starts the thread, builds the handler there with `make`, runs its `init` and returns
    /// when that finished. A panic of the thread is reported once as `ThreadDied`.
    pub fn spawn(
        name: &'static str,
        sink: Arc<SinkCell>,
        clock: Arc<dyn Clock>,
        make: impl FnOnce() -> H + Send + 'static,
    ) -> PlatformResult<Self> {
        let mailbox = Arc::new(Mailbox {
            queue: Mutex::new(VecDeque::new()),
            thread_id: AtomicU32::new(0),
            alive: AtomicBool::new(true),
        });
        let (ready_tx, ready_rx) = mpsc::channel::<PlatformResult<()>>();
        let mb = Arc::clone(&mailbox);
        let join = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    pump(&mb, make, &ready_tx);
                }));
                mb.alive.store(false, Ordering::SeqCst);
                if outcome.is_err() || PANICKED.with(Cell::get) {
                    let _ = ready_tx.send(Err(PlatformError::new("thread_died", name)));
                    sink.post(PlatformEvent::ThreadDied {
                        name: name.to_owned(),
                        at: clock.now(),
                    });
                }
            })
            .map_err(|e| PlatformError::new("os_error", format!("spawn {name}: {e}")))?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                mailbox,
                join: Mutex::new(Some(join)),
            }),
            Ok(Err(e)) => {
                let _ = join.join();
                Err(e)
            }
            Err(_) => Err(PlatformError::new("timeout", format!("{name} did not start"))),
        }
    }

    pub fn is_alive(&self) -> bool {
        self.mailbox.alive.load(Ordering::SeqCst)
    }

    /// Queues `job` for the thread and wakes it. `false` when the thread is gone.
    pub fn run(&self, job: impl FnOnce(&mut H) + Send + 'static) -> bool {
        if !self.is_alive() {
            return false;
        }
        self.mailbox
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(Box::new(job));
        let tid = self.mailbox.thread_id.load(Ordering::SeqCst);
        // SAFETY: posting a thread message has no pointer arguments.
        unsafe { PostThreadMessageW(tid, WM_WAKE, 0, 0) };
        true
    }

    /// Runs `f` on the thread and waits for its result (2 s at most).
    pub fn call<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut H) -> R + Send + 'static,
    ) -> PlatformResult<R> {
        let (tx, rx) = mpsc::channel();
        let queued = self.run(move |h| {
            let _ = tx.send(f(h));
        });
        if !queued {
            return Err(PlatformError::new("thread_died", "adapter thread is gone"));
        }
        rx.recv_timeout(Duration::from_secs(2)).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => PlatformError::new("timeout", "adapter thread busy"),
            mpsc::RecvTimeoutError::Disconnected => {
                PlatformError::new("thread_died", "adapter thread ended")
            }
        })
    }
}

impl<H: Handler> Drop for LoopThread<H> {
    fn drop(&mut self) {
        let tid = self.mailbox.thread_id.load(Ordering::SeqCst);
        // SAFETY: posting a thread message has no pointer arguments.
        unsafe { PostThreadMessageW(tid, WM_QUIT, 0, 0) };
        let join = self
            .join
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(j) = join {
            if j.thread().id() != thread::current().id() {
                let _ = j.join();
            }
        }
    }
}

fn drain<H: Handler>(mb: &Mailbox<H>, cell: &RefCell<H>) {
    loop {
        let job = mb
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        match job {
            Some(j) => j(&mut cell.borrow_mut()),
            None => return,
        }
    }
}

fn pump<H: Handler>(
    mb: &Mailbox<H>,
    make: impl FnOnce() -> H,
    ready: &mpsc::Sender<PlatformResult<()>>,
) {
    // SAFETY: ensures this thread has a message queue before anyone posts to it.
    let tid = unsafe {
        let mut m: MSG = std::mem::zeroed();
        PeekMessageW(&raw mut m, ptr::null_mut(), WM_QUIT, WM_QUIT, PM_NOREMOVE);
        GetCurrentThreadId()
    };
    mb.thread_id.store(tid, Ordering::SeqCst);

    let cell = RefCell::new(make());
    let raw: *const RefCell<dyn Handler> = ptr::from_ref(&cell);
    CURRENT.with(|c| c.set(Some(raw)));
    let init = cell.borrow_mut().init();
    let failed = init.is_err();
    let _ = ready.send(init);
    let mut fine_timer = false;
    let mut last_tick = Instant::now();
    if !failed {
        loop {
            drain(mb, &cell);
            let tick_ms = cell.borrow().tick_ms();
            let quit = match tick_ms {
                None => {
                    if fine_timer {
                        // SAFETY: balances the `timeBeginPeriod(1)` below.
                        unsafe { timeEndPeriod(1) };
                        fine_timer = false;
                    }
                    wait_blocking(&cell)
                }
                Some(ms) => {
                    if ms < FINE_TICK_MS && !fine_timer {
                        // SAFETY: plain winmm call, balanced below.
                        unsafe { timeBeginPeriod(1) };
                        fine_timer = true;
                    }
                    let q = wait_timed(&cell, ms, &mut last_tick);
                    if !q && last_tick.elapsed() >= Duration::from_millis(u64::from(ms)) {
                        last_tick = Instant::now();
                        cell.borrow_mut().tick();
                    }
                    q
                }
            };
            if tick_ms.is_none() {
                last_tick = Instant::now();
            }
            if quit || PANICKED.with(Cell::get) {
                break;
            }
        }
    }
    if fine_timer {
        // SAFETY: balances the `timeBeginPeriod(1)` above.
        unsafe { timeEndPeriod(1) };
    }
    CURRENT.with(|c| c.set(None));
    mb.alive.store(false, Ordering::SeqCst);
    drop(cell);
}

fn handle_msg<H: Handler>(cell: &RefCell<H>, msg: &MSG) {
    if msg.hwnd.is_null() {
        if msg.message != WM_WAKE {
            let _ = cell
                .borrow_mut()
                .message(ptr::null_mut(), msg.message, msg.wParam, msg.lParam);
        }
    } else {
        // SAFETY: `msg` came from the queue of this thread.
        unsafe {
            TranslateMessage(msg);
            DispatchMessageW(msg);
        }
    }
}

/// Blocks for one message. `true` = quit.
fn wait_blocking<H: Handler>(cell: &RefCell<H>) -> bool {
    // SAFETY: `msg` is a valid out buffer.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        if GetMessageW(&raw mut msg, ptr::null_mut(), 0, 0) <= 0 {
            return true;
        }
        handle_msg(cell, &msg);
    }
    false
}

/// Waits for a message or the next tick, handles everything queued. `true` = quit.
fn wait_timed<H: Handler>(cell: &RefCell<H>, ms: u32, last_tick: &mut Instant) -> bool {
    let left = u64::from(ms).saturating_sub(last_tick.elapsed().as_millis() as u64);
    // SAFETY: no handles are waited on; `msg` is a valid out buffer.
    unsafe {
        MsgWaitForMultipleObjectsEx(
            0,
            ptr::null(),
            left as u32,
            QS_ALLINPUT,
            MWMO_INPUTAVAILABLE,
        );
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&raw mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            if msg.message == WM_QUIT {
                return true;
            }
            handle_msg(cell, &msg);
        }
    }
    false
}

/// Creates a hidden top-level window (not message-only: it receives broadcasts such as
/// `WM_DISPLAYCHANGE` and `TaskbarCreated`).
pub fn create_hidden_window(class: &[u16]) -> PlatformResult<HWND> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{WS_EX_TOOLWINDOW, WS_POPUP};
    // SAFETY: class is NUL-terminated and registered; no parameters are passed.
    let h = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        )
    };
    if h.is_null() {
        Err(crate::util::last_error("CreateWindowExW (hidden window)"))
    } else {
        Ok(h)
    }
}
