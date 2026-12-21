# Crystal macro API audit

Microlite expands macros in Rust using the current source buffers, the selected entrypoint and the declaration index. An operation can be available even when a particular call has too little information to evaluate. Unknown values leave the expansion unresolved. They do not select an `else` arm.

## Extending coverage

Every new interpreter method or reflection feature needs a fixture checked against the real Crystal compiler. Include the Crystal version or commit, the command, and the expected expansion or error so another contributor can reproduce it. Run the same case through Microlite's public request API and update the inventory below. Keep compiler execution in the fixture workflow, outside live analysis.

[Context::expand](../crates/macros/src/lib.rs) accepts the current document, its invocation node and the kind of expansion. A complete result owns the source and the offsets of body splices, identifiers, file reads, renders and literals. Empty source is a successful expansion. Failure discards those offsets and the partial source together. Requests for files or authorized generators stay with the host so an input arriving later can resolve the call.

The [live index](../crates/macros/src/live.rs) keeps reflection reads and possible declaration effects separate from emitted text. A failed hook can leave a known owner open while another hook emits a usable method. If an effect cannot be bounded, the index marks the wider scope incomplete. Parsed definitions remain reusable across invocations.

### Reproducing a compiler fixture

Crystal 1.22.3 expands [the continued string fixture](../tests/fixtures/macros/continued.cr) into six methods on Example. [The public completion test](../tests/macro_ast_api.rs) uses the same file and checks each method name. Run both from the repository root.

```sh
file=tests/fixtures/macros/continued.cr
crystal tool expand -f json -c "${file}:11:3" "$file"
cargo test --locked --test macro_ast_api parts_of_a_continued_pattern
```

The expanded method names in order are `generated_0_timestamp`, `generated_1_StringLiteral`, `generated_2_source`, `generated_3_message`, `generated_4_data` and `generated_5_exception`.

## What was checked

The baseline is Crystal [f799b0b67](https://github.com/crystal-lang/crystal/tree/f799b0b67/src/compiler/crystal). This audit compares the public declarations in [macros.cr](https://github.com/crystal-lang/crystal/blob/f799b0b67/src/compiler/crystal/macros.cr) with the interpreter branches in [macros/methods.cr](https://github.com/crystal-lang/crystal/blob/f799b0b67/src/compiler/crystal/macros/methods.cr) and the AST hierarchy in `macros/types.cr`.

The inventory below contains **508 receiver and operation pairs across 78 dispatch classes**, including 21 global operations. It counts each method name once per dispatch class. It includes shared string operations for symbols and macro IDs, and shared sequence operations for arrays and tuples. Inherited operations appear under the base class. These counts describe the compiler surface. They do not measure test coverage or guarantee identical behavior for every argument.

- Crystal handles `is_a?` in the visitor. Microlite checks macro AST classes, including intermediate parents. `nil?` appears in the base dispatch table.
- The compiler exposes `NumberLiteral#/` and the string operation `identify` beyond the documented names. Both have interpreter paths in Microlite.
- The API advertises `NamedTupleLiteral#each_with_index`, but Crystal 1.22.3 rejects that call. Microlite follows the interpreter here.
- `sizeof` and `alignof` are special syntax. Microlite computes stable layouts from the target, including scalar types, pointers, references, procs, tuples and fixed arrays when their components are known.

## Implementation and limits

| Area | Implementation | Where evaluation stops |
| --- | --- | --- |
| Template text and expressions | [Rendering](../crates/macros/src/lib.rs) and [evaluation](../crates/macros/src/eval.rs) distinguish macro splices inside quoted source, Crystal runtime interpolation and interpolation evaluated inside a macro expression. | Malformed output and unresolved expressions discard the expansion. |
| Source syntax | [AST projections](../crates/macro-values/src/ast.rs) read source nodes in context, including declarations, foreign bindings, control flow, macro definitions and arguments. | Some nodes such as compiler-created primitives have no source equivalent. Nested or synthetic nodes can lack a filename, coordinates or comments. |
| Literals and collections | [Values](../crates/macro-values/src/lib.rs) preserve literal kinds, keys and type clauses. [Numeric operations](../crates/macro-values/src/numeric.rs) check conversions and arithmetic. Integer ranges support lazy access and short-circuiting. | Unsupported numeric widths, overflow, non-finite results and PCRE extensions such as lookaround can remain unknown. A shuffled array retains its size and membership. Its random order cannot determine generated names. |
| Declarations and types | [Reflection](../crates/macros/src/reflect.rs) follows visible declarations, method bodies when source is available, annotations, members, constants, inheritance and aliases. | Compiler-only specializations, open layouts, implicit fields and generated declarations without source can be incomplete. |
| Compilation conditions | [Target inputs](../crates/target/src/lib.rs) and [compile-time evaluation](../crates/macros/src/compiler.rs) cover compiler constants, user flags, host and target triples and explicitly supplied environment values. [Imports](../crates/world/src/project.rs) follow definite guards and leading `skip_file` directives. | Unspecified build metadata or an unavailable host stays unknown. A later `skip_file` cannot undo declarations already indexed. |
| Files and generators | [File inputs](../crates/analysis/src/engine/inputs.rs) consume the host snapshot. The standard ECR processor is local. Other `run` results require a permitted host generator. | The interpreter never executes `system` or backtick commands or reads the process environment. See [permissions and limits](reference.md#files-used-by-macros). |
| Messages | Debug and printing calls produce no editor output. `warning` returns nil. `raise` stops the expansion. | Compiler messages and side effects are not replayed in live analysis. Build checks can report them. |

Each expansion has a work allowance for evaluated values, iterations and generated source. Independent invocations have independent allowances. A query such as `(1..1000000000).to_a.last` can succeed even though emitting the entire array would exhaust the allowance. A large literal is still parsed when requested. Materializing it, traversing it or rendering it can consume the remaining budget.

[Macro effects](../crates/macros/src/live/effects.rs) track possible changes separately from visible declarations. If a library version is unknown and either arm can reopen `Transport`, Microlite withholds missing-method errors that depend on `Transport`. It can still diagnose `"hello".szie`. Optional imports and hooks can extend that set. An unbounded source splice or missing dependency can still prevent proof of absence across the program.

## Regression coverage

Start with [source and edit tests](../tests/macro_ast_api.rs), [compiler inputs](../tests/compiler_constants.rs), [import order and hooks](../tests/macro_hooks.rs), [diagnostic isolation](../tests/missing_methods.rs) and [native and WASM parity](../extension/test/parity.mjs). Unit tests live alongside the interpreter, AST projections and numeric operations.

## Compiler dispatch inventory

| Receiver or global scope | Operations |
| --- | --- |
| `MacroInterpreter` | backtick command `compare_versions` `debug` `env` `file_exists?` `flag?` `host_flag?` `p` `p!` `parse_type` `pp` `pp!` `print` `puts` `raise` `read_file` `read_file?` `run` `skip_file` `system` `warning` |
| `ASTNode` | `!` `!=` `==` `class_name` `column_number` `doc` `doc_comment` `end_column_number` `end_line_number` `filename` `id` `line_number` `nil?` `raise` `stringify` `symbolize` `warning` |
| `NumberLiteral` | `%` `&` `*` `**` `+` `-` `/` `//` `<` `<<` `<=` `<=>` `>` `>=` `>>` `^` `chr` `kind` `to_number` `zero?` `\|` `~` |
| `CharLiteral` | `ord` |
| `StringLiteral` | `!=` `*` `+` `<` `==` `=~` `>` `[]` `bytesize` `camelcase` `capitalize` `chars` `chomp` `count` `downcase` `empty?` `ends_with?` `gsub` `identify` `includes?` `lines` `match` `scan` `size` `split` `starts_with?` `strip` `titleize` `to_i` `to_utf16` `tr` `underscore` `upcase` |
| `StringInterpolation`, `Expressions` | `expressions` |
| `ArrayLiteral` | `*` `+` `-` `<<` `[]` `[]=` `all?` `any?` `clear` `each` `each_with_index` `empty?` `find` `first` `includes?` `join` `last` `map` `map_with_index` `of` `push` `reduce` `reject` `select` `shuffle` `size` `sort` `sort_by` `splat` `type` `uniq` `unshift` |
| `HashLiteral` | `[]` `[]=` `clear` `double_splat` `each` `empty?` `has_key?` `keys` `map` `of_key` `of_value` `reject` `select` `size` `to_a` `type` `values` |
| `NamedTupleLiteral` | `[]` `[]=` `double_splat` `each` `empty?` `has_key?` `keys` `map` `reject` `select` `size` `to_a` `values` |
| `RangeLiteral` | `begin` `each` `end` `excludes_end?` `map` `to_a` |
| `RegexLiteral` | `options` `source` |
| `Block` | `args` `body` `splat_index` |
| `ProcNotation` | `inputs` `output` `resolve` `resolve?` |
| `ProcLiteral` | `args` `body` `return_type` |
| `ProcPointer` | `args` `global?` `name` `obj` |
| `BinaryOp` | `left` `right` |
| `TypeDeclaration` | `type` `value` `var` |
| `UninitializedVar` | `type` `var` |
| `Union` | `resolve` `resolve?` `types` |
| `Arg` | `annotation` `annotations` `default_value` `internal_name` `name` `restriction` |
| `Def` | `abstract?` `accepts_block?` `annotation` `annotations` `args` `block_arg` `body` `double_splat` `free_vars` `name` `receiver` `return_type` `splat_index` `visibility` |
| `Primitive`, `Include`, `Extend`, `InstanceVar`, `ClassVar`, `Global` | `name` |
| `Macro` | `args` `block_arg` `body` `double_splat` `name` `splat_index` `visibility` |
| `MacroExpression` | `exp` `output?` |
| `MacroIf` | `cond` `else` `is_unless?` `then` |
| `MacroFor` | `body` `exp` `vars` |
| `MacroLiteral` | `value` |
| `MacroVar` | `expressions` `name` |
| `UnaryExpression`, `ControlExpression` | `exp` |
| `Alias`, `TypeDef` | `name` `type` |
| `OffsetOf` | `offset` `type` |
| `Metaclass` | `instance` `resolve` `resolve?` |
| `VisibilityModifier` | `exp` `visibility` |
| `IsA` | `arg` `receiver` |
| `RespondsTo` | `name` `receiver` |
| `Require` | `path` |
| `Asm` | `alignstack?` `can_throw?` `clobbers` `inputs` `intel?` `outputs` `text` `volatile?` |
| `AsmOperand` | `constraint` `exp` |
| `MacroId`, `SymbolLiteral` | `!=` `*` `+` `<` `==` `=~` `>` `[]` `bytesize` `camelcase` `capitalize` `chars` `chomp` `class_name` `count` `downcase` `empty?` `ends_with?` `gsub` `identify` `includes?` `lines` `match` `scan` `size` `split` `starts_with?` `stringify` `strip` `symbolize` `titleize` `to_i` `to_utf16` `tr` `underscore` `upcase` |
| `TypeNode` | `!=` `<` `<=` `==` `>` `>=` `[]` `abstract?` `all_methods` `all_subclasses` `ancestors` `annotation` `annotations` `class` `class?` `class_vars` `constant` `constants` `has_constant?` `has_inner_pointers?` `has_method?` `includers` `instance` `instance_vars` `keys` `methods` `module?` `name` `nilable?` `overrides?` `private?` `public?` `resolve` `resolve?` `size` `struct?` `subclasses` `superclass` `type_vars` `union?` `union_types` `visibility` |
| `Call` | `args` `block` `block_arg` `global?` `name` `named_args` `receiver` |
| `NamedArgument` | `name` `value` |
| `If` | `cond` `else` `then` |
| `Case` | `cond` `else` `exhaustive?` `whens` |
| `Select` | `else` `whens` |
| `When` | `body` `conds` `exhaustive?` |
| `ExceptionHandler` | `body` `else` `ensure` `rescues` |
| `Rescue` | `body` `name` `types` |
| `Yield` | `expressions` `scope` |
| `Assign` | `target` `value` |
| `MultiAssign` | `targets` `values` |
| `ReadInstanceVar` | `name` `obj` |
| `Path` | `global` `global?` `names` `resolve` `resolve?` `types` |
| `While` | `body` `cond` |
| `Cast`, `NilableCast` | `obj` `to` |
| `TypeOf` | `args` |
| `Generic` | `name` `named_args` `resolve` `resolve?` `type_vars` `types` |
| `Annotation` | `[]` `args` `name` `named_args` |
| `ClassDef` | `abstract?` `body` `kind` `name` `splat_index` `struct?` `superclass` `type_vars` |
| `ModuleDef` | `body` `kind` `name` `splat_index` `type_vars` |
| `EnumDef` | `base_type` `body` `kind` `name` |
| `AnnotationDef`, `LibDef` | `body` `kind` `name` |
| `CStructOrUnionDef` | `body` `kind` `name` `union?` |
| `FunDef` | `args` `body` `has_body?` `name` `real_name` `return_type` `variadic?` |
| `ExternalVar` | `name` `real_name` `type` |
| `TupleLiteral` | `*` `+` `-` `<<` `[]` `[]=` `all?` `any?` `each` `each_with_index` `empty?` `find` `first` `includes?` `join` `last` `map` `map_with_index` `push` `reduce` `reject` `select` `shuffle` `size` `sort` `sort_by` `splat` `uniq` `unshift` |
| `MetaVar` | `annotation` `annotations` `default_value` `has_default_value?` `name` `type` |
