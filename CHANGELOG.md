# Changelog

All notable changes to this project are documented in this file. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the
project uses [Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-15

### Added

- Adoctra Desktop bundles Inter, JetBrains Mono and Source Serif 4 for
  offline use. Choose a bundled or system font and adjust size and line
  spacing independently for the source editor and preview.
- Choose a diagram renderer for all documents or for an open project.
  Override the setting for a single tab or switch back to the inherited
  mode. Project and global settings persist in your local profile.
  Rendering is off by default. Sending diagram source to Kroki requires
  explicit permission for the selected server.

### Changed

- More compact headings and lists leave more room for text. The preview
  has equal side margins and keeps heading sizes steady as you resize it.
  These display settings do not change exported documents.

### Installation notes

The Windows installer is unsigned. The macOS app has an ad hoc signature
and the installer is not notarized. See the [desktop guide](https://github.com/avskor/adoctra/blob/v0.1.0/docs/desktop.adoc)
for installation instructions.

## [0.0.10] - 2026-12-15

### Added

- Adoctra Desktop now opens local Antora projects. Browse modules and
  navigation, create pages, edit menus and preview link updates before
  moving pages. Jump from diagnostics to the source and apply quick fixes.
- Select a playbook, switch component versions and follow references across
  components. Try the [sample workspace](https://github.com/avskor/adoctra/tree/v0.0.10/examples/antora-workspace)
  with two API versions. The editor reads local files only. It does not
  fetch remote repositories or switch Git branches.

### Fixed

- Native file dialogs run asynchronously to keep the desktop editor responsive.
  Stale results are ignored when the active document changes.
- Concurrent dictionary installations reuse a verified copy if another
  installer finishes first.

### Installation notes

The Windows installer is unsigned. The macOS app has an ad hoc signature
and the installer is not notarized. See the [desktop guide](https://github.com/avskor/adoctra/blob/v0.0.10/docs/desktop.adoc)
for installation instructions.

## [0.0.9] - 2026-12-15

### Added

- Adoctra Desktop, a native AsciiDoc editor with live preview, an outline,
  project search, Git integration and HTML and DOCX export. Work with
  multi-file books, render math offline and paste tables from spreadsheets.
- Installers for Debian/Ubuntu x64 (`.deb`), Windows x64 (`.exe`) and
  Apple Silicon Macs (`.pkg`). See the [desktop guide](https://github.com/avskor/adoctra/blob/v0.0.9/docs/desktop.adoc)
  for installation and usage.
- Rust libraries and WASM now share `adoctra_core::EditorView` for editor
  data. The new `adoctra-host` crate provides native file and HTTP adapters.
  HTML and DOCX callers can supply a custom math renderer.

### Installation notes

The Windows installer is unsigned. The macOS app has an ad hoc signature
and the installer is not notarized. Windows and macOS may block installation.
Use `SHA256SUMS` to verify the downloaded installers and CLI archives.

## [0.0.8] - 2026-12-06

### Fixed

- `@adoctra/editor-core`: `mountPreview` fills the preview in Firefox on the
  first load. Firefox gives the frame a complete `about:blank` document
  before the `srcdoc` loads; the first HTML went there, was lost when the
  `srcdoc` replaced it, and the preview stayed empty until the text changed.

## [0.0.7] - 2026-12-05

### Fixed

- DOCX: an admonition's label column is as wide as the longest caption of
  the document needs, up to a third of the text width, instead of a fixed
  sixth, so `IMPORTANT` and Russian captions (`ПРИМЕЧАНИЕ`,
  `ПРЕДУПРЕЖДЕНИЕ`) no longer break inside the word; all admonitions of a
  document share the width.

## [0.0.6] - 2026-12-05

### Changed

- The crates and the npm packages link to the project website,
  https://adoctra.org: `homepage` in every `Cargo.toml` and `package.json`
  (the editor packages point to its editor and WASM pages), and the README
  links to it.

## [0.0.5] - 2026-11-22

### Added

- A browser editor in `editor/`: `@adoctra/editor-core` (CodeMirror 6, no
  framework) with highlighting from the parser, a gutter naming each block's
  type, breadcrumbs, diagnostics, folding, an outline, completion and a live
  preview, plus `@adoctra/editor-vue` and `@adoctra/editor-react`.
- Editor authoring aids, each of which can be switched off (`assist`
  option, `setAssist`): a slash menu of elements, a toolbar with a table
  size picker, a block menu on the gutter labels (turn into a note, quote,
  listing; add a title, id, role; move, duplicate, delete), hover help for
  markup and completion of block styles, source languages, document
  attributes and include targets. Labels and help ship in English and
  Russian.
- Editor list levels: Tab and Shift+Tab move a list item a level deeper or
  higher (by the length of its marker), Enter continues the list and leaves
  it on an empty item; toolbar buttons and commands do the same, and the
  gutter shows each item's level.
- The editor's npm packages (`@adoctra/wasm`, `@adoctra/wasm-preview`,
  `@adoctra/editor-core`, `@adoctra/editor-vue`, `@adoctra/editor-react`)
  are released with the crates, under the same version.
- `adoctra-wasm`: `editor_json` and `ResourceWorkspace.editor_json`, a
  compact editor view (tokens, flat block list, outline, anchors,
  diagnostics) in UTF-16 offsets.
- New crate `adoctra-wasm-preview`: the `adoctra-wasm` bindings plus
  `preview_json`, the editor view with the embedded HTML of the same parse.
- `HtmlBackend::with_source_positions` marks each block's first element with
  `data-source-start`/`data-source-end`.
- AST: `Block::meta_span`, the range of the anchor, attribute list and title
  lines above a block; `parse_json` writes it as `meta_span`.

### Changed

- AST: `Block` has the new field `meta_span`; code that builds a `Block`
  with a struct literal must set it (`Block::new` does).

- Parsing is 10–30% faster again: large, rare inline payloads are boxed, so
  ordinary inline nodes are copied as 112 instead of 392 bytes. Output is
  unchanged.
- AST: `AttributePart::OpenXref` and `AttributePart::OpenLink` now hold a
  `Box`, as do the `xref`, `image`, `footnote`, `ui` and `term` fields of
  the corresponding `Inline` variants. Field access is unchanged; code that
  constructs or moves these values needs `Box::new` or `*`.

## [0.0.4] - 2026-11-05

### Changed

- Inline substitutions are faster: replacements jump between their trigger
  characters, and the passthrough pass indexes markers by byte search and
  skips text without them. Quote and passthrough scans skip offsets that
  cannot start a match, and inline passes no longer scan every document
  attribute per paragraph. Parsing a 405 KiB document takes about half the
  time it did in 0.0.3; output is unchanged.

## [0.0.3] - 2026-11-05

### Fixed

- Windows: file names in messages and the `docfile`/`docdir` attributes
  no longer carry the `\\?\` prefix (`\\?\C:\Work\a.adoc`); they are
  written like Asciidoctor's, `C:/Work/a.adoc`.
- DOCX: diagrams are embedded when the output goes to another directory
  (`-o c:\tmp\out.docx`), where their images are written, instead of
  warning "image not found or unreadable".

## [0.0.2] - 2026-11-05

### Fixed

- Windows: absolute paths with a drive letter or backslashes
  (`-o c:\tmp\out.docx`, `-D`, `-B`, includes and images) are resolved
  as absolute paths, like Asciidoctor on Windows, instead of being joined
  to the document's directory (which failed with an invalid file name
  error `@ dir_s_mkdir - …/C:`).

## [0.0.1] - 2026-11-05

First public release. An early version: the processor converts real-world
documents, but the API and output may still change between releases.

### Added

- `adoctra` command-line tool with the options of the `asciidoctor`
  command for document conversion (`-b`, `-d`, `-e`, `-o`, `-D`, `-R`,
  `-B`, `-S`, `-n`, `-a`, `--failure-level`, `-q`, `-v`, `-t`).
- Parser compatible with Asciidoctor 2.0.23: preprocessor directives and
  includes, document header and attributes, sections, all delimited
  blocks, lists, tables, images and media, cross references, footnotes,
  index terms, STEM, table of contents and the full substitution pipeline.
- HTML5 backend with modern semantic markup and the bundled `adoctra.css`
  stylesheet, visually matching Asciidoctor's default output.
- Template-based DOCX backend (`--to docx`, `docx-template` attribute).
- JSON backend with the document tree, attributes and diagnostics.
- Server-side syntax highlighting: a port of Rouge with all 228 lexers
  (`source-highlighter=rouge`).
- Diagram extension: all 58 diagram types of asciidoctor-diagram 3.2.1
  through their tools, Kroki or a PlantUML server (`-r asciidoctor-diagram`).
- Rust extension API: block, block macro, inline macro and tree processors.
- WASM bindings for editors: error-tolerant parsing with byte spans,
  diagnostics and highlighting tokens, a virtual file system for includes,
  and diagrams through Kroki.

[0.1.0]: https://github.com/avskor/adoctra/releases/tag/v0.1.0
[0.0.10]: https://github.com/avskor/adoctra/releases/tag/v0.0.10
[0.0.9]: https://github.com/avskor/adoctra/releases/tag/v0.0.9
[0.0.8]: https://github.com/avskor/adoctra/releases/tag/v0.0.8
[0.0.7]: https://github.com/avskor/adoctra/releases/tag/v0.0.7
[0.0.6]: https://github.com/avskor/adoctra/releases/tag/v0.0.6
[0.0.5]: https://github.com/avskor/adoctra/releases/tag/v0.0.5
[0.0.4]: https://github.com/avskor/adoctra/releases/tag/v0.0.4
[0.0.3]: https://github.com/avskor/adoctra/releases/tag/v0.0.3
[0.0.2]: https://github.com/avskor/adoctra/releases/tag/v0.0.2
[0.0.1]: https://github.com/avskor/adoctra/releases/tag/v0.0.1
