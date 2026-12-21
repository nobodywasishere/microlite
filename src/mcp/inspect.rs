use super::query::relative;
use super::*;
use std::collections::BTreeMap;

pub(super) fn point(root: &Path, loc: &Value) -> Value {
    let pos = &loc["range"]["start"];
    json!({"path":relative(root,loc["uri"].as_str().unwrap()),"line":pos["line"].as_u64().unwrap()+1,"column":pos["character"].as_u64().unwrap()+1})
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
            let mut hits = self.server.symbol_candidates(file.as_deref(), name);
            if hits.len() != 1 {
                let count = hits.len();
                hits.truncate(100);
                for hit in &mut hits {
                    hit["location"] = point(root, &hit["location"]);
                }
                return Ok(
                    json!({"status":if count==0 {"unresolved"} else {"ambiguous"},"count":count,"candidates":hits,
                    "suggestion":"Use a file and exact position to select a declaration or call site."}),
                );
            }
            let hit = hits.pop().unwrap();
            let loc = &hit["location"];
            path = Some(resolve(
                root,
                &relative(root, loc["uri"].as_str().unwrap()),
            )?);
            pos = loc["range"]["start"].clone();
            candidate = Some(hit);
        }
        let path = path.as_deref().unwrap();
        let file = uri(path)?;
        let compact = args["compact"] == true || args["snippets"] == true;
        if matches!(method, "hover" | "definition" | "references")
            && !compact
            && candidate.is_none()
        {
            return self.query(path, method, pos);
        }
        self.open(path)?;
        if !self.server.valid_position(&file, &pos) {
            return Ok(
                json!({"status":"invalid_position","suggestion":"Use one-based UTF-16 coordinates or supply a symbol."}),
            );
        }
        let mut definitions = self.query(path, "definition", pos.clone())?;
        if let Some(hit) = &candidate {
            let mut targets = vec![hit["location"].clone()];
            if let Some(origin) = self.server.macro_origin(&targets[0]) {
                targets.push(origin);
            }
            definitions = json!(targets);
        }
        if method == "definition" {
            return Ok(definitions);
        }
        let defs = definitions
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let origin = defs.first().and_then(|d| self.server.macro_origin(d));
        let at_invocation = candidate.is_some() && origin.is_some();
        let mut info = match candidate {
            Some(hit) if hit["generated"] == true => hit,
            _ => self.server.inspect_at(&file, &pos, defs),
        };
        if info["status"].is_string() {
            info["suggestion"] =
                json!("Check the one-based UTF-16 cursor or supply a symbol name.");
            return Ok(info);
        }
        if at_invocation && matches!(method, "references" | "impact") {
            return Ok(
                json!({"status":"unsupported","reason":"The declaration is a macro invocation. Use a method call site to distinguish generated symbols."}),
            );
        }
        if matches!(method, "hierarchy" | "impact") {
            if info["location"].is_null() {
                return Ok(json!({"status":"unresolved"}));
            }
            if info["callable"] != true {
                return Ok(
                    json!({"status":"unsupported","reason":"Expected a callable declaration"}),
                );
            }
            if method == "hierarchy" {
                return self.hierarchy(root, &info, args);
            }
            info["impact"] = self.impact(
                root,
                path,
                pos.clone(),
                defs,
                args["proposed_type"].as_str(),
            )?;
        }
        let locations: Vec<_> = defs.iter().map(|d| point(root, d)).collect();
        if method == "inspect" || method == "hover" {
            let mut hover = self.query(path, "hover", pos.clone())?;
            if info["generated"] == true && (hover.is_null() || at_invocation) {
                hover = json!({"contents":{"kind":"plaintext","value":info["signature"]},"range":info["location"]["range"]});
            }
            if method == "hover" {
                return Ok(hover);
            }
            info["hover"] = hover["contents"]["value"].clone();
            info["program"] = self.status(root, Some(&file))?;
            if defs.is_empty() && hover.is_null() && info["location"].is_null() {
                info["status"] = json!("unresolved");
                info["suggestion"] =
                    json!("Try a qualified symbol or check the file's entrypoint.");
                return Ok(info);
            }
            if let Some(origin) = origin {
                info["generated_by"] =
                    json!({"invocation":locations[0],"macro":point(root,&origin)});
            }
            if info["approximate"] == true {
                info["approximation"] = json!(
                    "The inferred type has unknown alternatives. The displayed type may be incomplete."
                );
            }
        }
        if (matches!(method, "inspect" | "impact") || compact)
            && let Some(field) = info["backing_field"]
                .as_str()
                .and_then(|f| f.strip_prefix('@'))
        {
            let mut related = self
                .server
                .related_field(info["owner"].as_str().unwrap(), field);
            for item in related["locations"].as_array_mut().unwrap() {
                item["location"] = point(root, &item["location"]);
            }
            info["related"] = related;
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
        let refs = self.query(path, "references", pos)?;
        if method == "references" && !compact {
            return Ok(refs);
        }
        let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for loc in refs
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| !defs.contains(r))
        {
            let mut p = point(root, loc);
            let path = p.as_object_mut().unwrap().remove("path").unwrap();
            if args["snippets"] == true
                && let Some(text) = self.server.source(loc["uri"].as_str().unwrap())
            {
                p["snippet"] = json!(
                    text.lines()
                        .nth(p["line"].as_u64().unwrap() as usize - 1)
                        .map(str::trim)
                );
            }
            groups
                .entry(path.as_str().unwrap().into())
                .or_default()
                .push(p);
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
