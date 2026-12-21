use super::{inspect::point, query::relative, *};
use microlite_server::{
    Location,
    calls::{self, CallTarget, EDGE_LIMIT},
};

impl Project {
    fn usages(
        &mut self,
        uri: &str,
        pos: microlite::document::Position,
        defs: &[Location],
        generated: Option<&calls::SymbolId>,
    ) -> io::Result<Vec<Location>> {
        let hits = if let Some(id) = generated {
            self.server
                .declaration_references(id, true)
                .map_err(io::Error::other)?
        } else {
            self.server
                .reference_locations(uri, pos, true)
                .map_err(io::Error::other)?
        };
        Ok(hits
            .into_iter()
            .filter(|site| !defs.contains(site))
            .take(EDGE_LIMIT + 1)
            .collect())
    }

    pub(super) fn impact(
        &mut self,
        root: &Path,
        uri: &str,
        pos: microlite::document::Position,
        defs: &[Location],
        generated: Option<&calls::SymbolId>,
        proposed: Option<&str>,
    ) -> io::Result<Value> {
        let mut uses = self.usages(uri, pos, defs, generated)?;
        let truncated = uses.len() > EDGE_LIMIT;
        uses.truncate(EDGE_LIMIT);
        let mut consumers = vec![];
        for site in self.server.consumers(&uses, generated, true, proposed) {
            let mut item = json!({"site":point(root,&site.site),"symbol":"<top-level>"});
            if let Some(target) = site.target {
                item["symbol"] = json!(target.symbol);
                item["location"] = point(root, &target.location);
                item["generated"] = json!(target.generated);
            }
            if let Some(details) = site.impact {
                if let Some((bound, matches)) = details.requirement {
                    item["restriction"] = json!(bound);
                    if let Some(matched) = matches {
                        item["matches_restriction"] = json!(matched);
                    }
                }
                if let Some(context) = details.context {
                    item["context"] = json!(context);
                }
                if let Some(operation) = details.operation {
                    item["operation"] = json!(operation);
                }
                item["snippet"] = json!(details.snippet);
            }
            consumers.push(item);
        }
        Ok(
            json!({"proposed_type":proposed,"consumers":consumers,"truncated":truncated,"scope":"Direct uses only. A restriction mismatch needs review against other overloads and conversions."}),
        )
    }

    pub(super) fn hierarchy(
        &mut self,
        root: &Path,
        start: CallTarget,
        args: &Value,
    ) -> io::Result<Value> {
        let symbol = start.symbol.clone();
        let incoming = args["direction"] == "incoming";
        let depth = args["depth"].as_u64().unwrap_or(1) as usize;
        let mut truncated = false;
        let result =
            calls::hierarchy(start, incoming, depth, |node, remaining| -> io::Result<_> {
                let loc = &node.location;
                let Ok(path) = resolve(root, &relative(root, &loc.uri)) else {
                    return Ok(None);
                };
                if incoming {
                    let uri = self.open(&path)?;
                    let sites = self.usages(
                        &uri,
                        loc.range.start,
                        std::slice::from_ref(loc),
                        node.generated.then_some(&node.id),
                    )?;
                    truncated |= sites.len() > EDGE_LIMIT;
                    Ok(Some(self.server.consumers(
                        &sites,
                        Some(&node.id),
                        false,
                        None,
                    )))
                } else {
                    Ok(self.server.outgoing(loc, remaining))
                }
            })?;
        let edges:Vec<_>=result.edges.into_iter().map(|e|json!({"caller":e.caller,"callee":e.callee,"site":point(root,&e.site),"depth":e.depth})).collect();
        Ok(
            json!({"status":"ok","symbol":symbol,"edges":edges,"truncated":truncated||result.truncated,"unavailable":result.unavailable}),
        )
    }
}
