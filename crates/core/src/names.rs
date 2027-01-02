//! Which sheet and defined names are the same one.

/// Whether two sheet or defined names are the same one, as Excel compares them: whatever the case
/// of their letters, accented ones too. `AÑO` is `año`, and a file with both is damaged for it.
pub fn same_name(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
        || (!(a.is_ascii() && b.is_ascii()) && a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase)))
}

/// What to look a name up by: two names have the same one when they are the [`same_name`].
pub fn name_key(name: &str) -> String {
    if name.is_ascii() { name.to_ascii_lowercase() } else { name.chars().flat_map(char::to_lowercase).collect() }
}
