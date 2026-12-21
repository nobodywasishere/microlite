# Third-party notices for Microlite

## Crystal standard library

This package includes all unmodified `.cr` files from the [Crystal 1.22.3 source directory](https://github.com/crystal-lang/crystal/tree/1.22.3/src). Copyright 2012–2026 Manas Technology Solutions. The Apache License 2.0 with Swift exception applies except as specified in the [original notices](stdlib/NOTICE.md). The [license](stdlib/LICENSE) and [list of bundled files](stdlib/index.txt) accompany the sources.

## Crystal macro interpreter

Microlite adapts behavior from the [Crystal macro interpreter and methods](https://github.com/crystal-lang/crystal/tree/1.22.3/src/compiler/crystal/macros) to Rust. The implementation uses tree-sitter nodes and Microlite’s declaration index, limits evaluation and omits access to the host. The [Crystal license](stdlib/LICENSE) and [notices](stdlib/NOTICE.md) accompany the package.

## Crystal grammar and scanner

Microlite uses the grammar and scanner from [tree-sitter-crystal](https://github.com/crystal-lang-tools/tree-sitter-crystal/tree/a780745bb662af96b40bf5413070c444167209fe), MIT, Copyright (c) 2021 Gabriel Holodak.

Some grammar and scanner changes are adapted from Tristan Yang's fork, [TunkShif/tree-sitter-crystal](https://github.com/TunkShif/tree-sitter-crystal), under the same license.

The scanner includes [src/unicode.c](https://github.com/crystal-lang-tools/tree-sitter-crystal/blob/a780745bb662af96b40bf5413070c444167209fe/src/unicode.c). Its UTF-8 and UTF-32 conversion routines are adaptations of [Stack Overflow answer 70760522](https://stackoverflow.com/a/70760522/910109) and [Code Review question 197548 and its replies](https://codereview.stackexchange.com/q/197548) by their respective contributors. The grammar authors changed function signatures and variable names. These adapted routines remain licensed under [Creative Commons Attribution-ShareAlike 4.0 International](https://creativecommons.org/licenses/by-sa/4.0/).

## Crystal TextMate grammar

The TextMate grammars come from the Crystal extension for VS Code (0.10.0-alpha15): [syntaxes/crystal.json](https://github.com/crystal-lang-tools/vscode-crystal-lang/blob/a1c667147fdb818181df34f0ecaf6e5a716f2a2b/syntaxes/crystal.json), [ecr.json](https://github.com/crystal-lang-tools/vscode-crystal-lang/blob/a1c667147fdb818181df34f0ecaf6e5a716f2a2b/syntaxes/ecr.json), [slang.json](https://github.com/crystal-lang-tools/vscode-crystal-lang/blob/a1c667147fdb818181df34f0ecaf6e5a716f2a2b/syntaxes/slang.json) and [codeblock.json](https://github.com/crystal-lang-tools/vscode-crystal-lang/blob/a1c667147fdb818181df34f0ecaf6e5a716f2a2b/syntaxes/codeblock.json). Microlite modified `crystal.tmLanguage.json`, `ecr.tmLanguage.json` and `slang.tmLanguage.json`. `markdown.tmLanguage.json` is an unmodified copy of `codeblock.json`. [MIT](https://github.com/crystal-lang-tools/vscode-crystal-lang/blob/a1c667147fdb818181df34f0ecaf6e5a716f2a2b/LICENSE), Copyright (c) 2018 Faustino Aguilar.

The Crystal grammar is based on [VS Code’s Ruby grammar](https://github.com/microsoft/vscode/blob/3f1f36333d3453f67a36b6bfb1206e9159e9c4f0/extensions/ruby/syntaxes/ruby.tmLanguage.json). [MIT](https://github.com/microsoft/vscode/blob/3f1f36333d3453f67a36b6bfb1206e9159e9c4f0/LICENSE.txt), Copyright (c) 2015 - present Microsoft Corporation. All rights reserved.

VS Code converted that grammar from [Ruby.plist](https://github.com/textmate/ruby.tmbundle/blob/8d525dd4a0b77ae041593ff26dc883a694c648c5/Syntaxes/Ruby.plist). The [TextMate Ruby bundle license](https://github.com/textmate/ruby.tmbundle/blob/8d525dd4a0b77ae041593ff26dc883a694c648c5/README.mdown#license) applies to the original grammar.

```
If not otherwise specified (see below), files in this repository fall under the following license:

    Permission to copy, use, modify, sell and distribute this
    software is granted. This software is provided "as is" without
    express or implied warranty, and with no claim as to its
    suitability for any purpose.

An exception is made for files in readable text which contain their own license information, or files where an accompanying file exists (in the same directory) with a “-license” suffix added to the base-name name of the original file, and an extension of txt, html, or similar. For example “tidy” is accompanied by “tidy-license.txt”.
```

## MIT licenses

The MIT text below applies to the MIT-licensed grammars above and the following dependencies. For components offering a choice, this distribution uses their MIT terms.

- [crabsat 0.1.3](https://github.com/0xtaruhi/crabsat/tree/v0.1.3) — Copyright (c) 2026 zyzhang
- [Kissat](https://github.com/arminbiere/kissat), whose design CrabSAT follows — Copyright (c) 2021-2025 Armin Biere, 2025-2025 Mathias Fleury and 2025-2025 Florian Pollitt, University of Freiburg, Germany. Copyright (c) 2019-2021 Armin Biere, Johannes Kepler University Linz, Austria
- percent-encoding 2.3.2 — Copyright (c) 2013–2025 The rust-url developers
- tree-sitter 0.23.2 — Copyright (c) 2018-2024 Max Brunsfeld
- tree-sitter-language 0.1.7 — Copyright (c) 2018 Max Brunsfeld
- aho-corasick 1.1.5 and memchr 2.8.3 — Copyright (c) 2015 Andrew Gallant
- regex 1.13.1, regex-automata 0.4.18 and regex-syntax 0.8.11 — Copyright (c) 2014 The Rust Project Developers
- [semver 1.0.28](https://github.com/dtolnay/semver/tree/1.0.28) — David Tolnay
- postcard 1.2.0 — Copyright (c) 2019 Anthony James Munns
- cobs 0.3.0 — Copyright (c) 2015 The cobs.rs Developers
- serde 1.0.228, serde_derive 1.0.228, thiserror 2.0.21, thiserror-impl 2.0.21, proc-macro2 1.0.107, quote 1.0.47, syn 2.0.117, syn 3.0.9 and unicode-ident 1.0.27 — their respective contributors
- serde_json 1.0.154, serde_core 1.0.228, itoa 1.0.18 and zmij 1.0.23 — their respective contributors
- Rust standard library — Copyright the Rust Project contributors. See [Rust library sources](https://github.com/rust-lang/rust/tree/1.93.1/library) and COPYRIGHT-library.html in the Rust 1.93.1 documentation.
- musl portions of [wasi-libc](https://github.com/WebAssembly/wasi-libc) — Copyright © 2005–2020 Rich Felker, et al. See the [wasi-libc license notices](https://github.com/WebAssembly/wasi-libc/blob/main/LICENSE).

```
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Tree-sitter ICU headers and regex-syntax Unicode tables

```
COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2019 Unicode, Inc. All rights reserved. (ICU headers)
Copyright © 1991-2018 Unicode, Inc. All rights reserved. (regex-syntax)
Distributed under the Terms of Use in https://www.unicode.org/copyright.html.

Permission is hereby granted, free of charge, to any person obtaining
a copy of the Unicode data files and any associated documentation
(the "Data Files") or Unicode software and any associated documentation
(the "Software") to deal in the Data Files or Software
without restriction, including without limitation the rights to use,
copy, modify, merge, publish, distribute, and/or sell copies of
the Data Files or Software, and to permit persons to whom the Data Files
or Software are furnished to do so, provided that either
(a) this copyright and permission notice appear with all copies
of the Data Files or Software, or
(b) this copyright and permission notice appear in associated
Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT OF THIRD PARTY RIGHTS.
IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS
NOTICE BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL
DAMAGES, OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE,
DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER
TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR
PERFORMANCE OF THE DATA FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder
shall not be used in advertising or otherwise to promote the sale,
use or other dealings in these Data Files or Software without prior
written authorization of the copyright holder.
```

## Rust Unicode data

```
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2024 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```
