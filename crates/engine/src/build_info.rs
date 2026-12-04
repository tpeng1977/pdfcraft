//! What this build calls itself. This tree builds the private Joyshop edition, so the version
//! people see is the edition's own ("Joyshop V1.1"); the package version stays semver because
//! Cargo, the Windows resources and the MSI's ProductVersion need one. A local or patched build
//! can still set `PDFCRAFT_BUILD_LABEL` at compile time (`PDFCRAFT_BUILD_LABEL=titlebar cargo
//! build`), so it can be told from another build of the same edition.

/// The package version from the workspace `Cargo.toml` (semver; not what the app shows).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The edition and release people see: the private Joyshop build.
pub const EDITION: &str = "Joyshop V1.1";

/// The compile-time build label, if any.
pub const LABEL: Option<&str> = option_env!("PDFCRAFT_BUILD_LABEL");

/// The version as shown to people: `Joyshop V1.1`, or `Joyshop V1.1 (titlebar)` for a labelled
/// build.
pub fn version() -> String {
    describe(EDITION, LABEL)
}

fn describe(version: &str, label: Option<&str>) -> String {
    match label.map(str::trim).filter(|l| !l.is_empty()) {
        Some(label) => format!("{version} ({label})"),
        None => version.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{EDITION, VERSION, describe, version};

    #[test]
    fn a_label_follows_the_version_and_a_blank_one_is_ignored() {
        assert_eq!(describe("0.7.1", None), "0.7.1");
        assert_eq!(describe("0.7.1", Some("")), "0.7.1");
        assert_eq!(describe("0.7.1", Some("  ")), "0.7.1");
        assert_eq!(describe("0.7.1", Some("titlebar")), "0.7.1 (titlebar)");
    }

    #[test]
    fn the_shown_version_is_the_joyshop_edition() {
        assert_eq!(EDITION, "Joyshop V1.1");
        assert_eq!(VERSION, "1.1.0");
        assert!(version().starts_with("Joyshop V1.1"));
    }
}
