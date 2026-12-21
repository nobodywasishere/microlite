//! Protocol-independent reads on the preferred program. A view borrows the
//! host for its lifetime so edits cannot race reads or replace its node IDs.
use super::*;
use crate::document::Position;
use microlite_ide::{Hover, Location, SignatureHelp};

pub struct AnalysisView<'a> {
    host: &'a AnalysisHost,
    ctx: Ctx<'a>,
    byte: usize,
}

impl AnalysisHost {
    /// Prepare one position in the selected program. Inactive branches and
    /// template markup have no view. LSP navigation can additionally aggregate
    /// alternate programs, and completion can recover an unfinished edit.
    pub fn view_at<'a>(
        &'a mut self,
        uri: &'a str,
        position: Position,
    ) -> Result<Option<AnalysisView<'a>>, &'static str> {
        self.live_file(uri).map_err(|(_, reason)| reason)?;
        let file = &self.workspace.open[uri];
        let byte = file
            .doc
            .byte_offset(position)
            .filter(|&b| file.doc.byte_span(b, b).start == position)
            .ok_or("Invalid position")?;
        let Some(doc) = file
            .view(self.target(uri))
            .map_or(Some(&file.doc), |v| v.document_at(&file.doc, byte))
            .filter(|doc| doc.in_code(byte))
        else {
            return Ok(None);
        };
        Ok(Some(AnalysisView {
            host: self,
            ctx: self.analysis(uri, doc),
            byte,
        }))
    }
}

impl AnalysisView<'_> {
    pub fn hover(&self) -> Option<Hover<'_>> {
        microlite_ide::hover(&self.ctx, self.byte)
    }
    pub fn signature_help(&self) -> Option<SignatureHelp<'_>> {
        microlite_ide::signature_help(&self.ctx, self.byte)
    }
    pub fn definitions(&mut self) -> Vec<Location> {
        microlite_ide::definition(&mut self.ctx, self.byte, |uri, path| {
            self.host.imports(uri, path)
        })
    }
    pub fn type_definitions(&mut self) -> Vec<Location> {
        microlite_ide::type_definition(&mut self.ctx, self.byte)
    }
    pub fn implementations(&mut self) -> Vec<Location> {
        microlite_ide::implementation(&mut self.ctx, self.byte)
    }
}

#[test]
fn direct_views_observe_edits_stale_versions_and_close() {
    let mut host = AnalysisHost::default();
    let uri = "file:///main.cr";
    let text = "def read : Bool; true; end\nread";
    host.index_source(uri, Some(text), None);
    host.apply_change(DocumentChange::Open {
        uri,
        version: 1,
        language: None,
        text,
    })
    .unwrap();
    let pos = Position {
        line: 1,
        character: 2,
    };
    let mut view = host.view_at(uri, pos).unwrap().unwrap();
    assert_eq!(view.definitions()[0].range.start.line, 0);
    assert!(view.hover().unwrap().content.contains("Bool"));
    host.apply_change(DocumentChange::Replace {
        uri,
        version: 2,
        text: Some("def read : Symbol; :ok; end\nread"),
    })
    .unwrap();
    assert!(
        !host
            .apply_change(DocumentChange::Replace {
                uri,
                version: 1,
                text: None
            })
            .unwrap()
    );
    assert!(
        host.view_at(uri, pos)
            .unwrap()
            .unwrap()
            .hover()
            .unwrap()
            .content
            .contains("Symbol")
    );
    host.apply_change(DocumentChange::Close(uri)).unwrap();
    assert!(host.view_at(uri, pos).is_err());
    assert_eq!(host.source(uri), Some(text));
}
