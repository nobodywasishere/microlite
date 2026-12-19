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
    /// A compiler snapshot covers this file, or its unsaved edits withdrew
    /// one. Without any snapshot, an edited provider changes nothing here.
    pub(super) fn involves(&self, uri: &str) -> bool {
        self.files.contains_key(uri)
            || (!self.files.is_empty() && self.edited_providers.contains_key(uri))
    }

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

impl Server {
    pub(super) fn discard_expansions(&mut self, root: &str) -> bool {
        self.expansions.pending.remove(root);
        if self.expansions.files.is_empty() {
            return false;
        }
        self.clear_reflected_sdk();
        self.expansions
            .files
            .retain(|uri, _| Project::find(&self.projects, uri).is_none_or(|p| p.root != root));
        true
    }

    // A checkout can supply its own SDK. Compiler records merged into a
    // cached SDK expansion must disappear when the snapshot is replaced.
    pub(super) fn clear_reflected_sdk(&mut self) {
        if let Some(root) = &self.stdlib_root
            && self
                .expansions
                .files
                .keys()
                .any(|uri| uri.starts_with(root))
        {
            self.sdk = Default::default();
            self.previous_sdk = None;
            self.live = Default::default();
        }
    }

    pub(super) fn expanded_index(&self, uri: &str) -> Option<(&str, &Index)> {
        let (key, snapshot) = self.expansions.files.get_key_value(uri)?;
        if !self.expansions.edited_providers.is_empty()
            && let Some(project) = Project::find(&self.projects, uri)
            && self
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
        let was_edited = self.expansions.edited_providers.remove(uri).is_some();
        if let Some(file) = self.open.get(uri)
            && let Some(project) = Project::find(&self.projects, uri)
            && !self.matches_disk(uri, &file.doc)
            && self
                .disk
                .get(uri)
                .into_iter()
                .chain([&file.index])
                .any(|idx| idx.declarations.iter().any(|d| d.macro_scope.is_some()))
        {
            self.expansions
                .edited_providers
                .insert(uri.into(), project.root.clone());
        }
        if was_edited != self.expansions.edited_providers.contains_key(uri)
            || self.expansions.files.contains_key(uri)
        {
            self.clear_reflected_sdk();
        }
        let Some(snapshot) = self.expansions.files.get_mut(uri) else {
            return;
        };
        let saved = &self.sources[uri].text;
        let original;
        let doc = if let Some(file) = self.open.get(uri) {
            &file.doc
        } else {
            original = Document::new(&mut self.parser, saved.clone(), 0);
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
            &self.projects,
            &self.default_target,
            doc,
        );
        let empty = HashSet::new();
        for record in &snapshot.records {
            if record.end <= prefix
                && (record.end < saved.len() || saved.ends_with('\n') || doc.text == *saved)
            {
                snapshot.index.add_expansion(
                    doc,
                    &mut self.parser,
                    record.position,
                    &record.owner,
                    &record.source,
                    &empty,
                );
            }
        }
    }

    pub(super) fn begin_expansions(&mut self, root: String) -> Option<Value> {
        self.projects.iter().find(|p| p.root == root)?;
        // The installed compiler may have taken a different version arm.
        self.reflection_inputs(&root)?;
        self.invalidate(ChangeSet::BeginExpansions(&root));
        self.expansions.next += 1;
        self.expansions.pending.insert(root, self.expansions.next);
        Some(json!(self.expansions.next))
    }

    pub(super) fn install_expansions(&mut self, root: String, params: &Value) -> Option<Value> {
        self.projects.iter().find(|p| p.root == root)?;
        let ticket = params["ticket"].as_u64()?;
        if self.expansions.pending.get(&root) != Some(&ticket) {
            return Some(json!(false));
        }
        self.expansions.pending.remove(&root);
        let records = params["records"].as_array()?;
        if records.len() > 32768 {
            return None;
        }
        let mut grouped = BTreeMap::<_, Vec<_>>::new();
        for record in records {
            let [uri, line, column, owner, source] = record.as_array()?.as_slice() else {
                return None;
            };
            let uri = uri.as_str()?;
            if !uri.ends_with(".cr")
                || !self.sources.contains_key(uri)
                || Project::find(&self.projects, uri).is_none_or(|p| p.root != root)
            {
                continue;
            }
            let position = |v: &Value| usize::try_from(v.as_u64()?).ok().filter(|&n| n > 0);
            grouped.entry(uri).or_default().push((
                position(line)?,
                position(column)?,
                owner.as_str()?,
                source.as_str()?,
            ));
        }
        // Reflection reports an owner shell at its first generated method.
        // Keep the physical type declaration, even if a different file opened it.
        let known_types: HashSet<_> = self
            .disk
            .iter()
            .filter(|(uri, _)| {
                !self.sources.contains_key(*uri)
                    || Project::find(&self.projects, uri).is_some_and(|p| p.root == root)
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
            let doc = Document::new(&mut self.parser, self.sources[uri].text.clone(), 0);
            let mut index = Project::collect(
                &Default::default(),
                &self.projects,
                &self.default_target,
                &doc,
            );
            let mut records = Vec::new();
            for (line, col, owner, text) in entries {
                if index.add_expansion(
                    &doc,
                    &mut self.parser,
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
                self.expansions
                    .files
                    .insert(uri.to_owned(), Snapshot { index, records });
            }
        }
        for uri in self
            .open
            .keys()
            .filter(|uri| uri.starts_with(&root))
            .cloned()
            .collect::<Vec<_>>()
        {
            self.refresh_expansions(&uri);
        }
        self.invalidate(ChangeSet::InstalledExpansions);
        Some(json!(true))
    }
}
