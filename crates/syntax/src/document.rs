use super::{
    ancestors,
    ecr::{Format, Template},
    in_text, word,
};
use std::sync::OnceLock;
use tree_sitter::{InputEdit, Node, Parser, Point, Tree};

// Two spans per declaration add up across an entire SDK. Store just the
// UTF-16 coordinates rather than retaining the tree or a source excerpt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Span {
    pub start: Position,
    pub end: Position,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Position {
    pub line: usize,
    pub character: usize,
}

pub struct TextEdit {
    pub span: Span,
    pub text: String,
}

impl Span {
    pub fn start_line(self) -> usize {
        self.start.line
    }

    // Only the first line of a verbatim fragment shares its parent's column.
    pub fn shifted(self, origin: Self) -> Self {
        let at = |pos: Position| Position {
            line: origin.start.line + pos.line,
            character: pos.character
                + if pos.line == 0 {
                    origin.start.character
                } else {
                    0
                },
        };
        Self {
            start: at(self.start),
            end: at(self.end),
        }
    }

    // Move a location inside unchanged macro text. Only its first line
    // takes the new indentation. Positions already count UTF-16 units.
    pub fn rebase(self, old: Self, new: Self) -> Option<Self> {
        if self == old {
            return Some(new);
        }
        let offset = |pos: Position| {
            let line = pos.line.checked_sub(old.start.line)?;
            Some(Position {
                line,
                character: if line == 0 {
                    pos.character.checked_sub(old.start.character)?
                } else {
                    pos.character
                },
            })
        };
        Some(
            Self {
                start: offset(self.start)?,
                end: offset(self.end)?,
            }
            .shifted(new),
        )
    }
}

/// Only open buffers retain their parse tree.
#[derive(Clone)]
pub struct Document {
    pub text: String,
    pub tree: Tree,
    lines: OnceLock<Vec<usize>>,
    hidden: Box<[std::ops::Range<usize>]>,
    // Only populated if a partial expression swallowed a block delimiter.
    original: Option<Tree>,
    pub recovered_dots: Vec<usize>,
    // Only the last edit can disambiguate a dangling dot from a valid
    // multiline send. This affects live diagnostics only.
    pending_dot: Option<usize>,
    pub edit_start: Option<usize>,
    /// The last change as (start, old end, new end) byte offsets, for
    /// reusing results outside the edited region.
    pub last_edit: Option<(usize, usize, usize)>,
    /// The previous tree after that edit was applied to it, as tree-sitter
    /// needs for changed ranges. None after a recovery swapped trees.
    pub edited: Option<Tree>,
    pub template: Option<Template>,
    pub version: i64,
}

impl Document {
    /// Generated code must parse without the recovery edits allowed in
    /// interactive buffers. A recovered trailing dot can hide a missing call.
    pub fn complete_root(&self) -> Option<Node<'_>> {
        let root = self.tree.root_node();
        (!root.has_error() && self.recovered_dots.is_empty()).then_some(root)
    }

    /// Shared syntactic prerequisite for re-indexing and reusing cached
    /// analysis. Every changed range must belong to this same method body.
    pub fn edited_method(&self) -> Option<Node<'_>> {
        let root = self.tree.root_node();
        if root.has_error() || !self.recovered_dots.is_empty() || self.template.is_some() {
            return None;
        }
        let (start, _, end) = self.last_edit?;
        let method = Self::enclosing_method(root, start, end)?;
        let edited = self.edited.as_ref()?;
        let previous = edited
            .root_node()
            .named_descendant_for_byte_range(method.start_byte(), method.end_byte())?;
        if previous.kind() != "method_def"
            || previous.byte_range() != method.byte_range()
            || edited
                .changed_ranges(&self.tree)
                .any(|r| Self::enclosing_method(root, r.start_byte, r.end_byte) != Some(method))
        {
            return None;
        }
        Some(method)
    }

    // The method whose body strictly contains the range, not its header.
    pub fn enclosing_method(root: Node, from: usize, to: usize) -> Option<Node> {
        let mut node = root.descendant_for_byte_range(from, to.max(from))?;
        loop {
            if node.kind() == "method_def" {
                let body = node.child_by_field_name("body")?;
                return (body.start_byte() <= from && to <= node.end_byte().saturating_sub(3))
                    .then_some(node);
            }
            node = node.parent()?;
        }
    }

    pub fn project_guards(
        parser: &mut Parser,
        original: &str,
        version: i64,
        format: Format,
        hidden: &[std::ops::Range<usize>],
    ) -> Self {
        // Leave line breaks and every byte offset in place. Restore the
        // original text after parsing so UTF-16 columns count the real input.
        let mut bytes = original.as_bytes().to_vec();
        for range in hidden {
            for ch in &mut bytes[range.clone()] {
                if !matches!(ch, b'\r' | b'\n') {
                    *ch = b' ';
                }
            }
        }
        let text = String::from_utf8(bytes).expect("validated guard boundaries");
        let mut selected = Self::parse(parser, text, version, format);
        if !hidden.is_empty() {
            original.clone_into(&mut selected.text);
            selected.hidden = hidden.into();
        }
        selected
    }

    pub fn has_guards(&self) -> bool {
        self.text.contains("{%") && (self.text.contains("if") || self.text.contains("unless"))
    }

    pub fn new(parser: &mut Parser, mut text: String, version: i64) -> Self {
        let source = normalize_cr(&mut text);
        let tree = parser.parse(&text, None).expect("parser configured");
        let mut doc = Self {
            text,
            tree,
            lines: OnceLock::new(),
            original: None,
            hidden: Box::default(),
            recovered_dots: Vec::new(),
            pending_dot: None,
            edit_start: None,
            last_edit: None,
            edited: None,
            template: None,
            version,
        };
        doc.recover(parser);
        if let Some(source) = source {
            doc.text = source;
        }
        doc
    }

    pub fn parse(parser: &mut Parser, text: String, version: i64, format: Format) -> Self {
        match format {
            Format::Crystal => Self::new(parser, text, version),
            Format::Ecr => Self::new_ecr(parser, text, version),
            Format::Jbuilder => {
                let template = Template::jbuilder(&text);
                let mut doc = Self::new(parser, text, version);
                doc.template = Some(template);
                doc
            }
        }
    }

    pub fn format(&self) -> Format {
        self.template
            .as_ref()
            .map_or(Format::Crystal, Template::format)
    }

    /// Crystal sits between ECR tags. A Jbuilder template has none.
    pub fn has_markup(&self) -> bool {
        self.format() == Format::Ecr
    }

    pub fn new_ecr(parser: &mut Parser, text: String, version: i64) -> Self {
        let template = Template::new(&text);
        let mut doc = Self::new(parser, template.crystal(&text), version);
        doc.text = text;
        doc.template = Some(template);
        doc
    }

    pub fn code_end(&self, byte: usize) -> Option<usize> {
        match &self.template {
            Some(template) => template.end_at(byte),
            None => Some(self.text.len()),
        }
    }

    pub fn in_code(&self, byte: usize) -> bool {
        let Some(template) = &self.template else {
            return true;
        };
        template.end_at(byte).is_some()
            && self
                .tree
                .root_node()
                .named_descendant_for_byte_range(byte, byte)
                .is_none_or(|node| node.kind() != "comment")
    }

    pub fn change(&mut self, parser: &mut Parser, text: String, version: i64) {
        if version <= self.version {
            return;
        }
        self.version = version;
        self.last_edit = None;
        self.edited = None;
        if text == self.text {
            return;
        }

        self.pending_dot = None;
        self.hidden = Box::default();
        self.lines.take();
        if let Some(template) = &self.template {
            // A delimiter edit can change the meaning of the rest of the file.
            // Diff the two Crystal projections and retain only the original text.
            let next = template.update(&text);
            let crystal = next.crystal(&text);
            self.text = template.crystal(&self.text);
            if self.text != crystal {
                self.replace(parser, crystal);
            }
            self.template = Some(next);
            self.text = text;
        } else {
            self.replace(parser, text);
        }
    }

    fn replace(&mut self, parser: &mut Parser, mut text: String) {
        normalize_cr(&mut self.text);
        let source = normalize_cr(&mut text);

        // Full LSP synchronization, one minimal UTF-8 edit for tree-sitter.
        let old = &self.text;
        let mut start = old
            .bytes()
            .zip(text.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(start) || !text.is_char_boundary(start) {
            start -= 1;
        }
        let suffix: usize = old[start..]
            .chars()
            .rev()
            .zip(text[start..].chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        let old_end = old.len() - suffix;
        let new_end = text.len() - suffix;
        // Prioritize the first token of a paste, even after a newline or
        // indentation. The parser still needs the exact changed range.
        self.edit_start = Some(new_end - text[start..new_end].trim_start().len());
        // Inserting a dot or deleting its name before a pre-existing
        // newline can silently absorb the next statement as the method.
        let edited_dot = text[..new_end].ends_with('.')
            && !text[start..new_end].contains('\n')
            && !old[start..old_end].contains('\n');
        let swapped = self
            .original
            .take()
            .map(|original| self.tree = original)
            .is_some();
        self.last_edit = Some((start, old_end, new_end));
        self.tree.edit(&InputEdit {
            start_byte: start,
            old_end_byte: old_end,
            new_end_byte: new_end,
            start_position: point(old, start),
            old_end_position: point(old, old_end),
            new_end_position: point(&text, new_end),
        });
        self.edited = (!swapped).then(|| self.tree.clone());
        self.tree = parser
            .parse(&text, Some(&self.tree))
            .expect("parser configured");
        // Tree-sitter can recover from an error differently when it reuses
        // the old tree, so a broken buffer would depend on its edit history.
        // Parse it from scratch, as a fresh server would.
        if self.tree.root_node().has_error() {
            self.edited = None;
            self.tree = parser.parse(&text, None).expect("parser configured");
        }
        self.text = text;
        self.recover(parser);
        if edited_dot {
            self.pending_dot = self.condition_dot(new_end);
        }
        if let Some(source) = source {
            self.text = source;
        }
    }

    pub fn macro_context(&self, node: Node) -> bool {
        for n in ancestors(node) {
            match n.kind() {
                "macro_expression" | "macro_statement" | "macro_for" | "macro_if"
                | "macro_elsif" | "macro_unless" => return true,
                "macro_content" | "comment" | "method_def" => return false,
                // An unfinished interpolation can leave its delimiters and
                // the enclosing macro's parameters directly under ERROR.
                "ERROR" => {
                    if let Some(delimiter) = n
                        .children(&mut n.walk())
                        .take_while(|t| t.start_byte() <= node.start_byte())
                        .filter(|t| matches!(t.kind(), "{{" | "{%" | "}}" | "%}"))
                        .last()
                    {
                        return matches!(delimiter.kind(), "{{" | "{%");
                    }
                }
                "macro_def" => {
                    return n
                        .child_by_field_name("params")
                        .is_some_and(|p| p.byte_range().contains(&node.start_byte()));
                }
                _ => {}
            }
        }
        false
    }

    // A trailing dot can consume the next control keyword as a method,
    // leaving an "end" parsed as a bare identifier and later methods in
    // the wrong scope. Reuse unaffected subtrees and preserve byte offsets.
    fn recover(&mut self, parser: &mut Parser) {
        self.recovered_dots.clear();
        let root = self.tree.root_node();
        // A swallowed else is syntactically valid even though it changes
        // the branches. Check line-ending dots in clean trees as well.
        let stray_end = |node: Node, text: &str| {
            node.kind() == "identifier" && &text[node.byte_range()] == "end"
        };
        let unbalanced = root
            .named_child(root.named_child_count().saturating_sub(1))
            .is_some_and(|last| stray_end(last, &self.text));
        if !root.has_error()
            && !self.text.contains(".\n")
            && !self.text.contains(".\r")
            && !unbalanced
        {
            return;
        }
        let mut enclosure = None;
        let mut partial = None;
        let mut repaired = None;
        for (start, _) in self.text.match_indices('.') {
            let tail = &self.text[start + 1..];
            let name = tail.trim_start();
            let close = name.starts_with("}}") || name.starts_with("%}");
            let newline = tail[..tail.len() - name.len()].contains('\n');
            // A leading dot in a case condition is part of the identifier.
            // Erasing it would erase the entire condition. Insert a name
            // instead, and validate that it really is a shorthand call below.
            let token = if enclosure.is_none()
                && (newline
                    || root.has_error()
                        && (name.starts_with([';', ',', '}', '#'])
                            || tail.trim_start_matches(word).trim().is_empty()))
            {
                root.descendant_for_byte_range(start, start + 1)
            } else {
                None
            };
            // A sentence-ending period cannot swallow the next keyword.
            if token.is_some_and(|t| t.kind() == "comment") {
                continue;
            }
            if let Some(token) = token
                && token.start_byte() == start
                && (token.kind() == "identifier"
                    || token.kind() == "."
                        && token
                            .prev_sibling()
                            .is_none_or(|prev| matches!(prev.kind(), "when" | "in" | "," | "{")))
                && !in_text(token)
            {
                let rest = tail.trim_start_matches(word);
                if rest.trim().is_empty() {
                    let suffix = if rest == tail { "x; end" } else { "; end" };
                    enclosure = Some((start, self.text.len() - rest.len(), suffix));
                } else if (root.has_error() && (newline || name.starts_with([';', ',', '}', '#'])))
                    || (newline
                        && matches!(
                            self.source(token).trim_start_matches('.').trim(),
                            "when" | "in" | "else" | "end"
                        ))
                {
                    enclosure = Some((start, start + 1, "x"));
                }
            }
            if !close && !newline {
                // Prefer a bare dot over a partially typed name.
                if root.has_error() && partial.is_none() && enclosure.is_none() {
                    partial = self.partial_condition(start);
                }
                continue;
            }
            let Some(dot) = root.named_descendant_for_byte_range(start, start + 1) else {
                continue;
            };
            // Keep the macro tag intact. When the closing delimiter is
            // missing, erasing the dot can instead destroy its receiver.
            if self.macro_context(dot) {
                if !close || in_text(dot) {
                    continue;
                }
            } else {
                if close {
                    continue;
                }
                // A truncated call may also lose the opening of a block
                // or a closing delimiter, swallowing a whole class. Try
                // at most one repair and only accept a clean full parse.
                if enclosure.is_none()
                    && (root.has_error() || unbalanced)
                    && matches!(dot.kind(), "call" | "assign_call" | "ERROR")
                    && !in_text(dot)
                {
                    let line = self.text[..start].rsplit('\n').next().unwrap();
                    let indent = |s: &str| s.len() - s.trim_start().len();
                    let suffix = if unbalanced
                        && indent(tail.trim_start_matches(['\r', '\n'])) > indent(line)
                    {
                        Some("x do")
                    } else if let Some(keyword) = condition_keyword(dot) {
                        Some(if keyword.kind() == "case" {
                            "x end"
                        } else {
                            "x; end"
                        })
                    } else {
                        line.bytes().rev().find_map(|byte| match byte {
                            b'(' => Some("x)"),
                            b'[' => Some("x]"),
                            _ => None,
                        })
                    };
                    enclosure = suffix.map(|s| (start, start + 1, s));
                }
                let at = self.text.len() - name.len();
                let Some(id) = root.named_descendant_for_byte_range(at, at + 1) else {
                    continue;
                };
                if id.kind() != "identifier"
                    || !matches!(
                        self.source(id),
                        "if" | "elsif"
                            | "unless"
                            | "while"
                            | "until"
                            | "case"
                            | "when"
                            | "begin"
                            | "rescue"
                            | "else"
                            | "ensure"
                            | "end"
                            | "def"
                            | "return"
                            | "yield"
                            | "break"
                            | "next"
                    )
                    || !id
                        .parent()
                        .is_some_and(|call| call.child_by_field_name("method") == Some(id))
                {
                    continue;
                }
            }
            let (text, tree) =
                repaired.get_or_insert_with(|| (self.text.clone(), self.tree.clone()));
            self.recovered_dots.push(start);
            text.replace_range(start..start + 1, " ");
            let end = point(text, start + 1);
            tree.edit(&InputEdit {
                start_byte: start,
                old_end_byte: start + 1,
                new_end_byte: start + 1,
                start_position: Point::new(end.row, end.column - 1),
                old_end_position: end,
                new_end_position: end,
            });
        }
        if let Some((dot, at, suffix)) = enclosure.or(partial)
            && (self.recovered_dots.is_empty() || self.recovered_dots == [dot])
            && let Some(tree) = with_suffix(parser, self.text.clone(), dot, at, suffix)
        {
            self.recovered_dots = vec![dot];
            self.original = Some(std::mem::replace(&mut self.tree, tree));
            return;
        }
        if let Some((text, old)) = repaired
            && let Some(tree) = parser.parse(&text, Some(&old))
        {
            self.original = Some(std::mem::replace(&mut self.tree, tree));
        }
    }

    pub fn incomplete_dots(&self) -> impl Iterator<Item = usize> {
        self.recovered_dots.iter().copied().chain(self.pending_dot)
    }

    fn condition_dot(&self, byte: usize) -> Option<usize> {
        let dot = if self.text.get(..byte)?.ends_with('.') {
            byte - 1
        } else {
            self.text.len() - self.text[byte..].trim_start_matches(word).len()
        };
        if self.text.as_bytes().get(dot) != Some(&b'.')
            || !self.text[dot + 1..]
                .trim_start_matches([' ', '\t'])
                .starts_with(['\n', '\r'])
        {
            return None;
        }
        let call = self
            .tree
            .root_node()
            .named_descendant_for_byte_range(dot, dot + 1)?;
        if !matches!(call.kind(), "call" | "assign_call")
            || self.recovered_dots.contains(&dot)
            || self.macro_context(call)
            || in_text(call)
        {
            return None;
        }
        condition_keyword(call)?;
        Some(dot)
    }

    // A dot at the cursor can make the first word of the body parse as
    // the method name of an otherwise valid condition. Only a cursor
    // query may split this call. A real multiline send must stay intact
    // for navigation, diagnostics, and the index.
    pub fn split_condition(&self, byte: usize) -> Option<(Self, usize)> {
        let dot = self.condition_dot(byte)?;
        let mut text = self.projected(0..self.text.len());
        normalize_cr(&mut text);
        // A separator alone leaves a missing identifier. Supply both,
        // then collapse them to the cursor so user offsets stay exact.
        let tree = with_suffix(&mut crate::parser(), text, dot, dot + 1, "x;")?;
        let mut projected = self.clone();
        projected.tree = tree;
        projected.recovered_dots.push(dot);
        Some((projected, dot))
    }

    // Retain the condition's scope when completion is retriggered after
    // typing a prefix. Never pull an indented body out of a real guard.
    fn partial_condition(&self, dot: usize) -> Option<(usize, usize, &'static str)> {
        let rest = self.text[dot + 1..].trim_start_matches(word);
        let at = self.text.len() - rest.len();
        if at == dot + 1 || !rest.trim_start_matches([' ', '\r', '\t']).starts_with('\n') {
            return None;
        }
        let call = self
            .tree
            .root_node()
            .named_descendant_for_byte_range(dot, at)?;
        if call.kind() != "call" || call.end_byte() != at {
            return None;
        }
        let keyword = condition_keyword(call)?;
        let next = rest.trim_start();
        let (_, indent) = rest[..rest.len() - next.len()].rsplit_once('\n')?;
        if next.is_empty()
            || indent.len() > keyword.start_position().column
            || self.macro_context(call)
            || in_text(call)
        {
            return None;
        }
        let suffix = if keyword.kind() == "case" {
            " end"
        } else {
            "; end"
        };
        Some((dot, at, suffix))
    }

    /// Recover parser input for a detached syntax fragment without reviving
    /// inactive branches or template markup from the editor buffer.
    pub fn fragment(&self, node: Node) -> Box<str> {
        self.projected(node.byte_range()).into_boxed_str()
    }

    fn projected(&self, range: std::ops::Range<usize>) -> String {
        let mut bytes = match &self.template {
            Some(template) => template.crystal(&self.text).as_bytes()[range.clone()].to_vec(),
            None => self.text.as_bytes()[range.clone()].to_vec(),
        };
        for hidden in &self.hidden {
            let start = hidden.start.max(range.start);
            let end = hidden.end.min(range.end);
            if start < end {
                for b in &mut bytes[start - range.start..end - range.start] {
                    if !matches!(*b, b'\r' | b'\n') {
                        *b = b' ';
                    }
                }
            }
        }
        String::from_utf8(bytes).expect("projected source")
    }

    pub fn source(&self, node: Node) -> &str {
        &self.text[node.byte_range()]
    }

    pub fn span(&self, node: Node) -> Span {
        if self.template.is_some() {
            // Template separators add newlines only in the parser input.
            return self.byte_span(node.start_byte(), node.end_byte());
        }
        Span {
            start: position(&self.text, node.start_byte(), node.start_position()),
            end: position(&self.text, node.end_byte(), node.end_position()),
        }
    }

    pub fn byte_span(&self, start: usize, end: usize) -> Span {
        let lines = self.line_starts();
        let at = |byte| {
            let line = lines.partition_point(|&n| n <= byte) - 1;
            position(&self.text, byte, Point::new(line, byte - lines[line]))
        };
        Span {
            start: at(start),
            end: at(end),
        }
    }

    // LSP recognizes CRLF, LF and CR. Use the original template boundaries
    // even though projection inserts additional separators in the parser.
    pub fn line_starts(&self) -> &[usize] {
        self.lines.get_or_init(|| {
            std::iter::once(0)
                .chain(self.text.match_indices(['\r', '\n']).filter_map(|(i, ch)| {
                    (ch == "\n" || self.text.as_bytes().get(i + 1) != Some(&b'\n')).then_some(i + 1)
                }))
                .collect()
        })
    }

    pub fn byte_offset(&self, position: Position) -> Option<usize> {
        let line = position.line;
        let mut units = position.character;
        let start = *self.line_starts().get(line)?;
        let mut offset = start;
        for c in self.text[start..].chars() {
            if units == 0 || c == '\n' || c == '\r' {
                break;
            }
            units = units.checked_sub(c.len_utf16())?;
            offset += c.len_utf8();
        }
        (units == 0).then_some(offset)
    }
}

// Insert a temporary method and any missing delimiters. Collapse the
// tokens to zero width so no invented name or shifted range escapes.
fn with_suffix(
    parser: &mut Parser,
    mut text: String,
    dot: usize,
    at: usize,
    suffix: &str,
) -> Option<Tree> {
    text.insert_str(at, suffix);
    let mut tree = parser.parse(&text, None)?;
    let root = tree.root_node();
    if root.has_error()
        || root
            .named_children(&mut root.walk())
            .any(|n| n.kind() == "identifier" && &text[n.byte_range()] == "end")
    {
        return None;
    }
    let node = root.named_descendant_for_byte_range(dot, at)?;
    if node.kind() != "call"
        && node
            .parent()
            .is_none_or(|p| p.kind() != "implicit_object_call")
    {
        return None;
    }
    let pos = point(&text, at);
    tree.edit(&InputEdit {
        start_byte: at,
        old_end_byte: at + suffix.len(),
        new_end_byte: at,
        start_position: pos,
        old_end_position: Point::new(pos.row, pos.column + suffix.len()),
        new_end_position: pos,
    });
    Some(tree)
}

// In an unfinished condition the parser can read the next assignment
// as a setter and use the enclosing method's end to close the condition.
// Even under ERROR the keyword survives as the condition's previous token.
fn condition_keyword(dot: Node) -> Option<Node> {
    for expr in ancestors(dot) {
        if matches!(expr.kind(), "expressions" | "then" | "block" | "method_def") {
            break;
        }
        let parent = expr.parent()?;
        if parent.is_error() || parent.child_by_field_name("cond") == Some(expr) {
            if matches!(parent.kind(), "modifier_if" | "modifier_unless") {
                return None;
            }
            return expr.prev_sibling().filter(|n| {
                matches!(
                    n.kind(),
                    "if" | "unless" | "elsif" | "while" | "until" | "when" | "case"
                )
            });
        }
    }
    None
}

// Tree-sitter counts only LF. Project lone CR as LF without changing any
// byte offsets, then restore the original source after parsing and recovery.
// Ordinary LF and CRLF buffers need no extra copy.
fn normalize_cr(text: &mut String) -> Option<String> {
    let mut projected = None;
    for (i, _) in text.match_indices('\r') {
        if text.as_bytes().get(i + 1) != Some(&b'\n') {
            projected.get_or_insert_with(|| text.as_bytes().to_vec())[i] = b'\n';
        }
    }
    let projection = String::from_utf8(projected?).expect("line endings are ASCII");
    Some(std::mem::replace(text, projection))
}

// A comment on the first member can sit outside its body node. Read the
// adjacent source lines so the same rule works for first and later members.
fn comment(doc: &Document, mut node: Node) -> Option<String> {
    while let Some(annotation) = node.prev_named_sibling().filter(|n| {
        n.kind() == "annotation" && n.end_position().row + 1 >= node.start_position().row
    }) {
        node = annotation;
    }
    let (before, prefix) = doc.text[..node.start_byte()].rsplit_once('\n')?;
    if !prefix.trim().is_empty() {
        return None;
    }
    let mut comments = Vec::new();
    for line in before.split('\n').rev() {
        let Some(content) = line.trim().strip_prefix('#') else {
            break;
        };
        comments.push(content.strip_prefix(' ').unwrap_or(content));
    }
    comments.reverse();
    let text = comments.join("\n");
    (!text.trim().is_empty()).then_some(text)
}

// A hidden declaration has no display documentation, but the directive
// must survive indexing so completion can distinguish it from a missing doc.
pub fn doc_comment(doc: &Document, node: Node) -> (Option<String>, bool) {
    match comment(doc, node) {
        Some(text) if text.trim_start().starts_with(":nodoc:") => (None, true),
        text => (text, false),
    }
}

pub fn documentation(doc: &Document, node: Node) -> Option<String> {
    doc_comment(doc, node).0
}

// Crystal reports one-based character coordinates and an inclusive end.
// Site fragments begin mid-line, so shift only the first line's column.
pub fn crystal_position(doc: &Document, at: usize, point: Point) -> (usize, usize) {
    (point.row, doc.text[at - point.column..at].chars().count())
}

fn point(text: &str, byte: usize) -> Point {
    let before = &text[..byte];
    Point::new(
        before.bytes().filter(|&b| b == b'\n').count(),
        byte - before.rfind('\n').map_or(0, |i| i + 1),
    )
}

fn position(text: &str, byte: usize, point: Point) -> Position {
    // The cursor between CR and LF shares the preceding line's end.
    let prefix = &text[byte - point.column..byte];
    Position {
        line: point.row,
        character: prefix.trim_end_matches('\r').encode_utf16().count(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_continuation_after_a_heredoc_parses_as_it_would_from_scratch() {
        for text in [
            "def a\n  x = <<-SQL\n    S\n    SQL\n\n  x\nend\n",
            "x = foo(<<-SQL, <<-SQL)\n  S\n  SQL\n  S\n  SQL\n\nx\n",
            "x = <<-A\n#{<<-B}\nA\nB\nA\n\nx\n",
        ] {
            check_continuation(text);
        }
    }

    fn check_continuation(text: &str) {
        let at = text.rfind("\n\n").unwrap() + 1;
        let mut parser = crate::parser();
        for insert in [".abs", "  .abs", ": X", "# note"] {
            let edited = format!("{}{insert}{}", &text[..at], &text[at..]);
            let mut doc = Document::new(&mut parser, text.into(), 1);
            doc.change(&mut parser, edited.clone(), 2);
            let fresh = Document::new(&mut parser, edited.clone(), 1);
            assert_eq!(
                doc.tree.root_node().to_sexp(),
                fresh.tree.root_node().to_sexp(),
                "{insert}"
            );
            // Deleting it again too.
            doc.change(&mut parser, text.into(), 3);
            let back = Document::new(&mut parser, text.into(), 1);
            assert_eq!(
                doc.tree.root_node().to_sexp(),
                back.tree.root_node().to_sexp(),
                "{insert}"
            );
        }
    }

    #[test]
    fn a_broken_buffer_parses_as_it_would_from_scratch() {
        let text = "def select(id)\n  request = <<-SQL\n    SELECT 1\n    SQL\n\n  request\nend\n";
        let at = text.find("    SQL\n").unwrap() + 4;
        let edited = format!("{}x{}", &text[..at], &text[at..]);
        let mut parser = crate::parser();
        let mut doc = Document::new(&mut parser, text.into(), 1);
        doc.change(&mut parser, edited.clone(), 2);
        let fresh = Document::new(&mut parser, edited, 1);
        assert!(doc.tree.root_node().has_error());
        assert_eq!(
            doc.tree.root_node().to_sexp(),
            fresh.tree.root_node().to_sexp()
        );
    }

    use super::*;

    #[test]
    fn comment_periods_are_ignored_while_a_real_trailing_dot_recovers() {
        let mut parser = crate::parser();
        let source = "# A sentence.\nif ok\n  # Another.\n  item.\nelse\n  other\nend\n";
        let mut doc = Document::new(&mut parser, source.into(), 1);
        assert_eq!(doc.recovered_dots, [source.rfind('.').unwrap()]);
        assert!(!doc.tree.root_node().has_error());
        doc.change(&mut parser, source.replace("item.", "item.value"), 2);
        assert!(doc.recovered_dots.is_empty());
        assert!(!doc.tree.root_node().has_error());
    }

    #[test]
    fn edits_match_fresh_parses() {
        let mut parser = crate::parser();
        let mut doc = Document::new(&mut parser, "x = \"🤔\"\r\n".into(), 1);
        for (i, s) in [
            "x = \"🤗\"\r\nx.",
            "x = \"🤗\"\nx.size",
            "def x\n  1\nend\n",
            "",
        ]
        .iter()
        .enumerate()
        {
            doc.change(&mut parser, s.to_string(), 2 + i as i64);
            let fresh = parser.parse(s, None).unwrap();
            assert_eq!(doc.tree.root_node().to_sexp(), fresh.root_node().to_sexp());
        }
    }
    #[test]
    fn mixed_newlines_use_the_same_positions_after_reparse() {
        let mut parser = crate::parser();
        let mut doc = Document::new(&mut parser, String::new(), 0);
        for (i, text) in [
            "# ignored\rval = 1\r\n\"🍂\"; val\n",
            "# ignored\r\nval = 1\r\n\"🌈\"; val\r",
            "# ignored\nval = 1\r\"🌈\"; val\r\n",
        ]
        .into_iter()
        .enumerate()
        {
            doc.change(&mut parser, text.to_owned(), 1 + i as i64);
            assert_eq!(doc.text, text);
            let root = doc.tree.root_node();
            assert!(!root.has_error(), "{}", root.to_sexp());
            let id = root.named_child(3).unwrap();
            assert_eq!(doc.source(id), "val");
            assert_eq!(
                doc.span(id).start,
                Position {
                    line: 2,
                    character: 6
                }
            );
            for at in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
                let pos = doc.byte_span(at, at).start;
                let middle = text[..at].ends_with('\r') && text[at..].starts_with('\n');
                assert_eq!(doc.byte_offset(pos), Some(at - usize::from(middle)));
            }
        }
    }

    #[test]
    fn positions_are_utf16() {
        let mut parser = crate::parser();
        let doc = Document::new(&mut parser, "a\r\n\"🤗\"; Foo".into(), 1);
        let start = Position {
            line: 1,
            character: 6,
        };
        assert_eq!(doc.byte_offset(start), Some(doc.text.find("Foo").unwrap()));
        assert_eq!(
            doc.byte_offset(Position {
                line: 1,
                character: 2
            }),
            None
        );
        assert_eq!(doc.span(doc.tree.root_node()).end.character, 9);
    }

    #[test]
    fn ecr_parses_one_scope_across_tags_and_ignores_markup_and_comments() {
        let text = "<% def render(items) %><p><% items.each do |item| %> \
            <%# fake.name %> <%= item.name %></p><% end %><% end %>";
        let doc = Document::new_ecr(&mut crate::parser(), text.into(), 1);
        let root = doc.tree.root_node();
        assert!(!root.has_error(), "{}", root.to_sexp());
        assert_eq!(root.named_child_count(), 1);
        assert_eq!(root.named_child(0).unwrap().kind(), "method_def");
        let at = text.find("item.name").unwrap();
        let call = root
            .named_descendant_for_byte_range(at, at + "item.name".len())
            .unwrap();
        assert_eq!(call.kind(), "call");
        assert_eq!(doc.source(call), "item.name");
        assert!(std::iter::successors(Some(call), |n| n.parent()).any(|n| n.kind() == "block"));
        for s in ["<p>", "fake.name", "</p>"] {
            assert!(!doc.in_code(text.find(s).unwrap()));
        }
    }

    #[test]
    fn ecr_positions_use_original_utf16_columns_even_after_inline_comments() {
        let text = "💎<% n = 1 # local %>🤔<%= n.succ %>\r\n<% # comment %><%= n.abs %>";
        let doc = Document::new_ecr(&mut crate::parser(), text.into(), 1);
        assert_eq!(doc.text, text);
        for needle in ["local", "comment"] {
            assert!(!doc.in_code(text.find(needle).unwrap()));
        }
        for (line, word) in [(0, "succ"), (1, "abs")] {
            let at = text.find(word).unwrap();
            let character = text[..at]
                .rsplit('\n')
                .next()
                .unwrap()
                .encode_utf16()
                .count();
            let node = doc
                .tree
                .root_node()
                .named_descendant_for_byte_range(at, at + word.len())
                .unwrap();
            assert_eq!(node.kind(), "identifier");
            assert_eq!(doc.source(node), word);
            assert!(doc.in_code(at));
            assert_eq!(
                doc.span(node),
                Span {
                    start: Position { line, character },
                    end: Position {
                        line,
                        character: character + word.len()
                    }
                }
            );
            assert_eq!(doc.byte_offset(doc.span(node).start), Some(at));
        }
    }

    #[test]
    fn ecr_edits_and_undo_match_fresh_parses_after_delimiter_changes() {
        let mut parser = crate::parser();
        let mut doc = Document::new_ecr(&mut parser, String::new(), 0);
        for (i, text) in [
            "abc <%= foo.",
            "abc <%= foo.%>",
            "abc <%= foo.name %>",
            "abc <%%= foo.name %>",
            "abc <%# foo.name %>",
            "abc <%= foo.name %>",
            "💎<%= foo.name %>",
            "💎<% if foo %> <%= foo. %> <% end %>",
            "💎<% if foo %> <%= foo.name %> <% end %>",
            "💎<% if foo %> <%= foo. %> <% end %>",
            "<% %>",
            "",
        ]
        .into_iter()
        .enumerate()
        {
            doc.change(&mut parser, text.into(), i as i64 + 1);
            let fresh = Document::new_ecr(&mut parser, text.into(), 1);
            assert_eq!(doc.text, text);
            assert_eq!(
                doc.tree.root_node().to_sexp(),
                fresh.tree.root_node().to_sexp(),
                "{text}"
            );
            for at in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
                assert_eq!(doc.in_code(at), fresh.in_code(at), "{text} @ {at}");
            }
        }
    }
}
