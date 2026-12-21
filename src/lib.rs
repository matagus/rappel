//! Headless core: session scanning and parsing (`sessions`), transcript
//! grouping (`transcript`) and path linkification (`file_paths`).
//! No UI; the binary owns the widgets.

pub mod edit_diff;
pub mod file_paths;
pub mod sessions;
#[cfg(test)]
pub mod test_util;
pub mod transcript;
