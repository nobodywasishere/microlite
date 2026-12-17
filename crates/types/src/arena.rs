//! Structural types owned by one server. Syntax retains source spelling.
//! TyIds are meaningful only in the arena that created them.
use super::{
    Limits,
    parse::{Kind, List, Syntax},
    paths::{Interner, PathId},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct TyId(u32);

#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) enum Ty {
    Path(PathId, Box<[TyId]>),
    Param {
        scope: u32,
        name: PathId,
    },
    SelfType,
    Unknown,
    Nil,
    NoReturn,
    // Nilable and partial are unions containing Nil and Unknown respectively.
    Union(Box<[TyId]>),
    Tuple(Box<[TyId]>),
    NamedTuple(Box<[TyId]>),
    Field {
        name: PathId,
        ty: TyId,
    },
    Proc {
        params: Box<[TyId]>,
        result: Option<TyId>,
    },
    Metaclass(TyId),
    Splat(TyId),
    Number(PathId),
    TypeOf(PathId),
    Member {
        owner: PathId,
        name: PathId,
        args: Box<[TyId]>,
    },
}

impl Interner {
    pub(crate) fn get(&self, id: TyId) -> Option<&Ty> {
        self.nodes().get(id.0)
    }

    fn put(&self, ty: Ty) -> Option<TyId> {
        self.nodes().insert(ty).map(TyId)
    }

    pub(crate) fn union(&self, ids: impl IntoIterator<Item = TyId>) -> Option<TyId> {
        let mut arms = Vec::new();
        let mut bottom = None;
        for id in ids {
            match self.get(id)? {
                Ty::NoReturn => bottom = Some(id),
                // Union nodes are created only here and are already flat.
                Ty::Union(members) => arms.extend_from_slice(members),
                _ => arms.push(id),
            }
        }
        arms.sort_unstable();
        arms.dedup();
        match arms.as_slice() {
            [] => bottom,
            [id] => Some(*id),
            _ => self.put(Ty::Union(arms.into_boxed_slice())),
        }
    }

    pub(crate) fn parse(&self, text: &str) -> Option<TyId> {
        self.lower(&Syntax::parse(text)?, &|_| None)
    }

    // Resolve parameters against the lexical binders of this declaration.
    // Two independent forall T declarations must never bind each other.
    pub(crate) fn lower(
        &self,
        syntax: &Syntax<'_>,
        binder: &dyn Fn(&str) -> Option<u32>,
    ) -> Option<TyId> {
        self.lower_at(syntax, binder, Limits::TYPE_LOWER_DEPTH)
    }

    fn lower_at(
        &self,
        syntax: &Syntax<'_>,
        binder: &dyn Fn(&str) -> Option<u32>,
        depth: usize,
    ) -> Option<TyId> {
        use Kind::*;
        let depth = Limits::descend(depth, "TYPE_LOWER_DEPTH")?;
        let child = |s: &Syntax<'_>| self.lower_at(s, binder, depth);
        let children = |xs: &[Syntax<'_>]| xs.iter().map(child).collect::<Option<Box<[_]>>>();
        let args = |xs: &Option<List<'_>>| children(xs.as_ref().map_or(&[], |x| &x.items));
        let name = |s| self.try_intern(s);
        self.put(match &syntax.kind {
            Path {
                name: path,
                args: None,
            } => match *path {
                "Nil" | "::Nil" => Ty::Nil,
                "NoReturn" | "::NoReturn" => Ty::NoReturn,
                _ => {
                    let name = name(path)?;
                    if !path.contains("::")
                        && let Some(scope) = binder(path)
                    {
                        Ty::Param { scope, name }
                    } else {
                        Ty::Path(name, Box::default())
                    }
                }
            },
            Path {
                name: path,
                args: Some(list),
            } => {
                let ids = children(&list.items)?;
                match path.trim_start_matches("::") {
                    "Union"
                        if !ids
                            .iter()
                            .any(|id| matches!(self.get(*id), Some(Ty::Splat(_)))) =>
                    {
                        return self.union(ids);
                    }
                    "Tuple" => Ty::Tuple(ids),
                    "NamedTuple"
                        if ids
                            .iter()
                            .all(|id| matches!(self.get(*id), Some(Ty::Field { .. }))) =>
                    {
                        Ty::NamedTuple(ids)
                    }
                    "NamedTuple" => return None,
                    "Proc" => {
                        let mut params = ids.into_vec();
                        let result = Some(params.pop()?);
                        Ty::Proc {
                            params: params.into_boxed_slice(),
                            result,
                        }
                    }
                    _ => Ty::Path(name(path)?, ids),
                }
            }
            SelfTy => Ty::SelfType,
            Unknown => Ty::Unknown,
            Number(n) => Ty::Number(name(n)?),
            TypeOf(expr) => Ty::TypeOf(name(expr)?),
            Member {
                owner,
                name: method,
                args: values,
            } => Ty::Member {
                owner: name(owner)?,
                name: name(method)?,
                args: args(values)?,
            },
            Group(body) => return child(body),
            Partial(body) => return self.union([child(body)?, self.put(Ty::Unknown)?]),
            Nilable(body) => return self.union([child(body)?, self.put(Ty::Nil)?]),
            Union(arms) => return self.union(children(arms)?),
            Splat(inner) => Ty::Splat(child(inner)?),
            Pointer(inner) => Ty::Path(name("Pointer")?, Box::new([child(inner)?])),
            StaticArray { element, size } => Ty::Path(
                name("StaticArray")?,
                Box::new([child(element)?, child(size)?]),
            ),
            Metaclass(inner) => Ty::Metaclass(child(inner)?),
            Tuple(list) => Ty::Tuple(children(&list.items)?),
            NamedTuple(list) => Ty::NamedTuple(children(&list.items)?),
            Field { name: field, ty } => Ty::Field {
                name: name(field)?,
                ty: child(ty)?,
            },
            Proc { params, result, .. } => Ty::Proc {
                params: children(&params.items)?,
                result: match result {
                    Some(t) => Some(child(t)?),
                    None => None,
                },
            },
        })
    }

    pub(crate) fn display(&self, id: TyId, compact: bool) -> Option<String> {
        Limits::rendering(|| self.render(id, compact, Limits::TYPE_RENDER_DEPTH))
    }

    fn render(&self, id: TyId, compact: bool, depth: usize) -> Option<String> {
        use Ty::*;
        let depth = Limits::descend(depth, "TYPE_RENDER_DEPTH")?;
        let path = |id| self.try_resolve(id);
        let child = |id| self.render(id, compact, depth);
        let list = |ids: &[TyId]| {
            Some(
                ids.iter()
                    .copied()
                    .map(child)
                    .collect::<Option<Vec<_>>>()?
                    .join(", "),
            )
        };
        let apply = |name: String, args: &[TyId]| {
            if args.is_empty() {
                Some(name)
            } else {
                Some(format!("{name}({})", list(args)?))
            }
        };
        let atom = |id| {
            let s = child(id)?;
            Some(match self.get(id)? {
                Union(_) | Proc { result: None, .. } => format!("({s})"),
                _ => s,
            })
        };
        Some(match self.get(id)? {
            SelfType => "self".into(),
            Unknown => "_".into(),
            Nil => "Nil".into(),
            NoReturn => "NoReturn".into(),
            Param { name, .. } | Number(name) => path(*name)?.to_owned(),
            TypeOf(expr) => format!("typeof({})", path(*expr)?),
            Path(name, args) => apply(path(*name)?.to_owned(), args)?,
            Member { owner, name, args } => {
                apply(format!("{}.{}", path(*owner)?, path(*name)?), args)?
            }
            Metaclass(inner) => format!("{}.class", atom(*inner)?),
            Splat(inner) => format!("*{}", atom(*inner)?),
            NamedTuple(fields) if fields.is_empty() => "NamedTuple()".into(),
            Tuple(fields) | NamedTuple(fields) => format!("{{{}}}", list(fields)?),
            Field { name, ty } => format!("{}: {}", path(*name)?, child(*ty)?),
            Proc { params, result } => {
                let args = list(params)?;
                match result {
                    Some(ret) if params.is_empty() => format!("Proc({})", child(*ret)?),
                    Some(ret) => format!("Proc({args}, {})", child(*ret)?),
                    None if params.is_empty() => "->".into(),
                    None if params.len() == 1 => format!("{args} ->"),
                    None => format!("({args}) ->"),
                }
            }
            Union(arms) => self.render_union(arms, compact, depth)?,
        })
    }

    // IDs sort numerically for interning. Display uses lexical order,
    // independent of file load order, with Nil then _ at the end.
    fn render_union(&self, arms: &[TyId], compact: bool, depth: usize) -> Option<String> {
        let (mut nil, mut unknown) = (false, false);
        let mut known = Vec::new();
        for &id in arms {
            match self.get(id)? {
                Ty::Nil => nil = true,
                Ty::Unknown => unknown = true,
                _ => known.push(id),
            }
        }
        // Compacting a nested partial type must not reorder outer alternatives.
        let mut names = Vec::with_capacity(known.len());
        let reorder = compact && known.len() > 1;
        let mut labels = known
            .into_iter()
            .map(|id| Some((self.render(id, compact && !reorder, depth)?, id)))
            .collect::<Option<Vec<_>>>()?;
        labels.sort_unstable();
        for (mut label, id) in labels {
            if reorder && label.contains('_') {
                label = self.render(id, true, depth)?;
            }
            if matches!(self.get(id)?, Ty::Proc { result: None, .. }) {
                label = format!("({label})");
            }
            names.push(label);
        }
        if nil {
            if (!unknown || compact)
                && let [one] = names.as_mut_slice()
            {
                one.push('?');
            } else {
                names.push("Nil".into());
            }
        }
        if unknown && compact {
            return Some(match names.as_slice() {
                [] => "_".into(),
                [one] => format!("~{one}"),
                _ => format!("~({})", names.join(" | ")),
            });
        }
        if unknown {
            names.push("_".into());
        }
        Some(names.join(" | "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_labels_reparse_to_the_same_id_across_the_corpus() {
        let a = Interner::default();
        for row in include_str!("../../../bench/snapshot/types.jsonl").lines() {
            let text = serde_json::from_str::<String>(row).unwrap();
            let id = a.parse(&text).unwrap_or_else(|| panic!("missing {text:?}"));
            for compact in [false, true] {
                let label = a.display(id, compact).unwrap();
                assert_eq!(a.parse(&label), Some(id), "{text:?} -> {label:?}");
            }
        }
    }

    #[test]
    fn unions_are_sets_but_labels_keep_unknown_and_nil_distinct() {
        let paths = Interner::default();
        let a = paths.clone();
        let b = a.parse("B?").unwrap();
        let others = a.parse("A | B | _").unwrap();
        let id = a.union([b, others, b]).unwrap();
        assert_eq!(a.parse("Union(Nil, _, B, A, A?, NoReturn)"), Some(id));
        let Some(Ty::Union(arms)) = a.get(id) else {
            panic!()
        };
        assert_eq!(arms.len(), 4);
        assert!(arms.windows(2).all(|w| w[0] < w[1]));
        assert!(
            arms.iter()
                .all(|&id| !matches!(a.get(id), Some(Ty::Union(_))))
        );
        for (text, full, compact) in [
            ("~(B | A | Nil)", "A | B | Nil | _", "~(A | B | Nil)"),
            ("B? | _", "B | Nil | _", "~B?"),
            ("B? | Nil", "B?", "B?"),
            ("Nil | _", "Nil | _", "~Nil"),
            ("_ | NoReturn", "_", "_"),
            ("NoReturn", "NoReturn", "NoReturn"),
            (
                "Array(Z) | Array(B | _)",
                "Array(B | _) | Array(Z)",
                "Array(~B) | Array(Z)",
            ),
            (
                "{x: B?, y: ~Array(_)}",
                "{x: B?, y: Array(_) | _}",
                "{x: B?, y: ~Array(_)}",
            ),
        ] {
            let id = a.parse(text).unwrap();
            assert_eq!(a.display(id, false).as_deref(), Some(full));
            assert_eq!(a.display(id, true).as_deref(), Some(compact));
        }
    }

    #[test]
    fn sugar_and_constructor_forms_share_nodes_but_packs_remain_symbolic() {
        let a = Interner::default();
        for (source, explicit) in [
            ("T*[N]", "StaticArray(Pointer(T), N)"),
            ("{K, V}", "Tuple(K, V)"),
            ("{k: K, v: V}", "NamedTuple(k: K, v: V)"),
            ("(K, V) -> R", "Proc(K, V, R)"),
            ("K -> (V | Nil)", "Proc(K, V?)"),
            ("~T", "_ | T"),
        ] {
            assert_eq!(Some(a.parse(source).unwrap()), a.parse(explicit));
        }
        assert_ne!(a.parse("X ->"), a.parse("X -> _"));
        let Some(Ty::Path(_, args)) = a.get(a.parse("Union(*T)").unwrap()) else {
            panic!()
        };
        assert!(matches!(a.get(args[0]), Some(Ty::Splat(_))));
    }

    #[test]
    fn parameters_resolve_by_name_and_binder_without_shadowing_qualified_paths() {
        let paths = Interner::default();
        let a = paths.clone();
        let syntax = Syntax::parse("Array({T, ::T, Outer::T, self})").unwrap();
        let scoped = |scope| {
            a.lower(&syntax, &|name| (name == "T").then_some(scope))
                .unwrap()
        };
        let id = scoped(17);
        assert_eq!(id, scoped(17));
        assert_ne!(id, scoped(18));
        assert_ne!(Some(id), a.parse(syntax.text()));
        let Ty::Path(_, args) = a.get(id).unwrap() else {
            panic!()
        };
        let Ty::Tuple(slots) = a.get(args[0]).unwrap() else {
            panic!()
        };
        assert!(
            matches!(a.get(slots[0]), Some(Ty::Param { scope:17, name }) if paths.resolve(*name) == "T")
        );
        assert_eq!(a.parse("::T"), Some(slots[1]));
        assert_eq!(a.parse("Outer::T"), Some(slots[2]));
        assert_eq!(a.parse("self"), Some(slots[3]));
    }

    #[test]
    fn exhausted_arenas_and_invalid_handles_leave_old_readers_intact() {
        let a = super::super::paths::tests::limited(2);
        let first = a.parse("A").unwrap();
        let saved = a.get(first).unwrap();
        let second = a.parse("B").unwrap();
        assert_eq!(a.union([first, second]), None);
        assert_eq!(a.union([first, first]), Some(first));
        assert_eq!(a.parse("C"), None);
        assert_eq!(a.parse("Array("), None);
        assert_eq!(a.parse("A"), Some(first));
        assert!(std::ptr::eq(saved, a.get(first).unwrap()));
        for invalid in [TyId(0), TyId(3), TyId(u32::MAX)] {
            assert_eq!(a.union([first, invalid]), None);
            assert_eq!(a.display(invalid, true), None);
        }
    }
}
