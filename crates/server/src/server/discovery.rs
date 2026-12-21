//! Offline inspection of the same import decisions used by editor queries.
use super::*;

impl Server {
    #[doc(hidden)]
    pub fn inspect_programs(&self) -> Value {
        let project = &self.projects[0];
        let relative = |s: &str| s.trim_start_matches(&project.root).to_owned();
        let mut rows = BTreeMap::new();
        let mut cache = SearchGraphs::default();
        for uri in self.disk.keys().filter(|s| s.ends_with(".cr")) {
            let index = self.index(uri).unwrap();
            let selected = self.input_imports(uri, index);
            let mut missing = vec![];
            let mut edges = vec![];
            for name in selected
                .as_deref()
                .unwrap_or_else(|| index.imports_for(Some(project)))
            {
                let paths = self.project_imports(uri, name, Some(project));
                if paths.is_empty() {
                    missing.push(name);
                }
                edges.extend(
                    paths
                        .iter()
                        .filter(|p| self.index(p).is_some_and(|i| !i.skipped(Some(project))))
                        .map(|p| relative(p)),
                );
            }
            let files = self.program_files(uri, false, &mut cache);
            rows.insert(relative(uri),json!({"edges":edges,"missing":missing,"current":files.first().map(|f|relative(f.0)), "size":files.len()}));
        }
        json!(rows)
    }
}
