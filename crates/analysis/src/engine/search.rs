use super::{AnalysisError, AnalysisHost, Project, ProjectImports};
use crate::index::Declaration;
fn rank(name: &str, needle: &str) -> Option<u8> {
    if name == needle {
        Some(0)
    } else if name.starts_with(needle) {
        Some(1)
    } else if name.contains(needle) {
        Some(2)
    } else {
        let mut letters = name.chars();
        needle
            .chars()
            .all(|ch| letters.any(|c| c == ch))
            .then_some(3)
    }
}

impl AnalysisHost {
    pub fn search_symbols(&self, query: &str) -> Result<Vec<(&str, &Declaration)>, AnalysisError> {
        const LIMIT: usize = 256;
        let needle = query.trim().trim_start_matches("::").to_lowercase();
        let qualified = needle.contains([':', '#', '.']);
        // Open buffers replace disk entries. Workspace sources exclude the
        // bundled SDK, which would otherwise dominate short queries.
        let files = self
            .workspace
            .open
            .iter()
            .map(|(uri, f)| (uri, &f.index, true))
            .chain(
                self.workspace
                    .sources
                    .keys()
                    .filter(|uri| !self.workspace.open.contains_key(*uri))
                    .filter_map(|uri| {
                        self.workspace
                            .disk
                            .get(uri)
                            .map(|index| (uri, &**index, false))
                    }),
            );
        let mut matches = Vec::new();
        let mut name = String::new();
        for (uri, index, open) in files {
            if self.cancelled() {
                return Err(AnalysisError::Cancelled);
            }
            if (open
                && !self.workspace.sources.contains_key(uri)
                && self
                    .workspace
                    .stdlib_root
                    .as_ref()
                    .is_some_and(|root| uri.starts_with(root)))
                || index.skipped(Project::find(&self.programs.projects, uri))
            {
                continue;
            }
            for d in &index.declarations {
                if d.generated || d.name.is_empty() {
                    continue;
                }
                name.clear();
                if qualified && !d.owner().is_empty() && !d.name.starts_with("::") {
                    name.push_str(d.owner());
                    name.push_str(if d.callable() && needle.contains(['#', '.']) {
                        if d.class_method { "." } else { "#" }
                    } else {
                        "::"
                    });
                }
                name.push_str(&d.name);
                if name.is_ascii() {
                    name.make_ascii_lowercase();
                } else {
                    name = name.to_lowercase();
                }
                let Some(score) = rank(&name, &needle) else {
                    continue;
                };
                matches.push(((score, !open, uri, d.start), d));
                // Bound temporary storage even on an empty query. Keep looking
                // so an exact match late in a large project can still win.
                if matches.len() == 2 * LIMIT {
                    matches.select_nth_unstable_by_key(LIMIT, |&(key, _)| key);
                    matches.truncate(LIMIT);
                }
            }
        }
        matches.sort_unstable_by_key(|&(key, _)| key);
        Ok(matches
            .into_iter()
            .take(LIMIT)
            .map(|((_, _, uri, _), d)| (uri.as_str(), d))
            .collect())
    }
}
