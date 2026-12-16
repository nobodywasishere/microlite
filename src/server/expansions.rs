//! Saved compiler output is an overlay on the existing declaration index.
//! The host runs Crystal. The engine only receives text for known workspace files.
use super::*;

#[derive(Default)]
pub(super) struct Expansions {
    next: u64,
    pending: BTreeMap<String, u64>,
    files: BTreeMap<String, Index>,
}

impl Server {
    pub(super) fn invalidate_expansions(&mut self, root: &str) {
        self.expansions.pending.remove(root);
        self.expansions
            .files
            .retain(|uri, _| Project::find(&self.projects, uri).is_none_or(|p| p.root != root));
        self.references.clear();
        self.graphs.get_mut().unwrap().clear();
    }

    pub(super) fn expanded_index(&self, uri: &str) -> Option<(&str, &Index)> {
        let (key, index) = self.expansions.files.get_key_value(uri)?;
        if self
            .open
            .get(uri)
            .is_some_and(|f| !self.matches_disk(uri, &f.doc))
        {
            return None;
        }
        Some((key.as_str(), index))
    }

    pub(super) fn expansion_request(&mut self, method: &str, params: &Value) -> Option<Value> {
        let root = format!("{}/", params["rootUri"].as_str()?.trim_end_matches('/'));
        self.projects.iter().find(|p| p.root == root)?;
        if method == "uvite/beginExpansions" {
            self.invalidate_expansions(&root);
            self.expansions.next += 1;
            self.expansions.pending.insert(root, self.expansions.next);
            return Some(json!(self.expansions.next));
        }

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
                        .then_some(name.as_str())
                })
            })
            .collect();
        for (uri, entries) in grouped {
            let doc = Document::new(&mut self.parser, self.sources[uri].text.clone(), 0);
            let mut index = Project::collect(&self.projects, &doc);
            let before = index.declarations.len();
            for (line, col, owner, text) in entries {
                index.add_expansion(
                    &doc,
                    &mut self.parser,
                    (line, col),
                    owner,
                    text,
                    &known_types,
                );
            }
            if index.declarations.len() != before {
                self.expansions.files.insert(uri.to_owned(), index);
            }
        }
        self.references.clear();
        self.graphs.get_mut().unwrap().clear();
        Some(json!(true))
    }
}
