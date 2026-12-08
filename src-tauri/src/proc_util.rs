//! Keeps child processes from opening a console window on Windows.
//!
//! Blocklight is a GUI program, so on Windows every console program it
//! starts (`java.exe`, `taskkill`, `wmic`, ...) gets a brand-new console
//! window unless it's started with `CREATE_NO_WINDOW`. Without this the
//! person sees blank terminals flash open (and, for the game itself,
//! stay open until it exits). Output is still captured through pipes;
//! only the window goes away. On other platforms this does nothing.

/// Windows' `CREATE_NO_WINDOW` process creation flag.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub trait NoWindow {
    /// Don't open a console window for this child process (Windows only).
    fn no_window(&mut self) -> &mut Self;
}

impl NoWindow for std::process::Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(CREATE_NO_WINDOW);
        }
        self
    }
}

impl NoWindow for tokio::process::Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            self.creation_flags(CREATE_NO_WINDOW);
        }
        self
    }
}
