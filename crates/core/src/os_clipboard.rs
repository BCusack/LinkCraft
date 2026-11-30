//! The Windows clipboard, text only. Other platforms get stubs so the core
//! builds and tests everywhere; clipboard sync there is a no-op.
//!
//! Changes are found by polling `GetClipboardSequenceNumber`, which is cheap
//! and needs no window or message loop.

/// Changes whenever any app writes the clipboard.
pub fn sequence() -> u32 {
    imp::sequence()
}

/// Current clipboard text, or `None` if there is none, it can't be opened,
/// or the app that wrote it asked monitors to skip it (password managers).
pub fn read_text() -> Option<String> {
    imp::read_text()
}

/// Replace the clipboard with `text`. Returns false if it couldn't be opened.
pub fn write_text(text: &str) -> bool {
    imp::write_text(text)
}

#[cfg(windows)]
mod imp {
    use std::{ptr, thread, time::Duration};

    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
            IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
    };

    const CF_UNICODETEXT: u32 = 13;

    /// Formats that mark content as private: password managers set these so
    /// clipboard history and sync tools leave it alone.
    const PRIVATE_FORMATS: &[&str] = &[
        "ExcludeClipboardContentFromMonitorProcessing",
        "Clipboard Viewer Ignore",
    ];

    pub fn sequence() -> u32 {
        // SAFETY: no arguments, no preconditions.
        unsafe { GetClipboardSequenceNumber() }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn is_private() -> bool {
        PRIVATE_FORMATS.iter().any(|name| {
            let name = wide(name);
            // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call.
            let format = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
            // SAFETY: plain query on a format ID.
            format != 0 && unsafe { IsClipboardFormatAvailable(format) } != 0
        })
    }

    /// Open the clipboard, retrying briefly: another app may hold it.
    fn open() -> Option<Guard> {
        for _ in 0..10 {
            // SAFETY: a null owner window is allowed.
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Some(Guard);
            }
            thread::sleep(Duration::from_millis(10));
        }
        None
    }

    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: only created after a successful OpenClipboard.
            unsafe { CloseClipboard() };
        }
    }

    pub fn read_text() -> Option<String> {
        // SAFETY: plain query.
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) } == 0 || is_private() {
            return None;
        }
        let _guard = open()?;
        // SAFETY: the clipboard is open; the handle stays owned by the clipboard.
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: `handle` is a valid global memory handle for CF_UNICODETEXT.
        let data = unsafe { GlobalLock(handle) } as *const u16;
        if data.is_null() {
            return None;
        }
        // SAFETY: the block is at least GlobalSize bytes; stop at the first NUL
        // or the end of the block, whichever comes first.
        let text = unsafe {
            let max = GlobalSize(handle) / 2;
            let slice = std::slice::from_raw_parts(data, max);
            let len = slice.iter().position(|&c| c == 0).unwrap_or(max);
            String::from_utf16_lossy(&slice[..len])
        };
        // SAFETY: matches the GlobalLock above.
        unsafe { GlobalUnlock(handle) };
        Some(text)
    }

    pub fn write_text(text: &str) -> bool {
        let units = wide(text);
        let bytes = units.len() * 2;
        let Some(_guard) = open() else { return false };
        // SAFETY: standard allocate-copy-hand-over sequence for SetClipboardData.
        // On success the clipboard owns the memory; on failure we free it.
        unsafe {
            let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if mem.is_null() {
                return false;
            }
            let dst = GlobalLock(mem) as *mut u16;
            if dst.is_null() {
                GlobalFree(mem);
                return false;
            }
            ptr::copy_nonoverlapping(units.as_ptr(), dst, units.len());
            GlobalUnlock(mem);
            EmptyClipboard();
            if SetClipboardData(CF_UNICODETEXT, mem).is_null() {
                GlobalFree(mem);
                return false;
            }
        }
        true
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn sequence() -> u32 {
        0
    }
    pub fn read_text() -> Option<String> {
        None
    }
    pub fn write_text(_text: &str) -> bool {
        false
    }
}

#[cfg(all(test, windows))]
mod tests {
    /// Overwrites your clipboard, so it only runs when asked:
    /// `cargo test -p linkcraft-core os_clipboard -- --ignored`
    #[test]
    #[ignore]
    fn write_then_read_round_trips() {
        let before = super::sequence();
        assert!(super::write_text("LinkCraft clipboard test ✓"));
        assert_ne!(super::sequence(), before);
        assert_eq!(
            super::read_text().as_deref(),
            Some("LinkCraft clipboard test ✓")
        );
    }
}
