//! The row flags' vocabulary: one glyph, one wording and one style per flag, shared
//! by the chips that draw them and the key under the Patches table that explains
//! them. Kept in one list because "↻" once meant two things.
//!
//! The glyphs are plain symbols that Segoe UI Symbol, Apple Symbols and DejaVu Sans
//! all draw. Not U+23FB (the power sign), which older systems lack, nor anything an
//! emoji font answers for first (⏳, ⚠, U+25B6), which would come out in colour.

use crate::types::{PatchRow, RebootExpected};

/// One of a row's flags. `glyph` stands in for `label` where the words do not fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Flag {
    pub glyph: &'static str,
    pub label: &'static str,
    /// Its extra CSS class, or empty.
    pub class: &'static str,
}

const fn flag(glyph: &'static str, label: &'static str, class: &'static str) -> Flag {
    Flag {
        glyph,
        label,
        class,
    }
}

/// The device's own flag: a clock, for a restart it is already waiting on. The ↻
/// family below is about the patch.
pub(crate) const REBOOT_PENDING: Flag = flag("◷", "reboot pending", "");
const REBOOT_REQUIRED: Flag = flag("↻", "reboot required", "");
const REBOOT_POSSIBLE: Flag = flag("↻?", "reboot possible", "");
/// The backend's estimate, dashed since it is not NinjaOne's own answer.
const REBOOT_LIKELY: Flag = flag("↻~", "reboot likely", "chip-estimate");
const NO_REBOOT: Flag = flag("⊘", "no reboot", "");
/// The small triangle the disclosures use: U+25B6 is drawn as a colour emoji
/// wherever an emoji font answers for it first.
pub(crate) const JOB_RUNNING: Flag = flag("▸", "job running", "chip-live");

/// Every flag, in the key's order: the device's, then the patch's.
const FLAGS: [Flag; 6] = [
    REBOOT_PENDING,
    JOB_RUNNING,
    REBOOT_REQUIRED,
    REBOOT_POSSIBLE,
    REBOOT_LIKELY,
    NO_REBOOT,
];

/// A flag's tooltip: its own words first, because the chip may be drawn without them.
pub(crate) fn flag_title(flag: Flag, help: &str) -> String {
    let (first, rest) = flag.label.split_at(1);
    format!("{}{rest}. {help}", first.to_uppercase())
}

/// The flag for what a patch says about a reboot: NinjaOne's own answer, or the
/// backend's estimate, and nothing when neither said anything.
pub(crate) fn reboot_expected_flag(expected: RebootExpected) -> Option<Flag> {
    match expected {
        RebootExpected::Yes => Some(REBOOT_REQUIRED),
        RebootExpected::Maybe => Some(REBOOT_POSSIBLE),
        RebootExpected::No => Some(NO_REBOOT),
        RebootExpected::Likely => Some(REBOOT_LIKELY),
        RebootExpected::None => None,
    }
}

/// The key to the glyphs on this page: the flags its rows carry, and only those, so
/// a page without any has no key. `job_running` says whether a device has one.
pub(crate) fn flag_key<'a>(
    rows: impl IntoIterator<Item = &'a PatchRow>,
    job_running: impl Fn(i64) -> bool,
) -> Vec<Flag> {
    let mut seen = Vec::new();
    for row in rows {
        seen.extend(row.needs_reboot.then_some(REBOOT_PENDING));
        seen.extend(reboot_expected_flag(row.reboot_expected));
        seen.extend(job_running(row.device_id).then_some(JOB_RUNNING));
    }
    FLAGS.into_iter().filter(|f| seen.contains(f)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Below 1600px the glyph is all there is to see, so two flags sharing one is
    /// two facts told as one.
    #[test]
    fn every_flag_has_a_glyph_of_its_own() {
        for (i, a) in FLAGS.iter().enumerate() {
            for b in &FLAGS[i + 1..] {
                assert_ne!(a.glyph, b.glyph, "{} and {}", a.label, b.label);
            }
        }
    }

    /// The key is built by filtering `FLAGS`, so a flag missing from it is drawn in the
    /// table and explained nowhere.
    #[test]
    fn every_flag_a_row_can_carry_is_in_the_key() {
        for expected in [
            RebootExpected::Yes,
            RebootExpected::Maybe,
            RebootExpected::No,
            RebootExpected::Likely,
        ] {
            let flag = reboot_expected_flag(expected).expect("a flag");
            assert!(FLAGS.contains(&flag), "{} is not in FLAGS", flag.label);
        }
        assert!(FLAGS.contains(&REBOOT_PENDING) && FLAGS.contains(&JOB_RUNNING));
    }

    #[test]
    fn a_tooltip_starts_with_the_chips_words() {
        assert_eq!(flag_title(REBOOT_PENDING, "Why."), "Reboot pending. Why.");
        assert_eq!(flag_title(NO_REBOOT, "Why."), "No reboot. Why.");
    }
}
