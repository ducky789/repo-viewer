//! Language breakdown of a commit for the language bar (SPEC §8.6.2).

use crate::render::linguist::{self, Linguist};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageBytes {
    pub name: &'static str,
    pub color: Option<&'static str>,
    pub bytes: u64,
    /// Lines of code (SPEC §8.6.3) in the language's files.
    pub lines: u64,
}

/// Bytes per language in `commit` as GitHub Linguist counts them, largest
/// first, with lines of code from `code_lines(path, language)` per file. `None`
/// if Linguist could not be used.
pub fn breakdown(
    linguist: &Linguist,
    commit: gix::ObjectId,
    code_lines: impl Fn(&str, &str) -> Option<u64>,
) -> Option<Vec<LanguageBytes>> {
    let table = linguist::table()?;
    let mut out: Vec<LanguageBytes> = linguist
        .languages(commit)?
        .into_iter()
        .filter(|l| l.bytes > 0)
        .filter_map(|l| {
            let lang = table.get(&l.name)?;
            let lines = (l.files.iter())
                .filter_map(|path| code_lines(path, &l.name))
                .sum();
            Some(LanguageBytes {
                name: &lang.name,
                color: lang.color.as_deref(),
                bytes: l.bytes,
                lines,
            })
        })
        .collect();
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(b.name)));
    Some(out)
}
