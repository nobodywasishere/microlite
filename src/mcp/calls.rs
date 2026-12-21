use super::{inspect::point, query::relative, *};
use std::collections::{HashSet, VecDeque};

const EDGES: usize = 200;
const METHODS: usize = 32;

impl Project {
    fn usages(&mut self, path: &Path, pos: Value, defs: &[Value]) -> io::Result<Vec<Value>> {
        let refs = self.query(path, "references", pos)?;
        Ok(refs
            .as_array()
            .into_iter()
            .flatten()
            .filter(|site| !defs.contains(site))
            .take(EDGES + 1)
            .cloned()
            .collect())
    }

    pub(super) fn impact(
        &mut self,
        root: &Path,
        path: &Path,
        pos: Value,
        defs: &[Value],
        proposed: Option<&str>,
    ) -> io::Result<Value> {
        let mut uses = self.usages(path, pos, defs)?;
        let truncated = uses.len() > EDGES;
        uses.truncate(EDGES);
        let mut consumers = self.server.consumers(&uses, true, proposed);
        for item in &mut consumers {
            item["site"] = point(root, &item["site"]);
            if !item["location"].is_null() {
                item["location"] = point(root, &item["location"]);
            }
        }
        Ok(
            json!({"proposed_type":proposed,"consumers":consumers,"truncated":truncated,"scope":"Direct uses only. A restriction mismatch needs review against other overloads and conversions."}),
        )
    }

    pub(super) fn hierarchy(
        &mut self,
        root: &Path,
        info: &Value,
        args: &Value,
    ) -> io::Result<Value> {
        let incoming = args["direction"] == "incoming";
        let depth = args["depth"].as_u64().unwrap_or(1);
        let mut queue = VecDeque::from([(info.clone(), 0)]);
        let mut visited = HashSet::new();
        let mut edges = Vec::new();
        let mut truncated = false;
        let mut unavailable = vec![];
        while let Some((node, level)) = queue.pop_front() {
            let loc = &node["location"];
            if level == depth || loc.is_null() || !visited.insert(loc.to_string()) {
                continue;
            }
            if visited.len() > METHODS || edges.len() >= EDGES {
                truncated = true;
                break;
            }
            let path = relative(root, loc["uri"].as_str().unwrap());
            let Ok(path) = resolve(root, &path) else {
                unavailable.push(node["symbol"].clone());
                continue;
            };
            if incoming && self.server.macro_origin(loc).is_some() {
                unavailable.push(node["symbol"].clone());
                continue;
            }
            let children = if incoming {
                let sites = self.usages(
                    &path,
                    loc["range"]["start"].clone(),
                    std::slice::from_ref(loc),
                )?;
                truncated |= sites.len() > EDGES;
                self.server.consumers(&sites, false, None)
            } else if let Some(children) = self.server.outgoing(loc, EDGES - edges.len()) {
                children
            } else {
                unavailable.push(node["symbol"].clone());
                continue;
            };
            for next in children {
                if edges.len() == EDGES {
                    truncated = true;
                    break;
                }
                let (caller, callee) = if incoming {
                    (&next, &node)
                } else {
                    (&node, &next)
                };
                edges.push(json!({"caller":caller["symbol"],"callee":callee["symbol"],"site":point(root,&next["site"]),"depth":level+1}));
                queue.push_back((next, level + 1));
            }
        }
        Ok(
            json!({"status":"ok","symbol":info["symbol"],"edges":edges,"truncated":truncated,"unavailable":unavailable}),
        )
    }
}
