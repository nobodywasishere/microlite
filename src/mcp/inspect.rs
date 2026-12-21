use super::query::relative;
use super::*;
use std::collections::BTreeMap;

pub(super) fn point(root: &Path, loc: &microlite_server::Location) -> Value {
    let pos = loc.range.start;
    json!({"path":relative(root,&loc.uri),"line":pos.line+1,"column":pos.character+1})
}
impl Project {
    pub(super) fn lookup(
        &mut self,
        root: &Path,
        mut path: Option<PathBuf>,
        method: &str,
        mut pos: Value,
        args: &Value,
    ) -> io::Result<Value> {
        let mut candidate = None;
        if let Some(name) = args["symbol"].as_str() {
            let file = path.as_deref().map(uri).transpose()?;
            let mut hits = self.server.find_symbols(file.as_deref(), name);
            if hits.len() != 1 {
                let count = hits.len();
                hits.truncate(100);
                let hits: Vec<_> = hits
                    .into_iter()
                    .map(|hit| {
                        let mut result = json!(hit);
                        if let Some(d) = hit.declaration {
                            result["location"] = point(root, &d.location);
                        }
                        result
                    })
                    .collect();
                return Ok(
                    json!({"status":if count==0 {"unresolved"} else {"ambiguous"},"count":count,"candidates":hits,
                    "suggestion":"Use a file and exact position to select a declaration or call site."}),
                );
            }
            let hit = hits.pop().unwrap();
            let loc = &hit.declaration.as_ref().unwrap().location;
            path = Some(resolve(root, &relative(root, &loc.uri))?);
            pos = json!(loc.range.start);
            candidate = Some(hit);
        }
        let path = path.as_deref().unwrap();
        let file = uri(path)?;
        let compact = args["compact"] == true || args["snippets"] == true;
        if matches!(method, "hover" | "references") && !compact && candidate.is_none() {
            return self.query(path, method, pos);
        }
        self.open(path)?;
        let position = serde_json::from_value(pos.clone())?;
        if method != "definition" && !self.server.valid_position(&file, position) {
            return Ok(
                json!({"status":"invalid_position","suggestion":"Use one-based UTF-16 coordinates or supply a symbol."}),
            );
        }
        let mut targets = self
            .server
            .definitions(&file, position)
            .map_err(io::Error::other)?;
        if let Some(hit) = &candidate {
            targets = vec![hit.declaration.as_ref().unwrap().location.clone()];
        }
        let mut origin = None;
        for i in 0..targets.len() {
            if let Some(loc) = self.server.origin_at(&targets[i]) {
                if i == 0 {
                    origin = Some(loc.clone());
                }
                if !targets.contains(&loc) {
                    targets.push(loc);
                }
            }
        }
        if method == "definition" {
            return Ok(json!(targets));
        }
        let at_invocation = candidate.is_some() && origin.is_some();
        let symbol = match candidate {
            Some(hit) if hit.declaration.as_ref().is_some_and(|d| d.generated) => hit,
            _ => match self.server.inspect_symbol(&file, position, targets.first()) {
                Ok(symbol) => symbol,
                Err(status) => {
                    return Ok(
                        json!({"status":status, "suggestion":"Check the one-based UTF-16 cursor or supply a symbol name."}),
                    );
                }
            },
        };
        let declaration = symbol.declaration.as_ref();
        let mut info = json!(symbol);
        let defs = targets.as_slice();
        if at_invocation && matches!(method, "references" | "impact") {
            return Ok(
                json!({"status":"unsupported","reason":"The declaration is a macro invocation. Use a method call site to distinguish generated symbols."}),
            );
        }
        if matches!(method, "hierarchy" | "impact") {
            let Some(decl) = declaration else {
                return Ok(json!({"status":"unresolved"}));
            };
            if !decl.callable {
                return Ok(
                    json!({"status":"unsupported","reason":"Expected a callable declaration"}),
                );
            }
            if method == "hierarchy" {
                return self.hierarchy(
                    root,
                    microlite_server::calls::CallTarget {
                        id: decl.id.clone(),
                        symbol: symbol.symbol.clone(),
                        location: decl.location.clone(),
                        generated: decl.generated,
                    },
                    args,
                );
            }
            info["impact"] =
                self.impact(root, &file, position, defs, args["proposed_type"].as_str())?;
        }
        let locations: Vec<_> = defs.iter().map(|d| point(root, d)).collect();
        if method == "inspect" || method == "hover" {
            let mut hover = self.query(path, "hover", pos.clone())?;
            if let Some(decl) = declaration.filter(|d| d.generated)
                && (hover.is_null() || at_invocation)
            {
                hover = json!({"contents":{"kind":"plaintext","value":decl.signature},"range":decl.location.range});
            }
            if method == "hover" {
                return Ok(hover);
            }
            info["hover"] = hover["contents"]["value"].clone();
            info["program"] = self.status(root, Some(&file))?;
            if defs.is_empty() && hover.is_null() && declaration.is_none() {
                info["status"] = json!("unresolved");
                info["suggestion"] =
                    json!("Try a qualified symbol or check the file's entrypoint.");
                return Ok(info);
            }
            if let Some(origin) = origin {
                info["generated_by"] =
                    json!({"invocation":locations[0],"macro":point(root,&origin)});
            }
            if symbol.approximate {
                info["approximation"] = json!(
                    "The inferred type has unknown alternatives. The displayed type may be incomplete."
                );
            }
        }
        if (matches!(method, "inspect" | "impact") || compact)
            && let Some(decl) = declaration
            && let Some(field) = decl
                .backing_field
                .as_deref()
                .and_then(|f| f.strip_prefix('@'))
        {
            let related = self.server.related_field(&decl.owner, field);
            let uses:Vec<_>=related.locations.iter().map(|item|json!({"role":item.role,"evidence":item.role.evidence(),"location":point(root,&item.location)})).collect();
            info["related"] = json!({"locations":uses,"field":related.field,"rename_warnings":related.rename_warnings});
        }
        if method == "impact" {
            info.as_object_mut().unwrap().remove("location");
            info["definitions"] = json!(locations);
            return Ok(info);
        }
        if at_invocation {
            info.as_object_mut().unwrap().remove("location");
            info["status"] = json!("partial");
            info["definitions"] = json!(locations);
            info["suggestion"] =
                json!("Inspect a call site for references to this generated method.");
            return Ok(info);
        }
        let refs = self
            .server
            .reference_locations(&file, position, true)
            .map_err(io::Error::other)?;
        if method == "references" && !compact {
            return Ok(json!(refs));
        }
        let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for loc in refs.iter().filter(|r| !targets.contains(r)) {
            let start = loc.range.start;
            let mut p = json!({"line":start.line+1,"column":start.character+1});
            if args["snippets"] == true
                && let Some(text) = self.server.source(&loc.uri)
            {
                p["snippet"] = json!(text.lines().nth(start.line).map(str::trim));
            }
            groups.entry(relative(root, &loc.uri)).or_default().push(p);
        }
        info.as_object_mut().unwrap().remove("location");
        info["status"] = json!("ok");
        info["definitions"] = json!(locations);
        info["references"] = json!(groups.values().map(Vec::len).sum::<usize>());
        info["files"] = json!(groups.len());
        if compact {
            info["by_file"] = json!(groups);
        }
        Ok(info)
    }
}
