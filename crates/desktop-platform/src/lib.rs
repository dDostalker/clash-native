//! Narrow native interface for the desktop worker. No helper process.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

// Leave fields changed independently during this session untouched.
#[cfg(any(windows, target_os = "macos", test))]
fn restore<T: PartialEq>(current: T, applied: T, original: T) -> T {
    if current == applied {
        original
    } else {
        current
    }
}

#[test]
fn restores_only_unchanged_fields() {
    assert_eq!(restore(Some(7890), Some(7890), None), None);
    assert_eq!(restore(Some(1080), Some(7890), None), Some(1080));
    assert_eq!(restore(None, Some(7890), Some(8080)), None);
}
