use std::path::{Component, Path};

pub const PATH_SAFETY_VERSION: &str = "supernova.path-safety/v1";

/// Returns true only for a portable relative file path that cannot escape a
/// bundle or collide with a Windows reserved device name.
pub fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty()
        || path.contains('\\')
        || path.contains(':')
        || path.chars().any(|character| character.is_control())
    {
        return false;
    }
    let parsed = Path::new(path);
    let components: Vec<_> = parsed.components().collect();
    if parsed.is_absolute()
        || components.is_empty()
        || components
            .iter()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return false;
    }
    !path.split('/').any(|component| {
        component.is_empty()
            || component.ends_with('.')
            || component.ends_with(' ')
            || is_windows_reserved_name(component)
    })
}

pub fn is_windows_reserved_name(component: &str) -> bool {
    let base = component
        .split('.')
        .next()
        .unwrap_or(component)
        .to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || base
            .strip_prefix("COM")
            .or_else(|| base.strip_prefix("LPT"))
            .is_some_and(|number| number.len() == 1 && matches!(number.as_bytes()[0], b'1'..=b'9'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_portable_paths_and_rejects_escape_or_windows_names() {
        assert!(is_safe_relative_path("assets/crop.png"));
        assert!(!is_safe_relative_path("../escape.png"));
        assert!(!is_safe_relative_path("/absolute.png"));
        assert!(!is_safe_relative_path("assets\\crop.png"));
        assert!(!is_safe_relative_path("assets/CON.png"));
        assert!(!is_safe_relative_path("assets/com1.txt"));
        assert!(!is_safe_relative_path("assets/trailing."));
    }
}
