//! Saved compiler output is an overlay on the existing declaration index.
//! The host runs Crystal. The engine only receives text for known workspace files.
use super::*;

#[derive(Default)]
pub(super) struct Expansions {
    next: u64,
    // A compiler snapshot cannot attest to the expansion of an edited
    // template, even if the invocation lives in an unchanged second file.
    edited_providers: BTreeMap<String, String>,
    pending: BTreeMap<String, u64>,
    files: BTreeMap<String, Snapshot>,
}

impl Expansions {
    pub(super) fn affects(&self, uri: &str, index: &Index) -> bool {
        self.files.contains_key(uri)
            || !self.files.is_empty()
                && (self.edited_providers.contains_key(uri)
                    || index.declarations.iter().any(|d| d.macro_scope.is_some()))
    }
}

struct Snapshot {
    index: Index,
    records: Vec<Record>,
}

struct Record {
    end: usize,
    position: (usize, usize),
    owner: String,
    source: String,
}

impl AnalysisHost {
    pub(super) fn discard_expansions(&mut self, root: &str) -> bool {
        self.macros.expansions.pending.remove(root);
        if self.macros.expansions.files.is_empty() {
            return false;
        }
        self.clear_reflected_sdk();
        self.macros.expansions.files.retain(|uri, _| {
            Project::find(&self.programs.projects, uri).is_none_or(|p| p.root != root)
        });
        true
    }

    // A checkout can supply its own SDK. Compiler records merged into a
    // cached SDK expansion must disappear when the snapshot is replaced.
    pub(super) fn clear_reflected_sdk(&mut self) {
        if let Some(root) = &self.workspace.stdlib_root
            && self
                .macros
                .expansions
                .files
                .keys()
                .any(|uri| uri.starts_with(root))
        {
            self.macros.sdk = Default::default();
            self.macros.previous_sdk = None;
            self.macros.live = Default::default();
            self.programs.pool.get_mut().unwrap().clear();
        }
    }

    pub(super) fn expanded_index(&self, uri: &str) -> Option<(&str, &Index)> {
        let (key, snapshot) = self.macros.expansions.files.get_key_value(uri)?;
        if !self.macros.expansions.edited_providers.is_empty()
            && let Some(project) = Project::find(&self.programs.projects, uri)
            && self
                .macros
                .expansions
                .edited_providers
                .values()
                .any(|root| *root == project.root)
        {
            return None;
        }
        Some((key.as_str(), &snapshot.index))
    }

    pub(super) fn refresh_expansions(&mut self, uri: &str) {
        let was_edited = self
            .macros
            .expansions
            .edited_providers
            .remove(uri)
            .is_some();
        if let Some(file) = self.workspace.open.get(uri)
            && let Some(project) = Project::find(&self.programs.projects, uri)
            && !self.workspace.matches_disk(uri, &file.doc)
            && self
                .workspace
                .disk
                .get(uri)
                .map(|index| &**index)
                .into_iter()
                .chain([&file.index])
                .any(|idx| idx.declarations.iter().any(|d| d.macro_scope.is_some()))
        {
            self.macros
                .expansions
                .edited_providers
                .insert(uri.into(), project.root.clone());
        }
        // Without compiler snapshots, changing a provider's dirty state
        // cannot hide or restore any expansions. The live graphs already
        // checked the actual macro edit in refresh_pool.
        if self.macros.expansions.files.is_empty() {
            return;
        }
        if was_edited != self.macros.expansions.edited_providers.contains_key(uri)
            || self.macros.expansions.files.contains_key(uri)
        {
            self.clear_reflected_sdk();
            self.programs.pool.get_mut().unwrap().clear();
        }
        let Some(snapshot) = self.macros.expansions.files.get_mut(uri) else {
            return;
        };
        let saved = &self.workspace.sources[uri].text;
        let original;
        let doc = if let Some(file) = self.workspace.open.get(uri) {
            &file.doc
        } else {
            original = Document::new(&mut self.workspace.parser, saved.clone(), 0);
            &original
        };
        let prefix = doc
            .text
            .bytes()
            .zip(saved.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        snapshot.index = Project::collect(
            &Default::default(),
            &self.programs.projects,
            &self.programs.default_target,
            doc,
        );
        let empty = HashSet::new();
        for record in &snapshot.records {
            if record.end <= prefix
                && (record.end < saved.len() || saved.ends_with('\n') || doc.text == *saved)
            {
                snapshot.index.add_expansion(
                    doc,
                    &mut self.workspace.parser,
                    record.position,
                    &record.owner,
                    &record.source,
                    &empty,
                );
            }
        }
    }

    pub fn begin_expansions(&mut self, root: &str) -> Option<u64> {
        let root = format!("{}/", root.trim_end_matches('/'));
        self.programs.projects.iter().find(|p| p.root == root)?;
        // The installed compiler may have taken a different version arm.
        self.reflection_inputs(&root)?;
        self.invalidate(ChangeSet::BeginExpansions(&root));
        self.macros.expansions.next += 1;
        self.macros
            .expansions
            .pending
            .insert(root, self.macros.expansions.next);
        Some(self.macros.expansions.next)
    }

    pub fn install_expansions(
        &mut self,
        root: &str,
        ticket: u64,
        records: &[Expansion],
    ) -> Option<bool> {
        let root = format!("{}/", root.trim_end_matches('/'));
        self.programs.projects.iter().find(|p| p.root == root)?;
        if self.macros.expansions.pending.get(&root) != Some(&ticket) {
            return Some(false);
        }
        self.macros.expansions.pending.remove(&root);
        if records.len() > 32768 {
            return None;
        }
        let mut grouped = BTreeMap::<_, Vec<_>>::new();
        for Expansion(uri, line, column, owner, source) in records {
            let uri = uri.as_str();
            if !uri.ends_with(".cr")
                || !self.workspace.sources.contains_key(uri)
                || Project::find(&self.programs.projects, uri).is_none_or(|p| p.root != root)
            {
                continue;
            }
            if *line == 0 || *column == 0 {
                return None;
            }
            grouped
                .entry(uri)
                .or_default()
                .push((*line, *column, owner.as_str(), source.as_str()));
        }
        // Reflection reports an owner shell at its first generated method.
        // Keep the physical type declaration, even if a different file opened it.
        let known_types: HashSet<_> = self
            .workspace
            .disk
            .iter()
            .filter(|(uri, _)| {
                !self.workspace.sources.contains_key(*uri)
                    || Project::find(&self.programs.projects, uri).is_some_and(|p| p.root == root)
            })
            .flat_map(|(_, idx)| {
                idx.constants.iter().filter_map(|(name, ids)| {
                    ids.iter()
                        .any(|&i| idx.declarations[i].is_type())
                        .then_some(name)
                })
            })
            .collect();
        for (uri, entries) in grouped {
            let doc = Document::new(
                &mut self.workspace.parser,
                self.workspace.sources[uri].text.clone(),
                0,
            );
            let mut index = Project::collect(
                &Default::default(),
                &self.programs.projects,
                &self.programs.default_target,
                &doc,
            );
            let mut records = Vec::new();
            for (line, col, owner, text) in entries {
                if index.add_expansion(
                    &doc,
                    &mut self.workspace.parser,
                    (line, col),
                    owner,
                    text,
                    &known_types,
                ) && let Some(end) = crate::index::expansions::invocation_end(&doc, line, col)
                {
                    records.push(Record {
                        end,
                        position: (line, col),
                        owner: owner.into(),
                        source: text.into(),
                    });
                }
            }
            if !records.is_empty() {
                self.macros
                    .expansions
                    .files
                    .insert(uri.to_owned(), Snapshot { index, records });
            }
        }
        for uri in self
            .workspace
            .open
            .keys()
            .filter(|uri| uri.starts_with(&root))
            .cloned()
            .collect::<Vec<_>>()
        {
            self.refresh_expansions(&uri);
        }
        self.invalidate(ChangeSet::InstalledExpansions);
        Some(true)
    }
}
