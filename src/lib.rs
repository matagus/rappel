//! Session store: scanning, parsing, searching. No UI; the binary owns widgets.

/// /// Sorted distinct values for filter dropdowns; shared with the binary crate.
pub fn distinct_sorted<T: Ord>(values: impl IntoIterator<Item = T>) -> Vec<T> {
    values
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub mod file_paths;
pub mod highlight;
pub mod markdown_view;
pub mod sessions;
#[cfg(test)]
pub mod test_util;
