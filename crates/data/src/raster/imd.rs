//! The `.IMD` sidecar Maxar (DigitalGlobe) delivers beside an image: lines of `key = value;`,
//! some in `BEGIN_GROUP`/`END_GROUP` blocks. Only what says how the pixels are scaled is read:
//! whether they are atmospherically compensated surface reflectance (`radiometricEnhancement =
//! "ACOMP"`) and which satellite took them (`satId`), from which the value that stands for 100%
//! reflectance follows.

use std::path::{Path, PathBuf};

/// The most bytes of a sidecar read (they are a few kilobytes).
const MAX_BYTES: u64 = 1 << 20;

/// What a sidecar says of the image's pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Imd {
    /// The pixels are atmospherically compensated surface reflectance.
    pub acomp: bool,
    /// The satellite, as the sidecar writes it (`LG03`, `WV03`, `GE01`).
    pub satellite: Option<String>,
}

impl Imd {
    /// The stored value that stands for 100% reflectance, when the pixels are compensated
    /// reflectance: 2¹⁴ from a WorldView Legion satellite (14-bit), 2¹¹ from the others (11-bit).
    pub fn reflectance_max(&self) -> Option<f64> {
        let legion = self.satellite.as_deref().is_some_and(|s| s.to_ascii_uppercase().starts_with("LG"));
        self.acomp.then_some(if legion { 16384.0 } else { 2048.0 })
    }
}

/// A sidecar's text, read: the first `radiometricEnhancement` and `satId` it gives, wherever
/// they are. Anything else is passed over.
pub fn parse(text: &str) -> Imd {
    let mut imd = Imd::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = value.trim().trim_end_matches(';').trim().trim_matches('"');
        match key.trim() {
            "radiometricEnhancement" => imd.acomp |= value.eq_ignore_ascii_case("ACOMP"),
            "satId" if imd.satellite.is_none() && !value.is_empty() => {
                imd.satellite = Some(value.chars().take(16).collect());
            }
            _ => {}
        }
    }
    imd
}

/// The names a sidecar of the image at `path` may have: its own with `.IMD` or `.imd` for its
/// extension.
fn sidecar_paths(path: &Path) -> [PathBuf; 2] {
    [path.with_extension("IMD"), path.with_extension("imd")]
}

/// The sidecar beside `path`, when there is one that can be read as text.
pub fn read(path: &Path) -> Option<Imd> {
    sidecar_paths(path).into_iter().find_map(|p| {
        let meta = std::fs::metadata(&p).ok()?;
        if !meta.is_file() || meta.len() > MAX_BYTES {
            return None;
        }
        crate::provenance::read_to_string(&p).ok().map(|text| parse(&text))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEGION: &str = "version = \"29.9\";\nbandId = \"Multi\";\nradiometricLevel = \"Corrected\";\nradiometricEnhancement = \"ACOMP\";\nbitsPerPixel = 16;\nBEGIN_GROUP = BAND_C\n\tULLon =  -90.20598623;\n\tabsCalFactor = -9.990000e+02;\nEND_GROUP = BAND_C\nBEGIN_GROUP = IMAGE_1\n\tsatId = \"LG03\";\n\tmode = \"FullSwath\";\nEND_GROUP = IMAGE_1\nEND;\n";

    /// Compensated reflectance from a Legion satellite is 14-bit; from another, 11-bit; an image
    /// that isn't compensated has no reflectance scale.
    #[test]
    fn acomp_and_the_satellite_give_the_reflectance_scale() {
        let legion = parse(LEGION);
        assert_eq!(legion, Imd { acomp: true, satellite: Some("LG03".into()) });
        assert_eq!(legion.reflectance_max(), Some(16384.0));
        let wv3 = parse(&LEGION.replace("LG03", "WV03"));
        assert_eq!(wv3.reflectance_max(), Some(2048.0));
        let raw = parse(&LEGION.replace("\"ACOMP\"", "\"Off\""));
        assert_eq!((raw.acomp, raw.reflectance_max()), (false, None));
        // Without a satellite it is taken as one of the others.
        assert_eq!(parse("radiometricEnhancement = \"ACOMP\";").reflectance_max(), Some(2048.0));
    }

    /// Text that isn't a sidecar's says nothing, and doesn't panic.
    #[test]
    fn junk_says_nothing() {
        for text in ["", "=", "====\n=;\n", "satId", "satId = ;", "\u{0}\u{1}=\"", "radiometricEnhancement"] {
            assert_eq!(parse(text).reflectance_max(), None, "{text:?}");
        }
        assert_eq!(parse(&format!("satId = \"{}\";", "X".repeat(4000))).satellite.map(|s| s.len()), Some(16));
    }

    /// The sidecar is found beside the image by its name, in either case.
    #[test]
    fn the_sidecar_beside_the_image_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("scene.TIF");
        assert_eq!(read(&image), None);
        std::fs::write(dir.path().join("scene.IMD"), LEGION).unwrap();
        assert_eq!(read(&image).and_then(|i| i.reflectance_max()), Some(16384.0));
    }
}
