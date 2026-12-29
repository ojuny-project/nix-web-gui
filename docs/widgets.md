# Widgets

Every `WidgetKind` in the engine is emitted as a kebab-case `widget` string on a
control descriptor. The web page picks a renderer from that string in
`/home/den/repos/ojuny-future-repos/nix-web-gui/frontend/packages/ui/src/lib/components/Control.svelte`
and the shared dispatch component
`/home/den/repos/ojuny-future-repos/nix-web-gui/frontend/packages/ui/src/lib/components/ControlInput.svelte`.

## How the renderer is chosen

- `/home/den/repos/ojuny-future-repos/nix-web-gui/engine/src/render.rs`
  `choose_widget` takes the `@option widget` value first. It turns a `spin` with
  both `min` and `max` and `horizontal` into `slider`, and turns `list` or
  `packages` whose value is not a literal list into `raw`.
- Without an explicit widget, an `imports` assignment whose origin is
  `modules.nixos.` or `modules.homeManager.` becomes `nixos-modules` or
  `hm-modules`.
- Next it derives a widget from the metadata type string, then from the scanned
  value kind.
- `widget_name` converts `format!("{widget:?}")` to kebab case: each uppercase
  character starts a new segment. `TableAttrset` becomes `table-attrset`,
  `TableList` becomes `table-list`, `IconTheme` becomes `icon-theme`,
  `CursorTheme` becomes `cursor-theme`, `HorizontalSubmodule` becomes
  `horizontal-submodule`, `GridConfiguration` becomes `grid-configuration`,
  `NixosModules` becomes `nixos-modules`, and `HmModules` becomes `hm-modules`.
- `control.setTyped` parses the submitted name with `WidgetKind::parse`, which
  accepts both the kebab-case and the concatenated spellings. The descriptor
  names and the parser inputs are now symmetric for every kind.

`Control.svelte` keeps the `Field` wrapper and the `server-modules` branch
(including the frozen `ojuny.servermodules` binding while the pinned metadata
dependency predates the widget kind). Every other widget is dispatched by
`ControlInput.svelte`, which both the settings pages and the read-only server
module previews use:

1. `switch`
2. `radio`
3. `theme`
4. `dropdown`, `facter`, `font`, `icon-theme`, `cursor-theme`
5. `spin`, `slider`
6. `multiline`, `raw`
7. `list`, `packages`, `nixos-modules`, `hm-modules`
8. `color`
9. minimal build notice for an Ojuny kind
10. `table-attrset` or `table-list` with at least one declared column
11. the `rawWidgets` set, rendered as a textarea
12. everything else, rendered as a single-line text input

`rawWidgets` contains `raw`, `submodule`, `horizontal-submodule`, `table-attrset`,
`table-list`, `keybinds`, `monitors`, `users`, `secureboot`, `menu`, `plugins`,
`bar`, `dock`, `grid-configuration`, `docker`, and `mounts`.

## Widget table

| WidgetKind | Engine `widget` string | Web renderer |
|---|---|---|
| `Switch` | `switch` | `Switch.svelte` |
| `Dropdown` | `dropdown` | `Select.svelte` with `choices` |
| `Radio` | `radio` | `Radio.svelte` |
| `Spin` | `spin` | `Number.svelte` |
| `Slider` | `slider` | `Number.svelte` with `range` |
| `Text` | `text` | `Text.svelte` |
| `Multiline` | `multiline` | `Textarea.svelte` |
| `Path` | `path` | `Text.svelte`, no path picker |
| `Package` | `package` | `Text.svelte`; staged values are validated with nixd before save |
| `Packages` | `packages` | `List.svelte` with `packages` |
| `List` | `list` | `List.svelte` for plain strings; structured lists (attribute-set elements) are described as child controls |
| `NixosModules` | `nixos-modules` | `List.svelte` |
| `HmModules` | `hm-modules` | `List.svelte` |
| `Color` | `color` | `Color.svelte` |
| `Submodule` | `submodule` | Generic child controls; textarea raw when it has no children |
| `HorizontalSubmodule` | `horizontal-submodule` | Generic child controls; textarea raw when no children; `maxColumns` sets the card grid width |
| `GridConfiguration` | `grid-configuration` | `GridEditor.svelte`: canvas cards sized by `col`, `row`, `w`, and `h`, registry add flow, catalog sizes, and a selected-card settings panel |
| `TableAttrset` | `table-attrset` | `Table.svelte` with raw-expression cells, icon delete, and typed columns |
| `TableList` | `table-list` | `Table.svelte` with raw-expression cells, icon delete, and typed columns |
| `Keybinds` | `keybinds` | `BindsEditor.svelte`: one compact row per bind with title, description, preview, Edit, and Remove; a focused edit form for the configured bind fields |
| `Monitors` | `monitors` | `DisplayEditor.svelte`: scaled canvas, selected-output details, primary marker, transform dropdown with rotated tile preview, grouped feature fields, and output detection |
| `Theme` | `theme` | `ThemePicker.svelte` with search and swatches |
| `Wallpaper` | `wallpaper` | `Text.svelte` plus `MediaPicker.svelte` with `presetSource`/`presetOption` presets, a Default preset, upload, and delete |
| `File` | `file` | `Text.svelte` plus `MediaPicker.svelte` with upload and delete |
| `Menu` | `menu` | `MenuEditor.svelte`: provider assistant, compact rows, inline field help, and selected-row editing |
| `Plugins` | `plugins` | Row cards; the add dialog lists uninstalled DMS registry plugins; `plugins.settings` returns QML but no QML controls render |
| `Bar` | `bar` | `BarDockEditor.svelte`: per-section tiles with enable switches, preset picker, drag reorder, and selected-tile settings |
| `Dock` | `dock` | `BarDockEditor.svelte`: per-section tiles with enable switches, preset picker, drag reorder, and selected-tile settings |
| `Font` | `font` | `Select.svelte` from `catalog.styles`; monospace filtering and a live font preview |
| `IconTheme` | `icon-theme` | `Select.svelte` from `catalog.styles` plus preview thumbnails; variant filtering |
| `CursorTheme` | `cursor-theme` | `Select.svelte` from `catalog.styles` plus preview thumbnails |
| `Users` | `users` | Account cards with add, remove, rename, validation, password action, and `home-manager.users` sync |
| `Facter` | `facter` | `Select.svelte` with `auto` plus profile choices read from `profileCatalog`, falling back to the built-in catalog |
| `Docker` | `docker` | Row cards with configurable container field names; empty container fields are hidden and add, remove, and rename work |
| `Mounts` | `mounts` | `MountsPanel.svelte` and `MountDialog.svelte`: the four-column mount table with Migrate, Edit and Remove, the add row with a non-mounted partition dropdown, `/mnt/<drive>` default, Add mount and Automount all, Add tmpfs and Add bind mount, and the Unpartitioned drives tree with Modify; `mounts.save` rewrites the whole literal and rejects protected or duplicate mountpoints |
| `SecureBoot` | `secureboot` / `secure-boot` | `SecureBootFlow.svelte` with the full staged wizard, reauthentication, and streamed rebuild output |
| `ServerModules` | `server-modules` | `ServerModules.svelte` with installed modules, available modules with the side-by-side module preview, and configuration regions |
| `Raw` | `raw` | `Textarea.svelte` |

There is no `Icon` widget kind. `icon` and `image` exist only as table column
types. `/home/den/repos/ojuny-future-repos/nix-web-gui/frontend/packages/app/src/pages/Shell.svelte`
still tests `record.widget === "icon"` before rendering `MediaPicker.svelte`, but
no engine descriptor carries that name. Icon-column uploads go through the
table's `onIconPick` callback instead.

## Mounts panel

`/home/den/repos/ojuny-future-repos/nix-web-gui/frontend/packages/app/src/pages/MountsPanel.svelte`
renders in place of the generic row cards when the parent widget is `mounts`.
`CardCollection.svelte` suppresses the generic rows, `Add row`, `Rename` and
`Remove` for that widget, so the panel owns the whole editor.

The panel loads `mounts.rows` for the table and `mounts.candidates` for the add
row and the Unpartitioned drives tree. It starts with the GTK hint about
internal mounts, UUID devices, the generated hardware module and external media.

- The add row lists non-mounted partitions that carry a valid filesystem. The
  mount location box is blank with the `/mnt/<drive>` placeholder and is
  defaulted to `/mnt/<name>` when a partition is selected. `Add mount` appends
  the row; a filesystem with requirements opens `MountDialog.svelte` instead.
- `Automount all` appends one default row per candidate that is not already
  mounted and has a free `/mnt/<name>`.
- `Add tmpfs` and `Add bind mount` open the same dialog with an empty synthetic
  row.
- The table has the `Mount location`, `Drive name`, `Drive UUID` and `Options`
  columns. Each row offers `Migrate` when the target is a non-empty user-owned
  directory, `Edit` and `Remove`.
- `Migrate` asks `mounts.migrate` for the script and opens the Terminal page
  with `sudo sh -c '<script>'`.
- Unpartitioned drives lists only internal disks with no mounted partition,
  shaped like `lsblk`: one disk row with its size, model and free space, then an
  indented row for each unmounted, unformatted, non-ESP partition. `Modify`
  opens `sudo cfdisk <path>` for a selected disk and the `ext4`, `btrfs`, `xfs`,
  `f2fs`, `vfat`, `exfat` or `ntfs` chooser for a selected partition.
- `MountDialog.svelte` follows the GTK field order: mount location, read-only
  device or editable source path for a bind mount, read-only filesystem, owner,
  group and everyone selects, driver for ntfs, subvolume, size and mode for
  tmpfs, then the Nofail, Read only, fsck at boot and Automount on access
  switches. Save reports the GTK validation messages and keeps the dialog open
  when `mounts.save` fails.

`mounts.save` rewrites the whole `fileSystems` literal through the settings
edit engine, keeps fields the widget does not model, and rejects a relative,
protected or duplicate mountpoint, a mounted drive, or a row with a missing
owner mapping, driver, subvolume, size or mode. The engine adds the worker's uid
and gid to owner-mapped rows. A local list stays on screen when a save fails.

The terminal runs as the signed-in device account, so sudo prompts there and the
settings process never gains root.

## Server modules panel

`/home/den/repos/ojuny-future-repos/nix-web-gui/frontend/packages/ui/src/lib/controls/ServerModules.svelte`
renders `server-modules`. The control is bound to `ojuny.servermodules` and owns
global enable, repository enable, repository priority, duplicate policy, and the
install, ensure, reinstall and remove actions. The frozen configuration shape is
`enable`, `repositories.<name>.enable`, `repositories.<name>.prio` and
`duplicatePolicy`; edited values are staged through the normal settings edit
path, not written from the widget.

The panel has three top-level regions in this order:

- **Installed modules** reads `modules/00-modules/` through `servermodules.list`.
  Each row shows the resolved page name, source repository, source revision,
  backend version, file path, and the state from `servermodules.check` (`current`,
  `stale`, `disabled source`, `orphaned` or `policy drift`). Reinstall and
  Remove require a fixed confirmation dialog so the action is always visible
  regardless of page scroll. Remove is disabled while the page
  enable assignment is true. A page without a single enable assignment uses the
  confirmed `Force remove` path, which passes `--force`.
- **Available modules** calls `servermodules.list`, groups the resolved modules
  by repository, and filters by name, ID and kind. It shows name, resolved ID,
  version, backend version, kind, reusable flag, installed state, availability
  and the unavailable reason. The Install or Ensure action is disabled for an
  unavailable module. The filter and list stay in the left column while the
  selected module's **Preview** pane sits to their right in a two-column layout
  that stacks on narrow widths. The available module list is its own bounded
  scrollbox (`data-region="module-list"`, with `overflow-y: auto` and a
  viewport-clamped `max-height`), so selecting a module near the bottom keeps
  the Preview pane beside it instead of requiring a page scroll back to the
  top. Preview calls `servermodules.show` and, for a
  service or reusable module, `servermodules.render`; it never calls
  `servermodules.render` for a meta-module. It shows metadata, dependencies,
  required repositories, backend version, source repository, locked revision
  and page path. A service or reusable module also shows its **Service access**
  list from `showData.services` (falling back to the catalogue module
  `services`): each service shows its name, protocol, port and exposure mode,
  a constructed internal URL, authentication mode and public-access mode.
  Internal URLs are built from the top-level `serverHost` on the list response,
  the service hostname, protocol, port and the current instance:
  - `expose: "proxy"` omits the port suffix because the service is reached
    through the reverse proxy (for example `http://cloud.<serverHost>`);
  - `expose: "direct"` appends `:<port>` (for example
    `http://media.<serverHost>:8096`);
  - `{instance}` in a reusable service hostname is replaced with the current
    instance; while the instance is empty the URL shows an `<instance>`
    placeholder and asks for an instance name;
  - a null hostname shows no URL with a "no hostname" note;
  - non-HTTP protocols are shown as protocol endpoints such as
    `tcp://...` or `udp://...` rather than web URLs.
  Authentication is shown as `Integrated authentication`,
  `Separate authentication`, `Shared authentication` or `No authentication`.
  Integrated authentication means the service uses system PAM or the integrated
  Nix-backed LDAP directory. Public access says that
  proxy services work through the reverse proxy with no service port-forward,
  direct services need a port-forward for TCP (or UDP for `udp`) on their
  service port, `vpn-only` services are VPN only, and `local` services are local
  only. A service or reusable module without a `services` array shows a safe
  "service access information is unavailable" state.

  A service or reusable module has Source, Generated and Rendered tabs: Source
  shows the page source, Generated shows the raw generated Nix text, and
  Rendered renders the read-only `controls` from the `servermodules.render`
  response through `ServerModulePreview.svelte` using `Field` and
  `ControlInput.svelte` with the same labels, descriptions, groups and widget
  choices as the settings pages. When controls are absent or empty, Rendered
  shows a fallback message. A reusable module needs an instance before it
  renders or installs and before its `{instance}` service URLs are complete.

  A meta-module renders `MetaModulePreview.svelte` instead of Source, Generated
  and Rendered tabs. The preview lists the included members from the `show`
  response `members` and `memberSources`, resolves each against the catalogue
  metadata from `servermodules.list`, and shows the member name, repository and
  ID, description, installed state, and service access details (URL,
  authentication, public access). A member that cannot be resolved is shown by
  its reference with an unresolved note instead of guessed metadata.
- **Configuration** reads the manifest repository rows and overlays the staged
  `ojuny.servermodules` value. A repository that is absent from the built
  manifest is shown with a rebuild note. A declared URL that differs from the
  locked URL shows a warning. A configuration attrset that cannot be parsed
  falls back to a raw editor so an edit is never dropped.

The `ServerModules` regions keep stable attributes: `data-region="installed"`,
`data-region="catalogue"`, `data-region="module-list"`,
`data-region="preview"` and `data-region="configuration"`.

The panel uses these RPC methods: `servermodules.list`, `servermodules.show`,
`servermodules.render`, `servermodules.install`, `servermodules.ensure`,
`servermodules.reinstall`, `servermodules.remove` and `servermodules.check`.
`servermodules.render` keeps the generated page text in `content` (or on each
`pages` entry) and returns read-only preview descriptors in top-level `controls`
for a single module and in `controls` on each `pages` item for a meta-module.
The widget calls `servermodules.render` only for service and reusable modules;
a meta-module preview uses `servermodules.show` and the catalogue list instead.
All of them run in the signed-in account's session worker. The worker builds an
argument vector and never a shell string. The panel never runs the CLI in the
root parent and never writes a page or Nix file itself.

The fixed defaults are `/etc/ojuny/server-modules/inputs.json` and
`server-modules`. The RPC methods also accept `manifestPath` and `command` so
the engine and browser tests can use the fixture manifest and fixture CLI. The
descriptor carries the same two fields and `Control.svelte` forwards them when
they are present. The committed `nix-settings-gui` pin predates those fields, so
the descriptor path stays at the defaults until the pin is updated to the GTK
widget commit.

Error states are separate:

- a missing CLI keeps the configuration and installed modules visible, shows a
  warning banner naming the command and the `ojuny-server-modules` package, and
  disables every action;
- a non-zero exit shows the CLI message unchanged in an error banner;
- malformed JSON shows the parse failure and the first line of output.

`server-modules` is not in `OJUNY_WIDGET_KINDS`, so the panel renders in the
minimal build.

## Table editor

`/home/den/repos/ojuny-future-repos/nix-web-gui/frontend/packages/ui/src/lib/controls/Table.svelte`
renders `table-attrset` and `table-list` from the descriptor's `table` object.
The table keeps row order in the submitted array.

- Hidden rows are filtered out until `Show N hidden row(s)` is enabled. New rows
  are added visible.
- An attribute-set row shows a key cell. The key is editable when
  `keyEditable` is true, while the row key is empty, or while its input has
  focus; otherwise it renders as a locked label using `row.label || row.key`.
- For `table-list` the first column is static when `firstValueEditable` is
  false. The row label appears beside the row actions when one is declared.
- `bool` columns render as checkboxes, `dropdown` columns as a select when the
  table has `choices`, and `icon` or `image` columns as a thumbnail plus input
  and a `Pick` button that uploads through `preview.upload`. Null icon cells
  show an empty input and serialize as unquoted `null`.
- Every row can move up or down and can be removed. `Add row` appends a row.
- The editor submits `{ "rows": [...] }` through `control.setTyped`. The engine
  serializer writes quoted keys for attribute sets and bare attribute-set
  entries for lists.
- Columns not declared in `columns` are not rendered. The serializer writes the
  declared columns first and then any undeclared fields it received, so a row
  edit does not drop them. `@table-item` directives that carry row labels,
  hidden flags, and `visibleWhen` gates are preserved on save.

## Composite row editor

`page.describe` adds a `children` array when a record is a composite widget or a
structured list, up to depth 6. The composite kinds in
`/home/den/repos/ojuny-future-repos/nix-web-gui/engine/src/session.rs`
`is_composite_widget` are `Submodule`, `HorizontalSubmodule`, `Users`,
`Monitors`, `Docker`, `Mounts`, `Menu`, `Bar`, `Dock`, `GridConfiguration`, `Plugins`, and
`Keybinds`.

`is_structured_list` adds children for a `list` whose elements include an
attribute set, such as a bar or dock section. A list of plain strings keeps the
`List.svelte` editor.

`Shell.svelte` renders composite records through
`/home/den/repos/ojuny-future-repos/nix-web-gui/frontend/packages/app/src/pages/CardCollection.svelte`.
A `submodule` parent is rendered as a heading and its described children are
ordinary controls. For the other composite kinds:

- the parent heading, then one row card per child, with the child's own widget
  kind for each field;
- `Add row` when the parent is `users`, `keybinds`, `monitors`, `docker`,
  `menu`, `horizontal-submodule`, `grid-configuration`, or a structured `list`
  section;
- `Rename` on a row whose parent is one of those widgets, except
  `horizontal-submodule`;
- `Remove` on a row whose parent is one of those widgets, `submodule`, or a
  structured `list`;
- `Up` and `Down` on a structured `list` row;
- monitor records also render `MonitorCanvas.svelte`, and grid records render on
  the placement canvas with drag and resize handles.

Row add, remove, rename, and move are written immediately and are refused while
staged edits exist. `structure.add`, `structure.remove`, `structure.rename`, and
`structure.move` are the RPC methods. User rows also add, remove, or rename the
matching `home-manager.users` entry when that sibling block exists. A `submodule`
row can be removed but not added or renamed from the page; a
`horizontal-submodule` row can be added and removed but not renamed.

The parent value itself is not editable in this mode, only its children. A
composite kind with no children falls through to the raw textarea. A `mounts`
parent renders its own table and tree instead of the generic rows and actions.

Remaining differences from the desktop layouts are the menu provider assistant,
plugin QML controls, and the bar and dock catalogs beyond the
`@widget-preset` tiles. See
`/home/den/repos/ojuny-future-repos/nix-web-gui/TODO.md`.

## Raw fallback behaviour

Structured kinds serialize their submitted value verbatim. In
`/home/den/repos/ojuny-future-repos/nix-web-gui/engine/src/render.rs`
`serialize`, every kind outside the typed arms returns the submitted string
unchanged, so a raw textarea can carry an arbitrary Nix expression.

`TableAttrset` and `TableList` require `{ "rows": [...] }`. A table with no
declared columns falls back to the raw textarea, and that string is rejected by
the serializer with `table has no columns`.

## Minimal build

`packages.nix-web-gui-minimal` is built with `withOjunyWidgets = false`. The
frontend receives `VITE_OJUNY_WIDGETS=0`, and
`/home/den/repos/ojuny-future-repos/nix-web-gui/frontend/packages/ui/src/lib/features.ts`
then treats these kinds as unavailable:

`menu`, `plugins`, `bar`, `dock`, `grid-configuration`, `docker`.

Because the engine emits those exact kebab-case names, the notice
`This Ojuny widget is not available in the minimal build.` matches every kind.
The shell filters every descendant of an Ojuny record and shows the notice in
place of the parent record.

`vite.config.ts` maps `@ojuny/env-editor` and `@ojuny/plugin-settings` to a stub
when the flag is `0`, so the Docker environment editor and the plugin settings
editor are not bundled. `checks.minimal-renderer` enforces that absence.

The backend flag is independent: `system.capabilities` reports `ojunyWidgets`
from the server feature `ojuny-widgets`.
