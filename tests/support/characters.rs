//! The characters of the tables of specifications that write a character
//! into a name, a text or a path.

/// Where a character stands in a name or a text of the tables.
#[derive(Clone, Copy, Debug)]
pub enum Position {
    First,
    Middle,
    Last,
}

impl Position {
    /// Each position.
    pub const ALL: [Self; 3] = [Self::First, Self::Middle, Self::Last];
}

/// `c` at `position` among other letters.
pub fn spelled(c: char, position: Position) -> String {
    match position {
        Position::First => format!("{c}a"),
        Position::Middle => format!("a{c}b"),
        Position::Last => format!("a{c}"),
    }
}

/// The characters outside ASCII of the tables: a letter, a superscript
/// digit, an Arabic-Indic digit, a combining accent and a currency sign.
pub const BEYOND_ASCII: [char; 5] = ['é', '²', '٣', '\u{301}', '€'];

/// Each character of ASCII and of [`BEYOND_ASCII`].
pub fn characters() -> Vec<char> {
    (0u8..=0x7F).map(char::from).chain(BEYOND_ASCII).collect()
}
