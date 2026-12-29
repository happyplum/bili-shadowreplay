//! Paths taken from requests, kept inside the directory they are served from.

use std::io;
use std::path::{Component, Path, PathBuf};

/// `path`, `/`-separated and relative, joined onto `base`.
///
/// Every segment must be a single plain file name: `..`, `.`, empty segments,
/// absolute paths and Windows prefixes or `\` separators are rejected, so the
/// result can never escape `base`. Names made only of dots and spaces (`.. `,
/// `...`) are rejected too, since Windows trims trailing dots and spaces and
/// could read them as `..`.
pub(crate) fn join_relative(base: &Path, path: &str) -> Option<PathBuf> {
    let mut resolved = base.to_path_buf();
    for segment in path.split('/') {
        let mut components = Path::new(segment).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(name)), None)
                if !name
                    .to_string_lossy()
                    .trim_end_matches([' ', '.'])
                    .is_empty() =>
            {
                resolved.push(name)
            }
            _ => return None,
        }
    }
    Some(resolved)
}

fn invalid_key() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid asset path")
}

/// Keys use `/` separators on every platform. Reject ambiguous Windows names as
/// well, so the asset namespace has the same meaning on all supported hosts.
pub(crate) fn validate_key(key: &str) -> io::Result<()> {
    if key.is_empty() {
        return Err(invalid_key());
    }
    for component in key.split('/') {
        validate_component(component)?;
    }
    Ok(())
}

fn validate_component(component: &str) -> io::Result<()> {
    if component.is_empty()
        || component == "."
        || component == ".."
        || component.ends_with(['.', ' '])
        || component
            .chars()
            .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
    {
        return Err(invalid_key());
    }
    let stem = component
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
    {
        return Err(invalid_key());
    }
    Ok(())
}
