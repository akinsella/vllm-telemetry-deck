//! Theme names accepted by `--theme` and the config file. The palettes live in `assets/app.css`.

/// Names accepted by `--theme` and the config file.
pub(crate) const NAMES: [&str; 10] = [
    "default",
    "dark",
    "black",
    "dracula",
    "gruvbox",
    "nord",
    "monokai",
    "tokyo-night",
    "purple",
    "light",
];

/// Looks up a palette name (case-insensitive) and returns its canonical spelling.
pub(crate) fn canonical(name: &str) -> Option<&'static str> {
    let lower = name.trim().to_ascii_lowercase();
    NAMES.iter().copied().find(|known| *known == lower)
}

/// Comma-separated list of valid names for error messages and help.
pub(crate) fn names() -> String {
    NAMES.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_advertised_theme_resolves() {
        for name in NAMES {
            assert_eq!(canonical(name), Some(name));
        }
        assert_eq!(canonical("Dracula"), Some("dracula"));
        assert_eq!(canonical("Dark"), Some("dark"));
        assert_eq!(canonical("Black"), Some("black"));
        assert_eq!(canonical("Monokai"), Some("monokai"));
        assert_eq!(canonical("Tokyo-Night"), Some("tokyo-night"));
        assert_eq!(canonical("Purple"), Some("purple"));
        assert!(canonical("solarized").is_none());
    }
}
