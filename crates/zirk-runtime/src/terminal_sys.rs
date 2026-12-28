//! The platform part of `std.terminal`.

#[cfg(unix)]
pub(super) use unix::*;
#[cfg(not(any(unix, windows)))]
pub(super) use unsupported::*;
#[cfg(windows)]
pub(super) use windows::*;

#[cfg(unix)]
mod unix {
    use crate::io::Stream;
    use std::cell::UnsafeCell;
    use std::mem::MaybeUninit;
    use std::sync::atomic::{AtomicBool, Ordering};
    use zirk_runtime_core::terminal::errors;

    pub(crate) const DEFAULT_TERM: Option<&str> = None;

    /// The signals that end a program and can be handled.
    const SIGNALS: [libc::c_int; 5] = [
        libc::SIGINT,
        libc::SIGTERM,
        libc::SIGHUP,
        libc::SIGQUIT,
        libc::SIGABRT,
    ];

    struct Shared<T>(UnsafeCell<MaybeUninit<T>>);
    // SAFETY: written only under the change lock, before the flag that lets
    // the signal handler read it is set.
    unsafe impl<T> Sync for Shared<T> {}

    static SAVED_MODE: Shared<libc::termios> = Shared(UnsafeCell::new(MaybeUninit::uninit()));
    static PREVIOUS: [Shared<libc::sigaction>; SIGNALS.len()] =
        [const { Shared(UnsafeCell::new(MaybeUninit::uninit())) }; SIGNALS.len()];
    static HANDLED: [AtomicBool; SIGNALS.len()] = [const { AtomicBool::new(false) }; SIGNALS.len()];
    static MODE_SAVED: AtomicBool = AtomicBool::new(false);
    static GUARDED: AtomicBool = AtomicBool::new(false);

    pub(crate) fn is_terminal(stream: u64) -> bool {
        // SAFETY: isatty accepts any descriptor.
        stream <= 2 && unsafe { libc::isatty(stream as libc::c_int) } == 1
    }

    pub(crate) fn size(stream: u64) -> Option<(u16, u16)> {
        if !is_terminal(stream) {
            return None;
        }
        // SAFETY: zero is a valid winsize, and the request fills it.
        let mut size: libc::winsize = unsafe { std::mem::zeroed() };
        let status = unsafe { libc::ioctl(stream as libc::c_int, libc::TIOCGWINSZ, &raw mut size) };
        (status == 0 && size.ws_col > 0 && size.ws_row > 0).then_some((size.ws_col, size.ws_row))
    }

    pub(crate) fn enable_sequences(_stream: u64) -> Result<(), i32> {
        Ok(())
    }

    pub(crate) fn save_mode() -> Result<(), i32> {
        // SAFETY: tcgetattr initializes the structure when it succeeds.
        unsafe {
            if libc::tcgetattr(0, (*SAVED_MODE.0.get()).as_mut_ptr()) != 0 {
                return Err(errors::IO);
            }
        }
        MODE_SAVED.store(true, Ordering::Release);
        Ok(())
    }

    /// Unbuffered input without echo or signal keys. Output processing and the
    /// carriage return to line feed translation stay, so printing and
    /// `read_line` keep working.
    pub(crate) fn enter_raw_mode() -> Result<(), i32> {
        // SAFETY: `save_mode` initialized the saved mode.
        let mut mode = unsafe { (*SAVED_MODE.0.get()).assume_init() };
        mode.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ECHONL | libc::ISIG | libc::IEXTEN);
        mode.c_iflag &= !(libc::IXON | libc::BRKINT | libc::INPCK | libc::ISTRIP | libc::INLCR);
        mode.c_cc[libc::VMIN] = 1;
        mode.c_cc[libc::VTIME] = 0;
        // SAFETY: a complete termios for standard input.
        if unsafe { libc::tcsetattr(0, libc::TCSANOW, &mode) } != 0 {
            return Err(errors::IO);
        }
        Ok(())
    }

    pub(crate) fn restore_mode() {
        if MODE_SAVED.load(Ordering::Acquire) {
            // SAFETY: the flag says the mode was saved; tcsetattr is
            // async-signal-safe.
            unsafe { libc::tcsetattr(0, libc::TCSANOW, (*SAVED_MODE.0.get()).as_ptr()) };
        }
    }

    /// Drops what was typed but not read yet.
    pub(crate) fn discard_input() {
        // SAFETY: tcflush accepts any descriptor and fails on other files.
        unsafe { libc::tcflush(0, libc::TCIFLUSH) };
    }

    pub(crate) fn write_raw(stream: Stream, mut bytes: &[u8]) {
        let descriptor = match stream {
            Stream::Out => 1,
            Stream::Error => 2,
        };
        while !bytes.is_empty() {
            // SAFETY: the slice is readable; write is async-signal-safe.
            let written = unsafe { libc::write(descriptor, bytes.as_ptr().cast(), bytes.len()) };
            if written <= 0 {
                return;
            }
            bytes = &bytes[written as usize..];
        }
    }

    extern "C" fn on_signal(
        signal: libc::c_int,
        info: *mut libc::siginfo_t,
        context: *mut libc::c_void,
    ) {
        super::super::restore_terminal();
        let Some(index) = SIGNALS.iter().position(|&known| known == signal) else {
            return;
        };
        // SAFETY: the handler is installed only after `PREVIOUS[index]` is
        // written, and every call below is async-signal-safe.
        unsafe {
            let previous = (*PREVIOUS[index].0.get()).assume_init();
            if previous.sa_sigaction == libc::SIG_DFL {
                libc::sigaction(signal, &previous, std::ptr::null_mut());
                libc::raise(signal);
            } else if previous.sa_flags & libc::SA_SIGINFO != 0 {
                let call: extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) =
                    std::mem::transmute(previous.sa_sigaction);
                call(signal, info, context);
            } else {
                let call: extern "C" fn(libc::c_int) = std::mem::transmute(previous.sa_sigaction);
                call(signal);
            }
        }
    }

    extern "C" fn at_exit() {
        super::super::restore_terminal();
    }

    /// Arranges for the terminal to be restored on exit and on a signal.
    pub(crate) fn guard_changes() {
        static AT_EXIT: std::sync::Once = std::sync::Once::new();
        AT_EXIT.call_once(|| {
            // SAFETY: a handler without arguments that stays valid.
            unsafe { libc::atexit(at_exit) };
        });
        if GUARDED.swap(true, Ordering::AcqRel) {
            return;
        }
        for (index, &signal) in SIGNALS.iter().enumerate() {
            // SAFETY: querying, then replacing, the disposition of a valid
            // signal with fully initialized structures.
            unsafe {
                let previous = (*PREVIOUS[index].0.get()).as_mut_ptr();
                if libc::sigaction(signal, std::ptr::null(), previous) != 0
                    || (*previous).sa_sigaction == libc::SIG_IGN
                {
                    continue;
                }
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_signal as *const () as usize;
                action.sa_flags = libc::SA_SIGINFO;
                libc::sigemptyset(&mut action.sa_mask);
                if libc::sigaction(signal, &action, std::ptr::null_mut()) == 0 {
                    HANDLED[index].store(true, Ordering::Release);
                }
            }
        }
    }

    pub(crate) fn release_guard() {
        if !GUARDED.swap(false, Ordering::AcqRel) {
            return;
        }
        for (index, &signal) in SIGNALS.iter().enumerate() {
            if !HANDLED[index].swap(false, Ordering::AcqRel) {
                continue;
            }
            // SAFETY: `PREVIOUS[index]` was filled when the handler was
            // installed. Restored only while ours is still in place.
            unsafe {
                let mut current: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signal, std::ptr::null(), &mut current) == 0
                    && current.sa_sigaction == on_signal as *const () as usize
                {
                    libc::sigaction(
                        signal,
                        (*PREVIOUS[index].0.get()).as_ptr(),
                        std::ptr::null_mut(),
                    );
                }
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use crate::io::Stream;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use windows_sys::Win32::System::Console::{
        CONSOLE_SCREEN_BUFFER_INFO, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
        ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, FlushConsoleInputBuffer,
        GetConsoleMode, GetConsoleScreenBufferInfo, GetStdHandle, STD_ERROR_HANDLE,
        STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode, WriteConsoleA,
    };
    use zirk_runtime_core::terminal::errors;

    /// A Windows console has no `TERM`; with sequences enabled it takes RGB.
    pub(crate) const DEFAULT_TERM: Option<&str> = Some("xterm-256color");

    static SAVED_MODE: AtomicU32 = AtomicU32::new(0);
    static MODE_SAVED: AtomicBool = AtomicBool::new(false);

    fn handle(stream: u64) -> windows_sys::Win32::Foundation::HANDLE {
        // SAFETY: a documented standard handle identifier.
        unsafe {
            GetStdHandle(match stream {
                0 => STD_INPUT_HANDLE,
                1 => STD_OUTPUT_HANDLE,
                _ => STD_ERROR_HANDLE,
            })
        }
    }

    fn mode(stream: u64) -> Option<u32> {
        let mut mode = 0;
        // SAFETY: a writable mode word; a non-console handle fails.
        (unsafe { GetConsoleMode(handle(stream), &mut mode) } != 0).then_some(mode)
    }

    fn set_mode(stream: u64, mode: u32) -> Result<(), i32> {
        // SAFETY: a console handle and a mode word.
        if unsafe { SetConsoleMode(handle(stream), mode) } == 0 {
            return Err(errors::IO);
        }
        Ok(())
    }

    pub(crate) fn is_terminal(stream: u64) -> bool {
        stream <= 2 && mode(stream).is_some()
    }

    pub(crate) fn size(stream: u64) -> Option<(u16, u16)> {
        // SAFETY: zero is valid initial storage for the information.
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
        // SAFETY: writable storage; a non-console handle fails.
        if unsafe { GetConsoleScreenBufferInfo(handle(stream), &mut info) } == 0 {
            return None;
        }
        let columns = info.srWindow.Right - info.srWindow.Left + 1;
        let rows = info.srWindow.Bottom - info.srWindow.Top + 1;
        Some((columns.max(0) as u16, rows.max(0) as u16))
    }

    pub(crate) fn enable_sequences(stream: u64) -> Result<(), i32> {
        let current = mode(stream).ok_or(errors::NOT_A_TERMINAL)?;
        if stream == 0 {
            return Ok(());
        }
        set_mode(stream, current | ENABLE_VIRTUAL_TERMINAL_PROCESSING)
    }

    pub(crate) fn save_mode() -> Result<(), i32> {
        SAVED_MODE.store(mode(0).ok_or(errors::IO)?, Ordering::Release);
        MODE_SAVED.store(true, Ordering::Release);
        Ok(())
    }

    pub(crate) fn enter_raw_mode() -> Result<(), i32> {
        let saved = SAVED_MODE.load(Ordering::Acquire);
        set_mode(
            0,
            saved & !(ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT)
                | ENABLE_VIRTUAL_TERMINAL_INPUT,
        )
    }

    pub(crate) fn restore_mode() {
        if MODE_SAVED.load(Ordering::Acquire) {
            let _ = set_mode(0, SAVED_MODE.load(Ordering::Acquire));
        }
    }

    /// Drops what was typed but not read yet.
    pub(crate) fn discard_input() {
        // SAFETY: a standard handle; it fails on anything but a console.
        unsafe { FlushConsoleInputBuffer(handle(0)) };
    }

    pub(crate) fn write_raw(stream: Stream, bytes: &[u8]) {
        let stream = match stream {
            Stream::Out => 1,
            Stream::Error => 2,
        };
        let mut written = 0;
        // SAFETY: the slice is readable for the length given.
        unsafe {
            WriteConsoleA(
                handle(stream),
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut written,
                std::ptr::null(),
            );
        }
    }

    extern "C" fn at_exit() {
        super::super::restore_terminal();
    }

    /// Console control events reach the runtime's own handler, and the
    /// process then ends through `exit`.
    pub(crate) fn guard_changes() {
        unsafe extern "C" {
            fn atexit(callback: extern "C" fn()) -> i32;
        }
        static AT_EXIT: std::sync::Once = std::sync::Once::new();
        AT_EXIT.call_once(|| {
            // SAFETY: a handler without arguments that stays valid.
            unsafe { atexit(at_exit) };
        });
    }

    pub(crate) fn release_guard() {}
}

#[cfg(not(any(unix, windows)))]
mod unsupported {
    use crate::io::Stream;
    use zirk_runtime_core::terminal::errors;

    pub(crate) const DEFAULT_TERM: Option<&str> = None;
    pub(crate) fn is_terminal(_stream: u64) -> bool {
        false
    }
    pub(crate) fn size(_stream: u64) -> Option<(u16, u16)> {
        None
    }
    pub(crate) fn enable_sequences(_stream: u64) -> Result<(), i32> {
        Err(errors::UNSUPPORTED)
    }
    pub(crate) fn save_mode() -> Result<(), i32> {
        Err(errors::UNSUPPORTED)
    }
    pub(crate) fn enter_raw_mode() -> Result<(), i32> {
        Err(errors::UNSUPPORTED)
    }
    pub(crate) fn restore_mode() {}
    pub(crate) fn discard_input() {}
    pub(crate) fn write_raw(_stream: Stream, _bytes: &[u8]) {}
    pub(crate) fn guard_changes() {}
    pub(crate) fn release_guard() {}
}
