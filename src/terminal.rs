use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Returns `true` if a termination signal (`Ctrl+C`, `Ctrl+Break`, close) was received.
pub fn stop_requested() -> bool {
    STOP_REQUESTED.load(Ordering::Acquire)
}

/// Requests the animation loop to stop cleanly.
pub fn request_stop() {
    STOP_REQUESTED.store(true, Ordering::Release);
}

/// Queries the current terminal dimensions `(columns, rows)`, falling back to `(80, 24)`.
pub fn terminal_size() -> (usize, usize) {
    platform::terminal_size().unwrap_or_else(env_fallback_size)
}

fn env_fallback_size() -> (usize, usize) {
    let cols = std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(80);
    let rows = std::env::var("LINES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(24);
    (cols, rows)
}

/// RAII guard that configures terminal VT processing, alternate screen, hidden cursor,
/// and input handling, restoring everything cleanly on drop.
pub struct TerminalGuard {
    is_tty: bool,
    platform_state: platform::PlatformState,
}

impl TerminalGuard {
    pub fn enter() -> io::Result<Self> {
        let is_tty = io::stdout().is_terminal();
        let platform_state = platform::init(is_tty)?;

        if is_tty {
            let mut stdout = io::stdout().lock();
            // Enter alternate screen buffer, hide cursor, clear screen, move to home.
            stdout.write_all(b"\x1b[?1049h\x1b[?25l\x1b[2J\x1b[H")?;
            stdout.flush()?;
        }

        Ok(Self {
            is_tty,
            platform_state,
        })
    }

    pub fn is_tty(&self) -> bool {
        self.is_tty
    }

    /// Polls for an exit key (`q`, `Q`, or `Esc`) without blocking.
    pub fn poll_quit_key(&self) -> bool {
        if !self.is_tty {
            return false;
        }
        platform::poll_quit_key(&self.platform_state)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.is_tty {
            let mut stdout = io::stdout().lock();
            // Show cursor and leave alternate screen buffer.
            let _ = stdout.write_all(b"\x1b[?25h\x1b[?1049l");
            let _ = stdout.flush();
        }
        platform::restore(&self.platform_state);
    }
}

#[cfg(windows)]
mod platform {
    use super::request_stop;
    use std::ffi::c_void;
    use std::io;

    type Handle = *mut c_void;
    type Bool = i32;
    type CtrlHandler = unsafe extern "system" fn(ctrl_type: u32) -> Bool;

    const STD_INPUT_HANDLE: u32 = (-10_i32) as u32;
    const STD_OUTPUT_HANDLE: u32 = (-11_i32) as u32;
    const INVALID_HANDLE_VALUE: isize = -1;

    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    const ENABLE_LINE_INPUT: u32 = 0x0002;
    const ENABLE_ECHO_INPUT: u32 = 0x0004;
    const KEY_EVENT: u16 = 0x0001;
    const VK_ESCAPE: u16 = 0x1B;

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct Coord {
        x: i16,
        y: i16,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct SmallRect {
        left: i16,
        top: i16,
        right: i16,
        bottom: i16,
    }

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct ConsoleScreenBufferInfo {
        size: Coord,
        cursor_position: Coord,
        attributes: u16,
        window: SmallRect,
        maximum_window_size: Coord,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct KeyEventRecord {
        b_key_down: Bool,
        w_repeat_count: u16,
        w_virtual_key_code: u16,
        w_virtual_scan_code: u16,
        unicode_char: u16,
        dw_control_key_state: u32,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    union InputEventUnion {
        key_event: KeyEventRecord,
        _raw: [u8; 16],
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct InputRecord {
        event_type: u16,
        event: InputEventUnion,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> Handle;
        fn GetConsoleMode(h_console_handle: Handle, lp_mode: *mut u32) -> Bool;
        fn SetConsoleMode(h_console_handle: Handle, dw_mode: u32) -> Bool;
        fn GetConsoleScreenBufferInfo(
            h_console_output: Handle,
            lp_console_screen_buffer_info: *mut ConsoleScreenBufferInfo,
        ) -> Bool;
        fn GetNumberOfConsoleInputEvents(
            h_console_input: Handle,
            lpc_number_of_events: *mut u32,
        ) -> Bool;
        fn ReadConsoleInputW(
            h_console_input: Handle,
            lp_buffer: *mut InputRecord,
            n_length: u32,
            lp_number_of_events_read: *mut u32,
        ) -> Bool;
        fn SetConsoleCtrlHandler(handler_routine: Option<CtrlHandler>, add: Bool) -> Bool;
    }

    unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> Bool {
        request_stop();
        1
    }

    pub struct PlatformState {
        stdin_handle: Handle,
        stdout_handle: Handle,
        orig_in_mode: Option<u32>,
        orig_out_mode: Option<u32>,
        handler_installed: bool,
    }

    fn valid_handle(handle: Handle) -> bool {
        !handle.is_null() && handle as isize != INVALID_HANDLE_VALUE
    }

    pub fn init(is_tty: bool) -> io::Result<PlatformState> {
        let mut state = PlatformState {
            stdin_handle: std::ptr::null_mut(),
            stdout_handle: std::ptr::null_mut(),
            orig_in_mode: None,
            orig_out_mode: None,
            handler_installed: false,
        };

        if !is_tty {
            return Ok(state);
        }

        // SAFETY: Win32 console APIs are called with valid standard handle constants
        // and stack-allocated out pointers; failures are handled gracefully.
        unsafe {
            let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
            if valid_handle(stdout) {
                state.stdout_handle = stdout;
                let mut mode = 0_u32;
                if GetConsoleMode(stdout, &mut mode) != 0 {
                    state.orig_out_mode = Some(mode);
                    let _ = SetConsoleMode(stdout, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
                }
            }

            let stdin = GetStdHandle(STD_INPUT_HANDLE);
            if valid_handle(stdin) {
                state.stdin_handle = stdin;
                let mut mode = 0_u32;
                if GetConsoleMode(stdin, &mut mode) != 0 {
                    state.orig_in_mode = Some(mode);
                    // Disable line buffering and echo while keeping Ctrl+C processing intact.
                    let new_mode = mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT);
                    let _ = SetConsoleMode(stdin, new_mode);
                }
            }

            if SetConsoleCtrlHandler(Some(ctrl_handler), 1) != 0 {
                state.handler_installed = true;
            }
        }

        Ok(state)
    }

    pub fn terminal_size() -> Option<(usize, usize)> {
        // SAFETY: Queries standard output console buffer size into a stack struct.
        unsafe {
            let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
            if !valid_handle(stdout) {
                return None;
            }
            let mut info = ConsoleScreenBufferInfo::default();
            if GetConsoleScreenBufferInfo(stdout, &mut info) == 0 {
                return None;
            }
            let cols = (info.window.right - info.window.left + 1).max(1) as usize;
            let rows = (info.window.bottom - info.window.top + 1).max(1) as usize;
            Some((cols, rows))
        }
    }

    pub fn poll_quit_key(state: &PlatformState) -> bool {
        if state.orig_in_mode.is_none() || !valid_handle(state.stdin_handle) {
            return false;
        }
        // SAFETY: Checks queued input count first so `ReadConsoleInputW` never blocks.
        unsafe {
            let mut count = 0_u32;
            if GetNumberOfConsoleInputEvents(state.stdin_handle, &mut count) == 0 || count == 0 {
                return false;
            }

            let mut record = std::mem::zeroed::<InputRecord>();
            let mut read = 0_u32;
            while count > 0 {
                if ReadConsoleInputW(state.stdin_handle, &mut record, 1, &mut read) == 0 || read == 0 {
                    break;
                }
                count -= 1;
                if record.event_type == KEY_EVENT {
                    let key = record.event.key_event;
                    if key.b_key_down != 0 {
                        let ch = char::from_u32(key.unicode_char as u32);
                        if key.w_virtual_key_code == VK_ESCAPE
                            || matches!(ch, Some('q' | 'Q'))
                        {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    pub fn restore(state: &PlatformState) {
        // SAFETY: Restores original console modes and removes our control handler.
        unsafe {
            if let Some(mode) = state.orig_in_mode {
                let _ = SetConsoleMode(state.stdin_handle, mode);
            }
            if let Some(mode) = state.orig_out_mode {
                let _ = SetConsoleMode(state.stdout_handle, mode);
            }
            if state.handler_installed {
                let _ = SetConsoleCtrlHandler(Some(ctrl_handler), 0);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::request_stop;
    use std::ffi::c_void;
    use std::io;

    const STDIN_FILENO: i32 = 0;
    const STDOUT_FILENO: i32 = 1;
    const TIOCGWINSZ: usize = 0x4008_7468;
    const TCSANOW: i32 = 0;
    const ECHO: u64 = 0x0000_0008;
    const ICANON: u64 = 0x0000_0100;
    const VMIN: usize = 16;
    const VTIME: usize = 17;
    const NCCS: usize = 20;
    const POLLIN: i16 = 0x0001;
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    const SIG_ERR: usize = usize::MAX;

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct Winsize {
        ws_row: u16,
        ws_col: u16,
        ws_xpixel: u16,
        ws_ypixel: u16,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct Termios {
        c_iflag: u64,
        c_oflag: u64,
        c_cflag: u64,
        c_lflag: u64,
        c_cc: [u8; NCCS],
        c_ispeed: u64,
        c_ospeed: u64,
    }

    impl Default for Termios {
        fn default() -> Self {
            Self {
                c_iflag: 0,
                c_oflag: 0,
                c_cflag: 0,
                c_lflag: 0,
                c_cc: [0; NCCS],
                c_ispeed: 0,
                c_ospeed: 0,
            }
        }
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }

    unsafe extern "C" {
        fn ioctl(fd: i32, request: usize, ...) -> i32;
        fn tcgetattr(fd: i32, termios_p: *mut Termios) -> i32;
        fn tcsetattr(fd: i32, optional_actions: i32, termios_p: *const Termios) -> i32;
        fn poll(fds: *mut PollFd, nfds: u32, timeout: i32) -> i32;
        fn read(fd: i32, buf: *mut c_void, count: usize) -> isize;
        fn signal(sig: i32, handler: usize) -> usize;
    }

    extern "C" fn handle_signal(_sig: i32) {
        request_stop();
    }

    pub struct PlatformState {
        orig_termios: Option<Termios>,
        prev_sigint: Option<usize>,
        prev_sigterm: Option<usize>,
    }

    pub fn init(is_tty: bool) -> io::Result<PlatformState> {
        let mut state = PlatformState {
            orig_termios: None,
            prev_sigint: None,
            prev_sigterm: None,
        };

        if !is_tty {
            return Ok(state);
        }

        // SAFETY: Registers an async-signal-safe atomic flag handler and disables
        // canonical buffering + echo on stdin while preserving Ctrl+C (`ISIG`).
        unsafe {
            let handler_addr = handle_signal as *const () as usize;
            let prev_int = signal(SIGINT, handler_addr);
            if prev_int != SIG_ERR {
                state.prev_sigint = Some(prev_int);
            }
            let prev_term = signal(SIGTERM, handler_addr);
            if prev_term != SIG_ERR {
                state.prev_sigterm = Some(prev_term);
            }

            let mut orig = Termios::default();
            if tcgetattr(STDIN_FILENO, &mut orig) == 0 {
                let mut raw = orig;
                raw.c_lflag &= !(ICANON | ECHO);
                raw.c_cc[VMIN] = 0;
                raw.c_cc[VTIME] = 0;
                if tcsetattr(STDIN_FILENO, TCSANOW, &raw) == 0 {
                    state.orig_termios = Some(orig);
                }
            }
        }

        Ok(state)
    }

    pub fn terminal_size() -> Option<(usize, usize)> {
        // SAFETY: Calls Darwin variadic `ioctl(STDOUT_FILENO, TIOCGWINSZ, &mut ws)`
        // with a stack-allocated `Winsize` struct.
        unsafe {
            let mut ws = Winsize::default();
            if ioctl(STDOUT_FILENO, TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
                Some((ws.ws_col as usize, ws.ws_row as usize))
            } else {
                None
            }
        }
    }

    pub fn poll_quit_key(state: &PlatformState) -> bool {
        if state.orig_termios.is_none() {
            return false;
        }
        // SAFETY: Zero-timeout `poll` prevents blocking before reading 1 byte from stdin.
        unsafe {
            let mut pfd = PollFd {
                fd: STDIN_FILENO,
                events: POLLIN,
                revents: 0,
            };
            while poll(&mut pfd, 1, 0) > 0 && (pfd.revents & POLLIN) != 0 {
                let mut byte = 0_u8;
                let n = read(STDIN_FILENO, (&mut byte as *mut u8).cast(), 1);
                if n <= 0 {
                    break;
                }
                if matches!(byte, b'q' | b'Q') {
                    return true;
                }
                if byte == 0x1b {
                    // Distinguish a standalone Esc key from multi-byte arrow/function sequences.
                    let mut next = PollFd {
                        fd: STDIN_FILENO,
                        events: POLLIN,
                        revents: 0,
                    };
                    if poll(&mut next, 1, 0) > 0 && (next.revents & POLLIN) != 0 {
                        let mut discard = [0_u8; 16];
                        let _ = read(STDIN_FILENO, discard.as_mut_ptr().cast(), discard.len());
                        continue;
                    }
                    return true;
                }
                pfd.revents = 0;
            }
        }
        false
    }

    pub fn restore(state: &PlatformState) {
        // SAFETY: Restores original terminal mode and signal handlers.
        unsafe {
            if let Some(ref orig) = state.orig_termios {
                let _ = tcsetattr(STDIN_FILENO, TCSANOW, orig);
            }
            if let Some(prev) = state.prev_sigint {
                let _ = signal(SIGINT, prev);
            }
            if let Some(prev) = state.prev_sigterm {
                let _ = signal(SIGTERM, prev);
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use std::io;

    pub struct PlatformState;

    pub fn init(_is_tty: bool) -> io::Result<PlatformState> {
        Ok(PlatformState)
    }

    pub fn terminal_size() -> Option<(usize, usize)> {
        None
    }

    pub fn poll_quit_key(_state: &PlatformState) -> bool {
        false
    }

    pub fn restore(_state: &PlatformState) {}
}
