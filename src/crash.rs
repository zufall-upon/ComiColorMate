//! Where the app ended unexpectedly goes into its log: a panic's source line, or the
//! module and offset of a fault in native code (GPU drivers, ONNX Runtime). Texts that
//! can hold a book's name or a folder are left out.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static LOG: OnceLock<PathBuf> = OnceLock::new();

fn note(text: &str) {
    if let Some(log) = LOG.get() {
        crate::record(log, &format!("異常終了: v{} {text}", env!("CARGO_PKG_VERSION")));
    }
}

/// From now on an unexpected end leaves its place in `log`.
pub fn watch(log: &Path) {
    if LOG.set(log.to_owned()).is_err() {
        return;
    }
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map_or_else(|| "?".into(), |l| format!("{}:{}", l.file().rsplit(['/', '\\']).next().unwrap_or_default(), l.line()));
        let thread = std::thread::current();
        note(&format!("{place} [{}] {}", thread.name().unwrap_or("-"), reason(info.payload())));
        usual(info);
    }));
    #[cfg(windows)]
    native::watch();
}

/// A panic's text as far as it cannot name a file: up to the first quote or separator.
fn reason(payload: &dyn std::any::Any) -> String {
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        return (*text).to_owned();
    }
    let text = payload.downcast_ref::<String>().map_or("", String::as_str);
    let end = ["\"", "\\", "/", " of `"].iter().filter_map(|mark| text.find(mark)).min();
    let text: String = text[..end.unwrap_or(text.len())].chars().take(200).collect();
    if end.is_some() { format!("{text}…") } else { text }
}

#[cfg(windows)]
mod native {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[repr(C)]
    struct Record {
        code: u32,
        flags: u32,
        next: *const Record,
        address: *const c_void,
    }
    #[repr(C)]
    struct Pointers {
        record: *const Record,
        context: *const c_void,
    }
    type Filter = unsafe extern "system" fn(*const Pointers) -> i32;
    #[link(name = "kernel32")]
    extern "system" {
        fn SetUnhandledExceptionFilter(filter: Option<Filter>) -> *const c_void;
        fn GetModuleHandleExW(flags: u32, address: *const c_void, module: *mut isize) -> i32;
        fn GetModuleFileNameW(module: isize, name: *mut u16, len: u32) -> u32;
    }

    pub fn watch() {
        // SAFETY: the filter lives as long as the program.
        unsafe { SetUnhandledExceptionFilter(Some(ended)) };
    }

    /// The file name of the module at `address`, and how far into it that is.
    fn module_of(address: *const c_void) -> String {
        let (mut module, mut name) = (0isize, [0u16; 1024]);
        // FROM_ADDRESS | UNCHANGED_REFCOUNT. SAFETY: both buffers are this call's.
        let n = unsafe {
            if GetModuleHandleExW(0x4 | 0x2, address, &mut module) == 0 {
                return "?".into();
            }
            GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) as usize
        };
        let name = String::from_utf16_lossy(&name[..n.min(name.len())]);
        format!("{}+0x{:x}", name.rsplit('\\').next().unwrap_or_default(), (address as usize).wrapping_sub(module as usize))
    }

    /// The last thing that runs: Windows ends the program right after, as it would have.
    unsafe extern "system" fn ended(pointers: *const Pointers) -> i32 {
        static ONCE: AtomicBool = AtomicBool::new(false);
        if !ONCE.swap(true, Ordering::SeqCst) {
            // SAFETY: Windows hands over valid records.
            if let Some(record) = unsafe { pointers.as_ref().and_then(|p| p.record.as_ref()) } {
                super::note(&format!("0x{:08X} {}", record.code, module_of(record.address)));
            }
        }
        0 // EXCEPTION_CONTINUE_SEARCH
    }

    #[cfg(test)]
    #[test]
    fn a_function_is_found_in_its_module() {
        assert!(module_of(watch as *const c_void).to_lowercase().contains(".exe+0x"));
        assert_eq!(module_of(std::ptr::null()), "?");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panics_reason_names_no_file() {
        let said = |text: &str| reason(&text.to_owned());
        assert_eq!(said("index out of bounds: the len is 3 but the index is 5"), "index out of bounds: the len is 3 but the index is 5");
        for text in ["no page: \"D:\\\\secret.zip\"", "no page: D:\\secret", "byte index 1 is not a char boundary; it is inside 'x' (bytes 0..3) of `secret`"] {
            assert!(!said(text).contains("secret") && said(text).ends_with('…'), "{}", said(text));
        }
        assert_eq!(reason(&"a fixed text"), "a fixed text");
    }

    /// Run by the test below in a process of its own.
    #[test]
    #[ignore]
    fn ends_unexpectedly() {
        let Ok(log) = std::env::var("CCM_CRASH_LOG") else { return };
        #[link(name = "kernel32")]
        extern "system" {
            fn SetErrorMode(mode: u32) -> u32;
            fn RaiseException(code: u32, flags: u32, count: u32, arguments: *const usize);
        }
        watch(Path::new(&log));
        unsafe {
            SetErrorMode(0x8003); // no window of Windows' own
            if std::env::var_os("CCM_CRASH_NATIVE").is_some() {
                RaiseException(0xC000_0005, 1, 0, std::ptr::null());
            }
        }
        let book = format!("{log}/a book");
        panic!("{book:?} is gone");
    }

    #[test]
    fn an_unexpected_end_leaves_its_place_in_the_log() {
        let dir = std::env::temp_dir().join(format!("ccm-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for native in [false, true] {
            let log = dir.join(format!("{native}.log"));
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["crash::tests::ends_unexpectedly", "--exact", "--ignored"]).env("CCM_CRASH_LOG", &log);
            if native {
                child.env("CCM_CRASH_NATIVE", "1");
            }
            assert!(!child.output().unwrap().status.success());
            let text = std::fs::read_to_string(&log).unwrap();
            assert!(text.contains("異常終了: v") && !text.contains("a book"), "{text}");
            assert!(text.contains(if native { "0xC0000005 " } else { "crash.rs:" }), "{text}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
