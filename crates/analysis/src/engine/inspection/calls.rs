use super::*;
use microlite_ide::calls::{self, CallSite};

impl AnalysisHost {
    pub fn outgoing(&self, target: &Location, limit: usize) -> Option<Vec<CallSite>> {
        let uri = &target.uri;
        let doc = Document::new(&mut crate::parser(), self.source(uri)?.into(), 0);
        calls::outgoing(&self.analysis(uri, &doc), target.range.start, limit)
    }
    pub fn consumers(
        &self,
        sites: &[Location],
        expected: Option<&crate::index::SymbolId>,
        impact: bool,
        proposed: Option<&str>,
    ) -> Vec<CallSite> {
        let mut files: BTreeMap<&str, Vec<&Location>> = BTreeMap::new();
        for site in sites {
            files.entry(&site.uri).or_default().push(site);
        }
        let mut parser = crate::parser();
        let mut results = vec![];
        for (uri, sites) in files {
            let Some(source) = self.source(uri) else {
                continue;
            };
            let doc = Document::new(&mut parser, source.into(), 0);
            let ctx = self.analysis(uri, &doc);
            results.extend(
                sites
                    .into_iter()
                    .filter_map(|site| calls::consumer(&ctx, site, expected, impact, proposed)),
            );
        }
        results
    }
}
