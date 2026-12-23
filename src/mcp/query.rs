use super::*;

type Error = (i32, &'static str);
const INVALID: Error = (
    -32602,
    "Invalid tool arguments. Use workspace paths and 1-based UTF-16 positions.",
);

struct Query<'a> {
    method: &'static str,
    args: &'a Value,
    position: Value,
}

impl<'a> Query<'a> {
    fn parse(name: &Value, args: &'a Value, batch: bool) -> Result<Self, Error> {
        let (_, method, cursor, _) = TOOLS
            .iter()
            .find(|(n, ..)| name == *n)
            .ok_or((-32602, "Unknown tool"))?;
        for (key, val) in args.as_object().ok_or(INVALID)? {
            match key.as_str() {
                "id" if batch && (val.is_number() || val.is_string()) => (),
                "operation" if batch => (),
                "symbol" if named(method) && val.as_str().is_some_and(|s| !s.trim().is_empty()) => {
                }
                "compact" | "snippets" if *method == "references" && val.is_boolean() => (),
                "proposed_type"
                    if *method == "impact"
                        && val
                            .as_str()
                            .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= 512) => {}
                "depth"
                    if *method == "hierarchy"
                        && val.as_u64().is_some_and(|n| (1..=3).contains(&n)) => {}
                "direction"
                    if *method == "hierarchy" && (val == "outgoing" || val == "incoming") => {}
                "path" if val.is_string() => (),
                "line" | "column" if *cursor => (),
                _ => return Err(INVALID),
            }
        }
        let symbol = args["symbol"].is_string();
        if symbol && (args.get("line").is_some() || args.get("column").is_some()) {
            return Err(INVALID);
        }
        if !symbol && *method != "status" && !args["path"].is_string() {
            return Err(INVALID);
        }
        let coordinate = |key: &str| {
            args[key]
                .as_u64()
                .and_then(|v| v.checked_sub(1))
                .ok_or(INVALID)
        };
        let position = if *cursor && !symbol {
            json!({"line":coordinate("line")?,"character":coordinate("column")?})
        } else {
            Value::Null
        };
        Ok(Self {
            method,
            args,
            position,
        })
    }

    fn run(&self, project: &mut Project, root: &Path, complete: bool) -> io::Result<Value> {
        let path = self.args["path"]
            .as_str()
            .map(|p| resolve(root, p))
            .transpose()?;
        if self.method == "status" {
            let file = path.as_deref().map(uri).transpose()?;
            let program = project.status(root, file.as_deref())?;
            return Ok(
                json!({"root":root,"index":if complete {"ready"} else {"partial"},
                    "files":project.stamps.len(),"program":program}),
            );
        }
        if named(self.method) {
            return project.lookup(root, path, self.method, self.position.clone(), self.args);
        }
        project.query(path.as_deref().unwrap(), self.method, self.position.clone())
    }
}

impl Project {
    pub(super) fn status(&self, root: &Path, file: Option<&str>) -> io::Result<Value> {
        let mut status = json!(
            self.server
                .program_status(file.unwrap_or(&format!("{}/", uri(root)?)), file.is_some())
        );
        if let Some(url) = status["program_root"].as_str() {
            status["program_root"] = json!(relative(root, url));
        }
        // Discovery reports file URLs. Configured paths keep their spelling.
        if status["discovery"] == true
            && let Some(entries) = status["entrypoints"].as_array_mut()
        {
            for entry in entries {
                if let Some(url) = entry.as_str() {
                    *entry = json!(relative(root, url));
                }
            }
        }
        Ok(status)
    }
}

pub(super) fn relative(root: &Path, url: &str) -> String {
    // On Windows a canonical root starts with \\?\, which URLs drop. Convert
    // both sides from a URL so their prefixes match.
    let inside = || {
        let root = Url::from_file_path(root).ok()?.to_file_path().ok()?;
        let path = Url::parse(url).ok()?.to_file_path().ok()?;
        let path = path.strip_prefix(root).ok()?;
        Some(path.to_string_lossy().replace('\\', "/"))
    };
    inside().unwrap_or_else(|| url.to_owned())
}

impl Session {
    pub(super) fn call(&mut self, params: &Value) -> Result<Value, Error> {
        let args = &params["arguments"];
        let batch = params["name"] == "batch";
        let mut requests = Vec::new();
        if batch {
            let items = args["requests"]
                .as_array()
                .filter(|r| (1..=32).contains(&r.len()))
                .ok_or(INVALID)?;
            if args.as_object().unwrap().len() != 1 {
                return Err(INVALID);
            }
            for (i, item) in items.iter().enumerate() {
                requests.push((
                    item.get("id").cloned().unwrap_or(json!(i)),
                    Query::parse(&item["operation"], item, true),
                ));
            }
        } else {
            requests.push((Value::Null, Ok(Query::parse(&params["name"], args, false)?)));
        }
        let result = (|| -> io::Result<Value> {
            if self.project.is_none() {
                self.project = Some(Project::load(&self.root)?);
            }
            let project = self.project.as_mut().unwrap();
            let complete = project.refresh(&self.root);
            let mut answers = vec![];
            for (id, request) in requests {
                let result = request
                    .map_err(|(_, msg)| io::Error::other(msg))
                    .and_then(|q| q.run(project, &self.root, complete));
                if !batch {
                    project.close();
                    answers.push(result?);
                    break;
                }
                answers.push(match result {
                    Ok(result) => json!({"id":id,"result":result}),
                    Err(e) => json!({"id":id,"error":e.to_string()}),
                });
            }
            project.close();
            let answer = if batch {
                Value::Array(answers)
            } else {
                answers.pop().unwrap()
            };
            let mut content = vec![json!({"type":"text","text":answer.to_string()})];
            if !complete {
                content.push(json!({"type":"text","text":"Partial workspace index. Some files were unreadable or exceeded the scan limit."}));
            }
            Ok(json!({"content":content}))
        })();
        Ok(result.unwrap_or_else(
            |e| json!({"isError":true,"content":[{"type":"text","text":e.to_string()}]}),
        ))
    }
}
