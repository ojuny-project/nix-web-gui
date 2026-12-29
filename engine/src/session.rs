use std::collections::{HashMap, HashSet};

use nix_settings_gui::dsl::WidgetKind;
use nix_settings_gui::metadata::{self, Target};
use nix_settings_gui::model::Record;
use nix_settings_gui::{edit, scan};
use serde_json::{json, Value};

/// One open settings root and its staged edits.
pub struct SettingsSession {
    pub root: String,
    pub scanned: scan::ScanResult,
    staged: HashMap<String, String>,
    target: Option<Target>,
    target_checked: bool,
    descriptors: HashMap<String, Value>,
    child_records: HashMap<String, Record>,
    /// Size and modification time of every scanned file when it was read.
    file_fingerprints: HashMap<String, String>,
    /// Force every descriptor to be readonly, used by generated previews.
    force_readonly: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewEdit {
    pub file: String,
    pub start: usize,
    pub end: usize,
    pub before: Option<String>,
    pub after: String,
}

impl SettingsSession {
    pub fn open(root: impl Into<String>) -> Result<Self, String> {
        let root = root.into();
        let mut scanned = scan::scan_root(&root)?;
        scanned.menus.retain(|menu| menu.has_menu);
        let file_fingerprints = fingerprints(&scanned);
        Ok(Self {
            root,
            scanned,
            staged: HashMap::new(),
            target: None,
            target_checked: false,
            descriptors: HashMap::new(),
            child_records: HashMap::new(),
            file_fingerprints,
            force_readonly: false,
        })
    }

    pub fn reload(&mut self) -> Result<(), String> {
        let mut scanned = scan::scan_root(&self.root)?;
        scanned.menus.retain(|menu| menu.has_menu);
        self.scanned = scanned;
        self.file_fingerprints = fingerprints(&self.scanned);
        self.target = None;
        self.target_checked = false;
        self.descriptors.clear();
        self.child_records.clear();
        Ok(())
    }

    pub fn discard(&mut self) -> Result<(), String> {
        self.staged.clear();
        self.reload()
    }

    pub fn menus(&self) -> &[nix_settings_gui::model::MenuModel] {
        &self.scanned.menus
    }

    pub fn hosts(&self) -> Vec<String> {
        scan::hosts_from_targets(&self.scanned.targets)
    }

    pub fn declared_inputs(&self) -> &[nix_settings_gui::flake_inputs::DeclaredInput] {
        &self.scanned.declared_inputs
    }

    /// Wallpaper presets generated from the widget's `presetSource` flake
    /// input. The eval can realize store paths, so this is only called when a
    /// wallpaper record declares a preset source.
    fn facter_catalog(
        &self,
        spec: &nix_settings_gui::dsl::OptionSpec,
    ) -> nix_settings_gui::widgets::facter_detect::ProfileCatalog {
        spec.profile_catalog
            .as_deref()
            .and_then(|path| {
                let path = crate::paths::confine(
                    std::path::Path::new(&self.root),
                    std::path::Path::new(path),
                )
                .ok()?;
                let text = std::fs::read_to_string(path).ok()?;
                serde_json::from_str(&text).ok()
            })
            .unwrap_or_else(nix_settings_gui::widgets::facter_detect::ProfileCatalog::builtin)
    }

    pub fn wallpaper_presets(
        &mut self,
        option_path: &str,
    ) -> Result<Vec<nix_settings_gui::metadata::WallpaperPreset>, String> {
        let record = self
            .record(option_path)
            .cloned()
            .ok_or_else(|| format!("unknown option path: {option_path}"))?;
        let source = record
            .spec
            .preset_source
            .clone()
            .ok_or_else(|| "this wallpaper option has no preset source".to_string())?;
        let preset_option = record.spec.preset_option.clone().unwrap_or_default();
        let target = self
            .target()
            .ok_or_else(|| "no NixOS or Home Manager target found".to_string())?;
        let set = metadata::wallpaper_set(&self.root, &target.as_arg(), &preset_option, &source)?;
        let mut presets = set.presets;
        presets.extend(set.user);
        Ok(presets)
    }

    pub fn menus_filtered(&self, host: Option<&str>) -> Vec<&nix_settings_gui::model::MenuModel> {
        match host {
            Some(host) => self.scanned.menus_for(host),
            None => self.scanned.menus.iter().collect(),
        }
    }

    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.scanned
            .menus
            .iter()
            .flat_map(|menu| menu.records.iter())
    }

    pub fn record(&self, path: &str) -> Option<&Record> {
        self.records()
            .find(|record| record.path() == path)
            .or_else(|| self.child_records.get(path))
    }

    pub fn set(&mut self, path: &str, value: impl Into<String>) -> Result<(), String> {
        if self.record(path).is_none() {
            return Err(format!("unknown option path: {path}"));
        }
        self.staged.insert(path.to_string(), value.into());
        Ok(())
    }

    pub fn reset(&mut self, path: &str) -> bool {
        self.staged.remove(path).is_some()
    }

    pub fn staged(&self) -> &HashMap<String, String> {
        &self.staged
    }

    pub fn target(&mut self) -> Option<Target> {
        if !self.target_checked {
            self.target_checked = true;
            self.target = discover_target(&self.root);
        }
        self.target.clone()
    }

    pub fn describe(&mut self, path: &str) -> Result<Value, String> {
        if let Some(cached) = self.descriptors.get(path) {
            return Ok(cached.clone());
        }

        let record = self
            .record(path)
            .cloned()
            .ok_or_else(|| format!("unknown option path: {path}"))?;
        let target = self.target();
        let mut parent_cache = HashMap::new();
        let descriptor = self.describe_record(&record, target.as_ref(), &mut parent_cache, 0);
        self.descriptors
            .insert(path.to_string(), descriptor.clone());
        Ok(descriptor)
    }

    pub fn describe_page(&mut self, file: &str) -> Result<Vec<Value>, String> {
        let target = self.target();
        self.describe_page_inner(file, target.as_ref())
    }

    /// Describe a page without nixd or eval metadata. Used by tests and by
    /// callers that already know the target is unavailable.
    pub fn describe_page_local(&mut self, file: &str) -> Result<Vec<Value>, String> {
        self.describe_page_inner(file, None)
    }

    /// Scan generated page text in memory and describe its controls as
    /// read-only. Uses a throwaway session so the caller's descriptor and child
    /// caches stay untouched.
    pub fn describe_content_readonly(root: &str, file: &str, content: &str) -> Vec<Value> {
        let scan = scan::scan_file(std::path::Path::new(file), content);
        let menu = nix_settings_gui::model::MenuModel {
            file: scan.file,
            spec: scan.spec,
            records: scan.records,
            snippets: scan.snippets,
            inserts: scan.inserts,
            widget_presets: scan.widget_presets,
            origins: scan.origins,
            has_menu: scan.has_menu,
        };
        let file = menu.file.clone();
        let mut session = Self {
            root: root.to_string(),
            scanned: scan::ScanResult {
                menus: vec![menu],
                ..Default::default()
            },
            staged: HashMap::new(),
            target: None,
            target_checked: true,
            descriptors: HashMap::new(),
            child_records: HashMap::new(),
            file_fingerprints: HashMap::new(),
            force_readonly: true,
        };
        session.describe_page_inner(&file, None).unwrap_or_default()
    }

    fn describe_page_inner(
        &mut self,
        file: &str,
        target: Option<&Target>,
    ) -> Result<Vec<Value>, String> {
        let records = self
            .scanned
            .menus
            .iter()
            .find(|menu| menu.file == file)
            .map(|menu| menu.records.clone())
            .ok_or_else(|| format!("unknown page: {file}"))?;
        let mut parent_cache = HashMap::new();
        let mut out = Vec::new();

        for record in &records {
            let path = record.path();
            if let Some(cached) = self.descriptors.get(&path) {
                out.push(cached.clone());
                continue;
            }
            let descriptor = self.describe_record(record, target, &mut parent_cache, 0);
            self.descriptors.insert(path, descriptor.clone());
            out.push(descriptor);
        }

        Ok(out)
    }

    fn describe_record(
        &mut self,
        record: &Record,
        target: Option<&Target>,
        parent_cache: &mut HashMap<String, Vec<metadata::ChildOption>>,
        depth: usize,
    ) -> Value {
        let path = record.path();
        let mut type_str = None;
        let mut description = record.spec.description.clone();
        let mut read_only = false;

        if let Some(target) = target {
            let target_arg = target.as_arg();
            if let Ok(info) = nix_settings_gui::nixd::query_option(&self.root, &target_arg, &path) {
                if info.type_str.is_some() || !info.description.is_empty() {
                    type_str = info.type_str;
                    if description.is_none() && !info.description.is_empty() {
                        description = Some(info.description);
                    }
                }
            }

            if type_str.is_none() {
                if let Some((name, parent)) = split_path(&path) {
                    let key = parent.join(".");
                    let options = parent_cache.entry(key).or_insert_with(|| {
                        metadata::enumerate(&self.root, target, &parent).unwrap_or_default()
                    });
                    if let Some(option) = options.iter().find(|option| option.name == name) {
                        type_str = Some(option.type_str.clone());
                        read_only = option.read_only;
                        if description.is_none() && !option.description.is_empty() {
                            description = Some(option.description.clone());
                        }
                    }
                }
            }
        }

        let widget = crate::render::choose_widget(record, type_str.as_deref());
        let mut choices = crate::render::resolve_choices(&record.spec, type_str.as_deref());
        if widget == WidgetKind::Facter && choices.is_empty() {
            choices.push("auto".to_string());
            let catalog = self.facter_catalog(&record.spec);
            choices.extend(nix_settings_gui::widgets::facter_detect::profile_choices(
                &catalog,
            ));
        }
        let mut out = crate::api::record_json(record);
        if let Some(type_str) = &type_str {
            out["type"] = json!(type_str);
        }
        if let Some(description) = &description {
            if out["description"].is_null() {
                out["description"] = json!(description);
            }
        }
        out["widget"] = json!(crate::render::widget_name(widget));
        out["choices"] = json!(choices);
        out["readonly"] = json!(record.spec.readonly || read_only || self.force_readonly);
        out["depth"] = json!(depth);
        if out["label"].is_null() {
            if let Some(name) = path.rsplit('.').next() {
                out["label"] = json!(name);
            }
        }

        if (is_composite_widget(widget) || is_structured_list(record, widget)) && depth < 6 {
            let children = self.describe_children(record, target, parent_cache, depth + 1);
            if !children.is_empty() {
                out["children"] = json!(children);
            }
        }

        out
    }

    fn describe_children(
        &mut self,
        record: &Record,
        target: Option<&Target>,
        parent_cache: &mut HashMap<String, Vec<metadata::ChildOption>>,
        depth: usize,
    ) -> Vec<Value> {
        let parent_segments = record.path_segments().to_vec();
        let mut out = Vec::new();
        let widget = crate::render::choose_widget(record, None);
        let mut children = if is_row_collection(widget) {
            nix_settings_gui::scan::scan_value_direct(&record.value)
        } else {
            nix_settings_gui::scan::scan_value(&record.value)
        };
        if children.is_empty()
            && nix_settings_gui::value::classify(&record.value)
                == nix_settings_gui::value::ValueKind::List
        {
            children = scan_list_elements(record);
        }
        for mut child in children {
            child.byte_start += record.byte_start;
            child.byte_end += record.byte_start;
            if let Some((start, end)) = child.comment_span {
                child.comment_span = Some((start + record.byte_start, end + record.byte_start));
            }
            child.file = record.file.clone();
            if child.origin.is_empty() {
                child.origin = record.origin.clone();
            }
            let mut segments = parent_segments.clone();
            segments.extend(child.segments.clone());
            child.segments = segments;
            child.option_path = None;
            let path = child.path();
            self.child_records.insert(path.clone(), child.clone());
            let descriptor = self.describe_record(&child, target, parent_cache, depth);
            self.descriptors.insert(path, descriptor.clone());
            out.push(descriptor);
        }
        out
    }

    pub fn add_option(
        &mut self,
        file: &str,
        origin: &str,
        option_path: &str,
        widget: &str,
        label: &str,
        value: &str,
    ) -> Result<(), String> {
        if !crate::paths::is_editable(std::path::Path::new(&self.root), std::path::Path::new(file))
        {
            return Err(format!(
                "cannot edit {file}: outside the configuration root"
            ));
        }
        let widget = crate::render::parse_widget(widget)
            .ok_or_else(|| format!("unknown widget: {widget}"))?;
        let literal = crate::render::literal_for_widget(widget, value);
        let mut block = String::from("/* @option\n");
        block.push_str(&format!(
            "   widget = \"{}\";\n",
            crate::render::widget_name(widget)
        ));
        if !label.trim().is_empty() {
            block.push_str(&format!("   label = \"{}\";\n", label.trim()));
        }
        block.push_str("*/\n");
        block.push_str(&format!("{option_path} = {literal};"));
        edit::insert_assignment(file, origin, &block)?;
        self.reload()
    }

    pub fn insert_snippet(
        &mut self,
        file: &str,
        name: &str,
        offset: Option<usize>,
        values: &[(String, String)],
    ) -> Result<(), String> {
        if !crate::paths::is_editable(std::path::Path::new(&self.root), std::path::Path::new(file))
        {
            return Err(format!(
                "cannot edit {file}: outside the configuration root"
            ));
        }

        let (marker_offset, body) = {
            let menu = self
                .scanned
                .menus
                .iter()
                .find(|menu| menu.file == file)
                .ok_or_else(|| format!("unknown page: {file}"))?;
            let marker = menu
                .inserts
                .iter()
                .find(|marker| {
                    marker.name == name && offset.map_or(true, |value| marker.offset == value)
                })
                .ok_or_else(|| format!("unknown insert marker: {name}"))?;
            let snippet = menu
                .snippets
                .iter()
                .find(|snippet| snippet.name == name)
                .ok_or_else(|| format!("unknown snippet: {name}"))?;
            (marker.offset, snippet.body.clone())
        };

        let rendered = crate::authoring::render_body(&body, values);
        edit::insert_at(file, marker_offset, &rendered)?;
        self.reload()
    }

    pub fn pending_edits(&self) -> Result<Vec<edit::PendingEdit>, String> {
        let values = self.current_values();
        let mut edits = Vec::new();
        for (path, value) in &self.staged {
            let record = self
                .record(path)
                .ok_or_else(|| format!("unknown option path: {path}"))?;
            if record.spec.readonly {
                continue;
            }
            if self.disabled_by_ancestor(path) {
                continue;
            }
            if let Some(visibility) = &record.spec.visible_when {
                if !visibility.holds(resolve_dependency(&values, &visibility.path)) {
                    continue;
                }
            }
            edits.push(edit::PendingEdit {
                file: record.file.clone(),
                start: record.byte_start,
                end: record.byte_end,
                value: value.clone(),
            });
        }
        Ok(edits)
    }

    /// The value each record would have after the staged edits are written.
    /// Used to evaluate `visibleWhen` gates on save, so a disabled parent can
    /// never commit its children's staged values.
    fn current_values(&self) -> HashMap<String, String> {
        let mut values = HashMap::new();
        for record in self.records().chain(self.child_records.values()) {
            let path = record.path();
            let value = self
                .staged
                .get(&path)
                .cloned()
                .unwrap_or_else(|| record.value.clone());
            values.insert(path, value);
        }
        values
    }

    fn disabled_by_ancestor(&self, path: &str) -> bool {
        self.records().any(|candidate| {
            let Some(disabled) = &candidate.spec.disabled_features else {
                return false;
            };
            let prefix = format!("{}.", candidate.path());
            if !path.starts_with(&prefix) {
                return false;
            }
            let relative = &path[prefix.len()..];
            disabled
                .iter()
                .any(|feature| relative == feature || relative.starts_with(&format!("{feature}.")))
        })
    }

    /// Fail before any write when a file changed on disk after it was scanned.
    /// Two tabs or two users can then no longer overwrite each other silently.
    fn verify_unchanged(&self, edits: &[edit::PendingEdit]) -> Result<(), String> {
        let mut seen = HashSet::new();
        let mut conflicts = Vec::new();
        for pending in edits {
            if !seen.insert(pending.file.clone()) {
                continue;
            }
            let Some(previous) = self.file_fingerprints.get(&pending.file) else {
                continue;
            };
            let current = file_fingerprint(&pending.file);
            if &current != previous {
                conflicts.push(pending.file.clone());
            }
        }
        if conflicts.is_empty() {
            return Ok(());
        }
        conflicts.sort();
        Err(format!(
            "these files changed on disk since they were opened: {}. Reload before saving.",
            conflicts.join(", ")
        ))
    }

    pub fn preview(&self) -> Result<Vec<PreviewEdit>, String> {
        self.pending_edits()?
            .into_iter()
            .map(|edit| {
                let before = std::fs::read_to_string(&edit.file)
                    .ok()
                    .and_then(|text| text.get(edit.start..edit.end).map(str::to_string));
                Ok(PreviewEdit {
                    file: edit.file,
                    start: edit.start,
                    end: edit.end,
                    before,
                    after: edit.value,
                })
            })
            .collect()
    }

    pub fn apply(&mut self) -> Result<usize, String> {
        self.apply_with_progress(|_| {})
    }

    /// Validate every staged edit, then write the batch atomically. Progress
    /// lines are emitted only after validation passes and before the write, so
    /// a failed save never reports a write that did not happen.
    pub fn apply_with_progress(&mut self, mut on_line: impl FnMut(&str)) -> Result<usize, String> {
        let edits = self.pending_edits()?;
        if edits.is_empty() {
            on_line("Wrote 0 file(s)");
            return Ok(0);
        }
        let package_errors = self.package_errors();
        if !package_errors.is_empty() {
            return Err(format!(
                "package validation failed; nothing written:\n{}",
                package_errors.join("\n")
            ));
        }
        let user_errors = self.user_errors();
        if !user_errors.is_empty() {
            return Err(format!(
                "user validation failed; nothing written:\n{}",
                user_errors.join("\n")
            ));
        }
        self.verify_unchanged(&edits)?;
        for file in distinct_files(edits.iter().map(|edit| edit.file.clone())) {
            on_line(&format!("Writing {file}"));
        }
        let written = edit::apply(&edits, &self.root)?;
        on_line(&format!("Wrote {written} file(s)"));
        self.staged.clear();
        self.reload()?;
        Ok(written)
    }

    /// Ask nixd whether each staged package expression resolves. Missing nixd
    /// infrastructure is not a save failure; real diagnostics are.
    fn package_errors(&self) -> Vec<String> {
        let checks: Vec<(String, String)> = self
            .staged
            .iter()
            .filter_map(|(path, value)| {
                let record = self.record(path)?;
                match crate::render::choose_widget(record, None) {
                    WidgetKind::Package | WidgetKind::Packages => {
                        Some((path.clone(), format!("with pkgs; {value}")))
                    }
                    _ => None,
                }
            })
            .collect();
        if checks.is_empty() {
            return Vec::new();
        }
        nix_settings_gui::nixd::query_errors(Some(&self.root), checks, |_, _| {})
            .unwrap_or_default()
    }

    /// Validate every `users` widget before saving. Mirrors the desktop
    /// invariant: one normal account must keep sudo privileges and a password.
    fn user_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        for record in self
            .records()
            .filter(|record| record.spec.widget == Some(WidgetKind::Users))
        {
            if let Some(error) = validate_users(record, &self.staged) {
                errors.push(error);
            }
        }
        errors
    }

    /// Add one row to an attribute-set or list composite widget such as users,
    /// keybinds, monitors, or docker. The row template is widget-specific.
    pub fn add_child(
        &mut self,
        parent_path: &str,
        key: &str,
        mode: Option<(u32, u32, f64)>,
        defaults: &[(String, String)],
    ) -> Result<(), String> {
        if !self.staged.is_empty() {
            return Err("save or discard staged changes before adding a row".to_string());
        }
        let record = self
            .record(parent_path)
            .cloned()
            .ok_or_else(|| format!("unknown option path: {parent_path}"))?;
        let widget = crate::render::choose_widget(&record, None);
        let kind = nix_settings_gui::value::classify(&record.value);
        let list_strings = kind == nix_settings_gui::value::ValueKind::List
            && nix_settings_gui::value::list_items(&record.value)
                .map(|items| {
                    items.iter().all(|item| {
                        nix_settings_gui::value::classify(item)
                            == nix_settings_gui::value::ValueKind::String
                    })
                })
                .unwrap_or(false);
        let template = if list_strings && widget == WidgetKind::List {
            crate::render::quote(key.trim())
        } else if kind == nix_settings_gui::value::ValueKind::List && widget == WidgetKind::List {
            let mut parts = vec![format!("id = {};", crate::render::quote(key.trim()))];
            for (field, literal) in defaults {
                parts.push(format!(
                    "{} = {literal};",
                    crate::structure::attr_path(field)?
                ));
            }
            format!("{{ {} }}", parts.join(" "))
        } else if (widget == WidgetKind::Menu || widget == WidgetKind::GridConfiguration)
            && !defaults.is_empty()
        {
            let mut parts = defaults
                .iter()
                .map(|(field, literal)| {
                    Ok(format!(
                        "{} = {literal};",
                        crate::structure::attr_path(field)?
                    ))
                })
                .collect::<Result<Vec<_>, String>>()?;
            parts.sort();
            format!("{{ {} }}", parts.join(" "))
        } else {
            crate::structure::child_template(widget, key, mode, None, &record.spec)?
        };
        let offset = closing_offset(&record.value, kind)?;
        let insertion = match kind {
            nix_settings_gui::value::ValueKind::AttrSet => {
                if key.trim().is_empty() {
                    return Err("row key is required".to_string());
                }
                let path = crate::structure::attr_path(key.trim())?;
                format!("\n  {path} = {template};\n")
            }
            nix_settings_gui::value::ValueKind::List => format!("\n  {template}\n"),
            _ => {
                return Err(format!(
                    "{} is not an attribute set or list",
                    widget_name(widget)
                ))
            }
        };
        let pending = edit::PendingEdit {
            file: record.file.clone(),
            start: record.byte_start + offset,
            end: record.byte_start + offset,
            value: insertion,
        };
        let mut edits = vec![pending];
        if widget == WidgetKind::Users {
            if let Some(home) = home_add_edit(&record, key.trim()) {
                edits.push(home);
            }
        }
        edit::apply(&edits, &self.root)?;
        self.reload()
    }

    /// Rename one row of a composite attribute set. For the users widget the
    /// matching `home-manager.users` entry is renamed in the same batch.
    pub fn rename_child(
        &mut self,
        parent_path: &str,
        child_path: &str,
        new_key: &str,
    ) -> Result<(), String> {
        if !self.staged.is_empty() {
            return Err("save or discard staged changes before renaming a row".to_string());
        }
        let new_key = new_key.trim();
        if new_key.is_empty() {
            return Err("row key is required".to_string());
        }
        let parent = self
            .record(parent_path)
            .cloned()
            .ok_or_else(|| format!("unknown option path: {parent_path}"))?;
        let widget = crate::render::choose_widget(&parent, None);
        if widget == WidgetKind::Users && !valid_account_name(new_key) {
            return Err(format!("{new_key:?} is not a valid account name"));
        }
        let new_attr = crate::structure::attr_path(new_key)?;
        let parent_segments = parent.path_segments().to_vec();
        let child_segments: Vec<String> = child_path
            .split('.')
            .filter(|segment| !segment.is_empty())
            .map(str::to_string)
            .collect();
        let Some(relative) = child_segments.strip_prefix(parent_segments.as_slice()) else {
            return Err("the row is not inside the selected widget".to_string());
        };
        if relative.len() != 1 {
            return Err("only a direct row of the widget can be renamed".to_string());
        }
        let old_key = relative[0].clone();
        let candidates = scan::scan_value_direct(&parent.value);
        if candidates
            .iter()
            .any(|candidate| candidate.segments == [new_key.to_string()])
        {
            return Err(format!("{new_key} already exists in this list"));
        }
        let child = candidates
            .into_iter()
            .find(|candidate| candidate.segments == relative)
            .ok_or_else(|| "cannot locate the row value".to_string())?;

        let text = std::fs::read_to_string(&parent.file)
            .map_err(|error| format!("cannot read {}: {error}", parent.file))?;
        let start_absolute = parent.byte_start + child.byte_start;
        let end_absolute = parent.byte_start + child.byte_end;
        let (assignments, _) = scan::sibling_assignments(&text, parent.byte_start, parent.byte_end)
            .ok_or_else(|| "cannot locate the widget assignment".to_string())?;
        let (child_assignments, _) = scan::sibling_assignments(&text, start_absolute, end_absolute)
            .ok_or_else(|| "cannot locate the row assignment".to_string())?;
        let assignment = child_assignments
            .iter()
            .filter(|assignment| {
                assignment.value_start <= start_absolute && assignment.value_end >= end_absolute
            })
            .min_by_key(|assignment| assignment.value_end - assignment.value_start)
            .ok_or_else(|| "cannot locate the row assignment".to_string())?;
        let old_text = text
            .get(assignment.full_start..assignment.full_end)
            .ok_or_else(|| "cannot read the row assignment".to_string())?;
        let equals = old_text
            .find('=')
            .ok_or_else(|| "cannot parse the row assignment".to_string())?;
        let renamed = format!("{} {}", new_attr, &old_text[equals..]);
        let mut edits = vec![edit::PendingEdit {
            file: parent.file.clone(),
            start: assignment.full_start,
            end: assignment.full_end,
            value: renamed,
        }];

        if widget == WidgetKind::Users {
            if let Some(home) = assignments.iter().find(|assignment| {
                assignment.segments.len() == 2
                    && matches!(
                        assignment.segments[0].as_str(),
                        "home-manager" | "homeManager"
                    )
                    && assignment.segments[1] == "users"
            }) {
                if let Some(home_child) = scan::scan_value_direct(&home.value)
                    .into_iter()
                    .find(|candidate| candidate.segments == [old_key.clone()])
                {
                    let home_start = home.value_start + home_child.byte_start;
                    let home_end = home.value_start + home_child.byte_end;
                    if let Some((home_assignments, _)) =
                        scan::sibling_assignments(&text, home_start, home_end)
                    {
                        if let Some(home_assignment) = home_assignments.iter().find(|assignment| {
                            assignment.value_start <= home_start && assignment.value_end >= home_end
                        }) {
                            if let Some(home_text) =
                                text.get(home_assignment.full_start..home_assignment.full_end)
                            {
                                if let Some(home_equals) = home_text.find('=') {
                                    edits.push(edit::PendingEdit {
                                        file: parent.file.clone(),
                                        start: home_assignment.full_start,
                                        end: home_assignment.full_end,
                                        value: format!(
                                            "{} {}",
                                            new_attr,
                                            &home_text[home_equals..]
                                        ),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        edit::apply(&edits, &self.root)?;
        self.reload()
    }
    /// Move one list element by `offset` positions, used by bar and dock tile
    /// sections and horizontal submodule lists.
    pub fn move_child(
        &mut self,
        parent_path: &str,
        child_path: &str,
        offset: isize,
    ) -> Result<(), String> {
        if !self.staged.is_empty() {
            return Err("save or discard staged changes before moving a row".to_string());
        }
        let parent = self
            .record(parent_path)
            .cloned()
            .ok_or_else(|| format!("unknown option path: {parent_path}"))?;
        if nix_settings_gui::value::classify(&parent.value)
            != nix_settings_gui::value::ValueKind::List
        {
            return Err("only list rows can be moved".to_string());
        }
        let parent_segments = parent.path_segments().to_vec();
        let child_segments: Vec<String> = child_path
            .split('.')
            .filter(|segment| !segment.is_empty())
            .map(str::to_string)
            .collect();
        let Some(relative) = child_segments.strip_prefix(parent_segments.as_slice()) else {
            return Err("the row is not inside the selected widget".to_string());
        };
        if relative.len() != 1 {
            return Err("only a direct list element can be moved".to_string());
        }
        let elements = scan_list_elements(&parent);
        let index = elements
            .iter()
            .position(|element| element.segments == relative)
            .ok_or_else(|| "cannot locate the list element".to_string())?;
        let target = index as isize + offset;
        if target < 0 || target as usize >= elements.len() {
            return Err("the row is already at the edge".to_string());
        }
        let target = target as usize;
        if index == target {
            return Ok(());
        }
        let moved = edit::PendingEdit {
            file: parent.file.clone(),
            start: parent.byte_start + elements[index].byte_start,
            end: parent.byte_start + elements[index].byte_end,
            value: elements[target].value.clone(),
        };
        let replaced = edit::PendingEdit {
            file: parent.file.clone(),
            start: parent.byte_start + elements[target].byte_start,
            end: parent.byte_start + elements[target].byte_end,
            value: elements[index].value.clone(),
        };
        edit::apply(&[moved, replaced], &self.root)?;
        self.reload()
    }

    /// Insert a field into an attribute-set row or update it when it already
    /// exists. Used by plugin schema controls and other generated sub-editors.
    pub fn add_field(
        &mut self,
        parent_path: &str,
        field: &str,
        literal: &str,
    ) -> Result<(), String> {
        if !self.staged.is_empty() {
            return Err("save or discard staged changes before adding a field".to_string());
        }
        let path = format!("{parent_path}.{field}");
        if self.record(&path).is_some() {
            self.staged.insert(path, literal.to_string());
            self.apply()?;
            return Ok(());
        }
        let parent = self
            .record(parent_path)
            .cloned()
            .ok_or_else(|| format!("unknown option path: {parent_path}"))?;
        if nix_settings_gui::value::classify(&parent.value)
            != nix_settings_gui::value::ValueKind::AttrSet
        {
            return Err("fields can only be added to an attribute set".to_string());
        }
        let offset = closing_offset(&parent.value, nix_settings_gui::value::ValueKind::AttrSet)?;
        let field = crate::structure::attr_path(field)?;
        let pending = edit::PendingEdit {
            file: parent.file.clone(),
            start: parent.byte_start + offset,
            end: parent.byte_start + offset,
            value: format!("\n  {field} = {literal};\n"),
        };
        edit::apply(&[pending], &self.root)?;
        self.reload()
    }

    pub fn remove_child(&mut self, parent_path: &str, child_path: &str) -> Result<(), String> {
        if !self.staged.is_empty() {
            return Err("save or discard staged changes before removing a row".to_string());
        }
        let parent = self
            .record(parent_path)
            .cloned()
            .ok_or_else(|| format!("unknown option path: {parent_path}"))?;
        let parent_segments = parent.path_segments().to_vec();
        let child_segments: Vec<String> = child_path
            .split('.')
            .filter(|segment| !segment.is_empty())
            .map(str::to_string)
            .collect();
        let Some(relative) = child_segments.strip_prefix(parent_segments.as_slice()) else {
            return Err("the row is not inside the selected widget".to_string());
        };
        if relative.is_empty() {
            return Err("the selected widget itself cannot be removed".to_string());
        }

        let kind = nix_settings_gui::value::classify(&parent.value);
        let candidates = match kind {
            nix_settings_gui::value::ValueKind::List => scan_list_elements(&parent),
            _ => scan::scan_value_direct(&parent.value),
        };
        let child = candidates
            .into_iter()
            .find(|candidate| candidate.segments == relative)
            .ok_or_else(|| "cannot locate the row value".to_string())?;
        let start_absolute = parent.byte_start + child.byte_start;
        let end_absolute = parent.byte_start + child.byte_end;

        let parent_widget = crate::render::choose_widget(&parent, None);
        let text = std::fs::read_to_string(&parent.file)
            .map_err(|error| format!("cannot read {}: {error}", parent.file))?;
        let (mut start, mut end) = match nix_settings_gui::value::classify(&parent.value) {
            nix_settings_gui::value::ValueKind::AttrSet => {
                let (assignments, _) =
                    scan::sibling_assignments(&text, start_absolute, end_absolute)
                        .ok_or_else(|| "cannot locate the row assignment".to_string())?;
                let assignment = assignments
                    .iter()
                    .find(|assignment| {
                        assignment.value_start <= start_absolute
                            && assignment.value_end >= end_absolute
                    })
                    .ok_or_else(|| "cannot locate the row assignment".to_string())?;
                (assignment.full_start, assignment.full_end)
            }
            nix_settings_gui::value::ValueKind::List => (start_absolute, end_absolute),
            _ => return Err("the parent value is not an attribute set or list".to_string()),
        };
        while start > 0 && matches!(text.as_bytes()[start - 1], b' ' | b'\t') {
            start -= 1;
        }
        while end < text.len() && matches!(text.as_bytes()[end], b' ' | b'\t' | b'\r') {
            end += 1;
        }
        if end < text.len() && text.as_bytes()[end] == b'\n' {
            end += 1;
        }

        let pending = edit::PendingEdit {
            file: parent.file.clone(),
            start,
            end,
            value: String::new(),
        };
        let mut edits = vec![pending];
        if parent_widget == WidgetKind::Users {
            if let Some(key) = relative.last() {
                if let Some(home) = home_remove_edit(&parent, key) {
                    edits.push(home);
                }
            }
        }
        edit::apply(&edits, &self.root)?;
        self.reload()
    }
}

fn home_users_assignment(text: &str, parent: &Record) -> Option<scan::SiblingAssignment> {
    let (assignments, _) = scan::sibling_assignments(text, parent.byte_start, parent.byte_end)?;
    assignments.into_iter().find(|assignment| {
        assignment.segments.len() == 2
            && matches!(
                assignment.segments[0].as_str(),
                "home-manager" | "homeManager"
            )
            && assignment.segments[1] == "users"
    })
}

fn home_add_edit(parent: &Record, key: &str) -> Option<edit::PendingEdit> {
    let text = std::fs::read_to_string(&parent.file).ok()?;
    let home = home_users_assignment(&text, parent)?;
    if nix_settings_gui::value::classify(&home.value) != nix_settings_gui::value::ValueKind::AttrSet
    {
        return None;
    }
    let offset = closing_offset(&home.value, nix_settings_gui::value::ValueKind::AttrSet).ok()?;
    let version = scan::scan_value_direct(&home.value)
        .into_iter()
        .find_map(|user| {
            scan::scan_value_direct(&user.value)
                .into_iter()
                .find(|field| field.segments == ["home", "stateVersion"])
                .map(|field| field.value)
        })
        .unwrap_or_else(|| "\"25.05\"".to_string());
    let attr = crate::structure::attr_path(key).ok()?;
    Some(edit::PendingEdit {
        file: parent.file.clone(),
        start: home.value_start + offset,
        end: home.value_start + offset,
        value: format!("\n  {attr} = {{ home.stateVersion = {version}; }};\n"),
    })
}

fn home_remove_edit(parent: &Record, key: &str) -> Option<edit::PendingEdit> {
    let text = std::fs::read_to_string(&parent.file).ok()?;
    let home = home_users_assignment(&text, parent)?;
    let child = scan::scan_value_direct(&home.value)
        .into_iter()
        .find(|child| child.segments == [key.to_string()])?;
    let start = home.value_start + child.byte_start;
    let end = home.value_start + child.byte_end;
    let (assignments, _) = scan::sibling_assignments(&text, start, end)?;
    let assignment = assignments
        .iter()
        .filter(|assignment| assignment.value_start <= start && assignment.value_end >= end)
        .min_by_key(|assignment| assignment.value_end - assignment.value_start)?;
    let mut start = assignment.full_start;
    let mut end = assignment.full_end;
    while start > 0 && matches!(text.as_bytes()[start - 1], b' ' | b'\t') {
        start -= 1;
    }
    while end < text.len() && matches!(text.as_bytes()[end], b' ' | b'\t' | b'\r') {
        end += 1;
    }
    if end < text.len() && text.as_bytes()[end] == b'\n' {
        end += 1;
    }
    Some(edit::PendingEdit {
        file: parent.file.clone(),
        start,
        end,
        value: String::new(),
    })
}

fn widget_name(widget: WidgetKind) -> String {
    crate::render::widget_name(widget)
}

/// Offset of the closing `}` or `]` of a composite value, relative to the
/// value text. A new row is inserted just before it.
fn closing_offset(value: &str, kind: nix_settings_gui::value::ValueKind) -> Result<usize, String> {
    use rnix::SyntaxKind;
    let (node_kind, token_kind) = match kind {
        nix_settings_gui::value::ValueKind::AttrSet => {
            (SyntaxKind::NODE_ATTR_SET, SyntaxKind::TOKEN_R_BRACE)
        }
        nix_settings_gui::value::ValueKind::List => {
            (SyntaxKind::NODE_LIST, SyntaxKind::TOKEN_R_BRACK)
        }
        _ => return Err("value is not an attribute set or list".to_string()),
    };
    let parsed = rnix::Root::parse(value);
    let root = parsed.syntax();
    let node = root
        .descendants()
        .find(|node| node.kind() == node_kind)
        .ok_or_else(|| "cannot locate the composite value".to_string())?;
    let token = node
        .children_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| token.kind() == token_kind)
        .ok_or_else(|| "cannot locate the closing delimiter".to_string())?;
    Ok(usize::from(token.text_range().start()))
}

fn fingerprints(scanned: &scan::ScanResult) -> HashMap<String, String> {
    let mut files = HashMap::new();
    for record in scanned.menus.iter().flat_map(|menu| menu.records.iter()) {
        files
            .entry(record.file.clone())
            .or_insert_with(|| file_fingerprint(&record.file));
    }
    files
}

fn file_fingerprint(path: &str) -> String {
    match std::fs::metadata(path) {
        Ok(metadata) => {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or_default();
            format!("{}:{modified}", metadata.len())
        }
        Err(_) => String::new(),
    }
}

fn distinct_files(files: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut files: Vec<String> = files.into_iter().collect();
    files.sort();
    files.dedup();
    files
}

/// Look up a `visibleWhen` governing value, tolerating the `config.` wrapper
/// the scanner can record around annotated module bodies.
fn resolve_dependency<'a>(values: &'a HashMap<String, String>, path: &str) -> Option<&'a str> {
    values
        .get(path)
        .or_else(|| values.get(&format!("config.{path}")))
        .or_else(|| {
            path.strip_prefix("config.")
                .and_then(|rest| values.get(rest))
        })
        .map(String::as_str)
}

fn validate_users(record: &Record, staged: &HashMap<String, String>) -> Option<String> {
    let users = scan::scan_value_direct(&record.value);
    if users.is_empty() {
        return Some("At least one user is required.".to_string());
    }
    let mut names = HashSet::new();
    let mut uids = HashMap::new();
    let mut admin = false;
    for user in &users {
        let name = user.segments.last()?.trim().to_string();
        if !valid_account_name(&name) {
            return Some(format!(
                "User name {name:?} is invalid. Use letters, digits, underscores, dots, and dashes, starting with a letter or underscore."
            ));
        }
        if !names.insert(name.clone()) {
            return Some(format!("User names must be unique; {name} is repeated."));
        }
        let fields = scan::scan_value_direct(&user.value);
        let field = |key: &str| -> Option<String> {
            let path = format!("{}.{}.{}", record.path(), name, key);
            staged.get(&path).cloned().or_else(|| {
                fields
                    .iter()
                    .find(|field| field.segments.len() == 1 && field.segments[0] == key)
                    .map(|field| field.value.clone())
            })
        };
        if let Some(uid) = field("uid").map(|value| value.trim().to_string()) {
            if !uid.is_empty() {
                match uid.parse::<u32>() {
                    Ok(0) | Err(_) => {
                        return Some(format!("UID for {name} must be a positive number."));
                    }
                    Ok(uid) => {
                        if let Some(other) = uids.insert(uid, name.clone()) {
                            return Some(format!("UID {uid} is used by both {other} and {name}."));
                        }
                    }
                }
            }
        }
        if let Some(shell) = field("shell") {
            let shell = shell.trim();
            if !shell.is_empty() && shell != "null" && !shell.starts_with("pkgs.") {
                return Some(format!(
                    "Shell for {name} must be a pkgs.* package expression, for example pkgs.zsh."
                ));
            }
        }
        let normal = field("isNormalUser")
            .map(|value| value.trim() == "true")
            .unwrap_or(false);
        let groups = field("extraGroups")
            .map(|value| {
                nix_settings_gui::value::list_items(&value)
                    .unwrap_or_default()
                    .iter()
                    .map(|item| unquote(item))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let sudo = groups
            .iter()
            .any(|group| group == "wheel" || group == "sudo");
        let password = field("hashedPassword")
            .map(|value| {
                let value = value.trim();
                !value.is_empty() && value != "null" && value != "\"\""
            })
            .unwrap_or(false);
        if normal && sudo && password {
            admin = true;
        }
    }
    if !admin {
        return Some(
            "At least one normal user with sudo privileges and a configured password is required."
                .to_string(),
        );
    }
    None
}

fn valid_account_name(name: &str) -> bool {
    let mut characters = name.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    characters
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '-'))
}

fn unquote(value: &str) -> String {
    let text = value.trim();
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        text[1..text.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else if text.starts_with("''") && text.ends_with("''") && text.len() >= 4 {
        text[2..text.len() - 2].to_string()
    } else {
        text.to_string()
    }
}

fn is_composite_widget(widget: WidgetKind) -> bool {
    matches!(
        widget,
        WidgetKind::Submodule
            | WidgetKind::HorizontalSubmodule
            | WidgetKind::Users
            | WidgetKind::Monitors
            | WidgetKind::Docker
            | WidgetKind::Mounts
            | WidgetKind::Menu
            | WidgetKind::Bar
            | WidgetKind::Dock
            | WidgetKind::GridConfiguration
            | WidgetKind::Plugins
            | WidgetKind::Keybinds
    )
}

/// Composite widgets whose value is one attribute set per row. Their children
/// are the rows themselves, not the flattened leaves of every row.
fn is_row_collection(widget: WidgetKind) -> bool {
    matches!(
        widget,
        WidgetKind::Users
            | WidgetKind::Keybinds
            | WidgetKind::Monitors
            | WidgetKind::Docker
            | WidgetKind::Mounts
            | WidgetKind::Menu
            | WidgetKind::Plugins
            | WidgetKind::GridConfiguration
            | WidgetKind::HorizontalSubmodule
            | WidgetKind::Bar
            | WidgetKind::Dock
    )
}

/// A list of attribute sets, such as a bar section or dock tile list. A list
/// of plain strings or expressions keeps its list editor instead.
fn is_structured_list(record: &Record, widget: WidgetKind) -> bool {
    if widget != WidgetKind::List
        || nix_settings_gui::value::classify(&record.value)
            != nix_settings_gui::value::ValueKind::List
    {
        return false;
    }
    let parsed = rnix::Root::parse(&record.value);
    let root = parsed.syntax();
    root.descendants()
        .find(|node| node.kind() == rnix::SyntaxKind::NODE_LIST)
        .map(|list| {
            list.children().any(|node| {
                nix_settings_gui::value::classify(node.text().to_string().as_str())
                    == nix_settings_gui::value::ValueKind::AttrSet
            })
        })
        .unwrap_or(false)
}

/// Elements of a list value as records, so structured list values can be
/// edited field by field. Annotation scanning never descends into lists; this
/// helper only exposes existing elements, it does not bind `@option` comments.
fn scan_list_elements(record: &Record) -> Vec<Record> {
    use rnix::SyntaxKind;
    let parsed = rnix::Root::parse(&record.value);
    let root = parsed.syntax();
    let Some(list) = root
        .descendants()
        .find(|node| node.kind() == SyntaxKind::NODE_LIST)
    else {
        return Vec::new();
    };
    list.children()
        .enumerate()
        .map(|(index, node)| {
            let range = node.text_range();
            Record {
                segments: vec![format!("[{index}]")],
                option_path: None,
                file: record.file.clone(),
                line: 0,
                col: 0,
                byte_start: usize::from(range.start()),
                byte_end: usize::from(range.end()),
                value: node.text().to_string(),
                wrapper: None,
                origin: record.origin.clone(),
                spec: Default::default(),
                comment_span: None,
            }
        })
        .collect()
}

fn discover_target(root: &str) -> Option<Target> {
    let configs = metadata::configs(root).ok()?;
    if let Some(host) = configs.nixos.first() {
        return Some(Target::Nixos(host.clone()));
    }
    if let Some(user) = configs.home.first() {
        return Some(Target::Home(user.clone()));
    }
    configs.flake_parts.then_some(Target::FlakeParts)
}

fn split_path(path: &str) -> Option<(String, Vec<String>)> {
    let segments: Vec<String> = path
        .split('.')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();
    let (name, parent) = segments.split_last()?;
    Some((name.clone(), parent.to_vec()))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, MutexGuard};

    use super::*;

    static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);
    static PATH_LOCK: Mutex<()> = Mutex::new(());

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "nix-web-gui-session-{label}-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
        ))
    }

    fn fixture_root(label: &str) -> PathBuf {
        let root = temp_path(label);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("modules")).unwrap();
        root
    }

    fn write_module(root: &Path, name: &str, body: &str) {
        std::fs::write(root.join("modules").join(name), body).unwrap();
    }

    fn plain_root() -> String {
        format!(
            "{}/../tests/fixtures/plain-flake",
            env!("CARGO_MANIFEST_DIR")
        )
    }

    fn open(root: &Path) -> SettingsSession {
        SettingsSession::open(root.to_str().unwrap()).unwrap()
    }

    fn cleanup(root: &Path) {
        let _ = std::fs::remove_dir_all(root);
    }

    fn write_executable(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    struct FakeNix {
        dir: PathBuf,
        original: Option<std::ffi::OsString>,
        _lock: MutexGuard<'static, ()>,
    }

    impl FakeNix {
        fn new(nix_body: &str, nixd_body: &str) -> Self {
            let lock = PATH_LOCK.lock().unwrap_or_else(|error| error.into_inner());
            let dir = temp_path("fake-nix");
            std::fs::create_dir_all(&dir).unwrap();
            write_executable(&dir.join("nix"), nix_body);
            write_executable(&dir.join("nixd"), nixd_body);
            let original = std::env::var_os("PATH");
            let mut paths = vec![dir.clone()];
            if let Some(value) = &original {
                paths.extend(std::env::split_paths(value));
            }
            std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
            Self {
                dir,
                original,
                _lock: lock,
            }
        }

        fn configs(configs: &str) -> Self {
            let body = format!(
                "#!/bin/sh\nif [ -n \"$NSG_PRESET_SOURCE\" ]; then\n  printf '%s\\n' '{{\"presets\":[],\"user\":[]}}'\n  exit 0\nfi\nif [ -z \"$NSG_TARGET\" ]; then\n  printf '%s\\n' '{{\"configs\":{configs}}}'\n  exit 0\nfi\nprintf '%s\\n' '{{\"options\":[]}}'\n"
            );
            Self::new(&body, "#!/bin/sh\nexit 1\n")
        }
    }

    impl Drop for FakeNix {
        fn drop(&mut self) {
            match &self.original {
                Some(value) => std::env::set_var("PATH", value),
                None => std::env::remove_var("PATH"),
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    // INVENTORY: session.21.1
    // INVENTORY: session.21.2
    // INVENTORY: session.21.3
    // INVENTORY: session.21.4
    #[test]
    fn hides_files_without_a_menu_block() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-menu-filter-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        std::fs::write(
            root.join("modules/page.nix"),
            "/* @menu displayname = \"Page\"; */\n{ ... }: {\n  /* @option widget = \"text\"; label = \"Name\"; */\n  services.name = \"ok\";\n}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("modules/backend.nix"),
            "{ ... }: {\n  /* @option widget = \"text\"; label = \"Hidden\"; */\n  services.hidden = \"no\";\n}\n",
        )
        .unwrap();
        let session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        assert_eq!(session.menus().len(), 1);
        assert_eq!(session.menus()[0].display_name(), "Page");
        assert!(session.record("services.hidden").is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: session.1.2
    #[test]
    fn opens_and_reloads_a_fixture() {
        let root = format!(
            "{}/../tests/fixtures/plain-flake",
            env!("CARGO_MANIFEST_DIR")
        );
        let mut session = SettingsSession::open(root).unwrap();
        assert!(!session.menus().is_empty());
        session.reload().unwrap();
    }

    // INVENTORY: session.13.1
    #[test]
    fn gate_all_or_nothing_save() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-all-or-nothing-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        let file = root.join("modules/system.nix");
        let original = "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"text\"; label = \"Hostname\"; */\n  networking.hostName = \"ok\";\n}\n";
        std::fs::write(&file, original).unwrap();

        let mut session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        session
            .set("networking.hostName", "\"unterminated")
            .unwrap();
        assert!(session.apply().is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.4.5
    #[test]
    fn sorts_and_deduplicates_staged_files() {
        let files = distinct_files(vec![
            "modules/b.nix".to_string(),
            "modules/a.nix".to_string(),
            "modules/b.nix".to_string(),
        ]);
        assert_eq!(
            files,
            vec!["modules/a.nix".to_string(), "modules/b.nix".to_string()]
        );
    }

    // INVENTORY: session.7.1
    // INVENTORY: session.7.3
    #[test]
    fn describes_submodule_children() {
        let root = format!(
            "{}/../tests/fixtures/plain-flake",
            env!("CARGO_MANIFEST_DIR")
        );
        let mut session = SettingsSession::open(root).unwrap();
        let file = session.menus()[0].file.clone();
        let descriptors = session.describe_page_local(&file).unwrap();
        let parent = descriptors
            .iter()
            .find(|descriptor| descriptor["path"] == "services.example")
            .expect("submodule descriptor");
        let children = parent["children"].as_array().expect("children");
        assert!(children
            .iter()
            .any(|child| child["path"] == "services.example.enable"));
        assert!(session.record("services.example.enable").is_some());

        let table = descriptors
            .iter()
            .find(|descriptor| descriptor["path"] == "services.exampleRows")
            .expect("table descriptor");
        assert_eq!(table["table"]["rows"].as_array().unwrap().len(), 1);
    }

    // INVENTORY: session.11.3
    #[test]
    fn skips_staged_children_hidden_by_their_parent() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-visible-when-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"switch\"; label = \"Enable\"; */\n  services.demo.enable = true;\n  /* @option widget = \"text\"; label = \"Name\"; visibleWhen.path = \"services.demo.enable\"; visibleWhen.equals = true; */\n  services.demo.name = \"keep\";\n}\n",
        )
        .unwrap();

        let mut session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        session.set("services.demo.enable", "false").unwrap();
        session.set("services.demo.name", "\"changed\"").unwrap();
        assert_eq!(session.apply().unwrap(), 1);

        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("services.demo.enable = false;"));
        assert!(saved.contains("services.demo.name = \"keep\";"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: session.12.1
    // INVENTORY: session.12.3
    #[test]
    fn rejects_saving_over_a_file_changed_on_disk() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-stale-file-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"text\"; label = \"Hostname\"; */\n  networking.hostName = \"before\";\n}\n",
        )
        .unwrap();

        let mut session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        session.set("networking.hostName", "\"mine\"").unwrap();
        std::fs::write(
            &file,
            "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"text\"; label = \"Hostname\"; */\n  networking.hostName = \"changed externally\";\n}\n",
        )
        .unwrap();

        let error = session.apply().unwrap_err();
        assert!(error.contains("changed on disk"), "{error}");
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .contains("changed externally"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: session.15.1
    // INVENTORY: session.15.2
    // INVENTORY: session.18.1
    #[test]
    fn adds_and_removes_composite_rows() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-structure-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"users\"; label = \"Users\"; */\n  users.users = {\n    alice = { isNormalUser = true; };\n  };\n  /* @option widget = \"keybinds\"; label = \"Binds\"; */\n  keybinds = {\n    reload = { modifier = [ \"Mod4\" ]; keys = [ \"r\" ]; };\n  };\n  home-manager.users = {\n    alice = { home.stateVersion = \"24.05\"; };\n  };\n}\n",
        )
        .unwrap();

        let mut session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        session.add_child("users.users", "bob", None, &[]).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("bob ="));
        assert!(saved.matches("bob =").count() >= 2);
        assert!(saved.contains("isNormalUser = true;"));

        session
            .remove_child("users.users", "users.users.bob")
            .unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(!saved.contains("bob ="));
        assert!(saved.contains("alice ="));

        session
            .rename_child("users.users", "users.users.alice", "alicia")
            .unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.matches("alicia =").count() >= 2);
        assert!(!saved.contains("alice ="));

        session
            .add_child("keybinds", "terminal", None, &[])
            .unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("terminal ="));
        assert!(saved.contains("modifier = [ ];"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: session.17.1
    #[test]
    fn adds_a_generated_field_to_an_attribute_set_row() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-field-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"users\"; label = \"Users\"; */\n  users.users = { alice = { isNormalUser = true; }; };\n}\n",
        )
        .unwrap();
        let mut session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        session
            .add_field("users.users.alice", "shell", "pkgs.zsh")
            .unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("shell = pkgs.zsh;"), "{saved}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: session.16.1
    #[test]
    fn adds_a_structured_list_element() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-list-add-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"bar\"; label = \"Bar\"; */\n  bar = {\n    left = [ { id = \"clock\"; } ];\n  };\n}\n",
        )
        .unwrap();
        let mut session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        session
            .add_child(
                "bar.left",
                "battery",
                None,
                &[("enabled".to_string(), "true".to_string())],
            )
            .unwrap();
        session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        session.move_child("bar.left", "bar.left.[1]", -1).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("enabled = true"), "{saved}");
        let battery = saved.find("id = \"battery\"").unwrap();
        let clock = saved.find("id = \"clock\"").unwrap();
        assert!(battery < clock, "{saved}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: session.13.3
    // INVENTORY: session.19.6
    // INVENTORY: session.19.7
    #[test]
    fn validates_the_users_invariant() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-users-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"users\"; label = \"Users\"; */\n  users.users = {\n    alice = {\n      isNormalUser = true;\n      extraGroups = [ \"wheel\" \"networkmanager\" ];\n      hashedPassword = \"$y$abc\";\n    };\n  };\n  /* @option widget = \"text\"; label = \"Hostname\"; */\n  networking.hostName = \"vm\";\n}\n",
        )
        .unwrap();

        let mut session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        assert!(session.record("users.users.alice").is_some());
        session
            .set("users.users.alice.hashedPassword", "null")
            .unwrap();
        let error = session.apply().unwrap_err();
        assert!(error.contains("sudo privileges"), "{error}");
        assert!(std::fs::read_to_string(&file).unwrap().contains("$y$abc"));

        session
            .set("users.users.alice.hashedPassword", "\"$y$ok\"")
            .unwrap();
        session.set("networking.hostName", "\"saved\"").unwrap();
        assert_eq!(session.apply().unwrap(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: session.7.4
    #[test]
    fn describes_structured_list_elements() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-list-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"bar\"; label = \"Bar\"; */\n  bar = {\n    left = [ { id = \"clock\"; } { id = \"battery\"; } ];\n    center = [ \"clock\" ];\n  };\n}\n",
        )
        .unwrap();

        let mut session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        let descriptors = session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        let bar = descriptors
            .iter()
            .find(|descriptor| descriptor["path"] == "bar")
            .expect("bar descriptor");
        assert!(bar["children"].is_array());
        assert!(session.record("bar.left.[0].id").is_some());
        assert!(session.record("bar.left.[1].id").is_some());
        let center = session.record("bar.center").expect("center record");
        assert!(!is_structured_list(center, WidgetKind::List));
        let _ = std::fs::remove_dir_all(root);
    }

    /// Gate: annotations inside lists, map, mkMerge, and `lib.mkIf` bodies stay
    /// invisible. Plain annotated assignments remain visible. A local patch
    /// that adds list or apply-node descent fails here.
    // INVENTORY: session.20.1
    // INVENTORY: session.20.2
    // INVENTORY: session.20.4
    // INVENTORY: session.20.5
    // INVENTORY: session.20.6
    #[test]
    fn gate_limitation_no_list_descent() {
        let root = format!(
            "{}/../tests/fixtures/limitations",
            env!("CARGO_MANIFEST_DIR")
        );
        let session = SettingsSession::open(root).unwrap();
        let paths: Vec<String> = session.records().map(|record| record.path()).collect();
        assert!(!paths.iter().any(|path| path == "networking.hostName"));
        assert!(!paths.iter().any(|path| path == "networking.domain"));
        assert!(!paths.iter().any(|path| path == "time.timeZone"));
        assert!(paths.iter().any(|path| path == "i18n.defaultLocale"));
    }

    fn open_error(root: &str) -> String {
        match SettingsSession::open(root) {
            Ok(_) => panic!("expected open to fail for {root}"),
            Err(error) => error,
        }
    }

    // INVENTORY: session.1.1
    #[test]
    fn open_rejects_a_missing_root() {
        let root = temp_path("missing-root");
        let _ = std::fs::remove_dir_all(&root);
        let path = root.to_str().unwrap();
        let error = open_error(path);
        assert!(error.contains(path), "{error}");
    }

    // INVENTORY: session.1.3
    #[test]
    fn open_records_file_fingerprints() {
        let root = fixture_root("fingerprints");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        write_module(
            &root,
            "boot.nix",
            "/* @menu displayname = \"Boot\"; */\n{ ... }: {\n  /* @option widget = \"switch\"; */\n  boot.loader.enable = true;\n}\n",
        );
        let session = open(&root);
        assert_eq!(session.file_fingerprints.len(), 2);
        for (file, fingerprint) in &session.file_fingerprints {
            let metadata = std::fs::metadata(file).unwrap();
            assert!(metadata.len() > 0);
            assert!(
                fingerprint.starts_with(&format!("{}:", metadata.len())),
                "{file}: {fingerprint}"
            );
        }
        cleanup(&root);
    }

    // INVENTORY: session.1.4
    #[test]
    fn unknown_paths_are_not_addressable() {
        let root = fixture_root("unknown-path");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        let mut session = open(&root);
        assert!(session.record("services.nope.missing").is_none());
        let error = session.set("services.nope.missing", "true").unwrap_err();
        assert!(error.contains("unknown option path"), "{error}");
        assert!(session.staged().is_empty());
        cleanup(&root);
    }

    // INVENTORY: session.1.5
    #[test]
    fn open_rejects_a_file_root() {
        let file = format!("{}/flake.nix", plain_root());
        let error = open_error(&file);
        assert!(error.contains("cannot read"), "{error}");
        assert!(error.contains("flake.nix"), "{error}");
    }

    // INVENTORY: session.2.1
    #[test]
    fn reload_picks_up_a_value_changed_on_disk() {
        let root = fixture_root("reload-value");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"old\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"new\";\n}\n",
        )
        .unwrap();
        session.reload().unwrap();
        assert_eq!(
            session.record("networking.hostName").unwrap().value,
            "\"new\""
        );
        cleanup(&root);
    }

    // INVENTORY: session.2.2
    #[test]
    fn reload_clears_the_target_and_descriptor_caches() {
        let root = fixture_root("reload-caches");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; label = \"First\"; */\n  networking.hostName = \"nixos\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        let page = file.display().to_string();
        let first = session.describe_page_local(&page).unwrap();
        assert_eq!(first[0]["label"], "First");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; label = \"Second\"; */\n  networking.hostName = \"nixos\";\n}\n",
        )
        .unwrap();
        session.reload().unwrap();
        assert!(session.descriptors.is_empty());
        assert!(!session.target_checked);
        let second = session.describe_page_local(&page).unwrap();
        assert_eq!(second[0]["label"], "Second");
        cleanup(&root);
    }

    // INVENTORY: session.2.3
    #[test]
    fn reload_keeps_the_staged_edits() {
        let root = fixture_root("reload-staged");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        let mut session = open(&root);
        session.set("networking.hostName", "\"staged\"").unwrap();
        session.reload().unwrap();
        assert_eq!(
            session
                .staged()
                .get("networking.hostName")
                .map(String::as_str),
            Some("\"staged\"")
        );
        cleanup(&root);
    }

    // INVENTORY: session.2.4
    #[test]
    fn a_failed_reload_leaves_the_previous_scan_intact() {
        let root = fixture_root("reload-failure");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        let mut session = open(&root);
        assert!(session.record("networking.hostName").is_some());
        session.root = temp_path("reload-failure-gone")
            .to_string_lossy()
            .into_owned();
        assert!(session.reload().is_err());
        assert_eq!(session.menus().len(), 1);
        assert!(session.record("networking.hostName").is_some());
        cleanup(&root);
    }

    // INVENTORY: session.3.1
    #[test]
    fn discard_clears_every_staged_value() {
        let root = fixture_root("discard-all");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n  /* @option widget = \"text\"; */\n  networking.domain = \"example\";\n}\n",
        );
        let mut session = open(&root);
        session.set("networking.hostName", "\"one\"").unwrap();
        session.set("networking.domain", "\"two\"").unwrap();
        session.discard().unwrap();
        assert!(session.staged().is_empty());
        cleanup(&root);
    }

    // INVENTORY: session.3.2
    #[test]
    fn discard_rescans_the_root_and_restores_scanned_values() {
        let root = fixture_root("discard-rescan");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"disk\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session.set("networking.hostName", "\"staged\"").unwrap();
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"rescan\";\n}\n",
        )
        .unwrap();
        session.discard().unwrap();
        assert_eq!(
            session.record("networking.hostName").unwrap().value,
            "\"rescan\""
        );
        cleanup(&root);
    }

    // INVENTORY: session.3.3
    #[test]
    fn discard_after_a_reload_leaves_the_staged_map_empty() {
        let root = fixture_root("discard-reload");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"disk\";\n}\n",
        );
        let mut session = open(&root);
        session.set("networking.hostName", "\"staged\"").unwrap();
        session.reload().unwrap();
        session.discard().unwrap();
        assert!(session.staged().is_empty());
        assert_eq!(
            session.record("networking.hostName").unwrap().value,
            "\"disk\""
        );
        cleanup(&root);
    }

    // INVENTORY: session.4.1
    #[test]
    fn menus_filtered_without_a_host_returns_every_menu() {
        let root = fixture_root("filter-all");
        write_module(
            &root,
            "one.nix",
            "/* @menu displayname = \"One\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  one.value = \"1\";\n}\n",
        );
        write_module(
            &root,
            "two.nix",
            "/* @menu displayname = \"Two\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  two.value = \"2\";\n}\n",
        );
        let session = open(&root);
        assert_eq!(session.menus().len(), 2);
        assert_eq!(session.menus_filtered(None).len(), 2);
        cleanup(&root);
    }

    fn host_fixture(label: &str) -> PathBuf {
        let root = fixture_root(label);
        write_module(
            &root,
            "alpha.nix",
            "/* @menu displayname = \"Alpha\"; */\n{ self, ... }: {\n  flake.modules.nixos.alphaModule = { ... }: {\n    /* @option widget = \"text\"; */\n    alpha.one = \"a\";\n  };\n  flake.nixosConfigurations.alpha = { modules = [ self.modules.nixos.alphaModule ]; };\n}\n",
        );
        write_module(
            &root,
            "beta.nix",
            "/* @menu displayname = \"Beta\"; */\n{ self, ... }: {\n  flake.modules.nixos.betaModule = { ... }: {\n    /* @option widget = \"text\"; */\n    beta.one = \"b\";\n  };\n  flake.nixosConfigurations.beta = { modules = [ self.modules.nixos.betaModule ]; };\n}\n",
        );
        root
    }

    // INVENTORY: session.4.2
    #[test]
    fn menus_filtered_follows_the_host_import_graph() {
        let root = host_fixture("filter-host");
        let session = open(&root);
        let alpha: Vec<String> = session
            .menus_filtered(Some("alpha"))
            .iter()
            .map(|menu| menu.display_name())
            .collect();
        assert_eq!(alpha, vec!["Alpha".to_string()]);
        let beta: Vec<String> = session
            .menus_filtered(Some("beta"))
            .iter()
            .map(|menu| menu.display_name())
            .collect();
        assert_eq!(beta, vec!["Beta"]);
        cleanup(&root);
    }

    // INVENTORY: session.4.3
    #[test]
    fn hosts_returns_the_target_hosts_from_the_scan() {
        let root = fixture_root("hosts");
        write_module(
            &root,
            "targets.nix",
            "{ ... }: {\n  flake.nixosConfigurations.alpha = { };\n  flake.nixosConfigurations.beta = { };\n}\n",
        );
        let session = open(&root);
        assert_eq!(session.hosts(), vec!["alpha", "beta"]);
        cleanup(&root);
    }

    // INVENTORY: session.4.4
    // conflict: an origin-only menu falls open for an unknown host; menus with
    // an explicit systems restriction are the ones rejected here.
    #[test]
    fn an_unknown_host_returns_an_empty_menu_list() {
        let root = fixture_root("filter-unknown");
        write_module(
            &root,
            "one.nix",
            "/* @menu displayname = \"One\"; systems = [ \"alpha\" ]; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  one.value = \"1\";\n}\n",
        );
        write_module(
            &root,
            "two.nix",
            "/* @menu displayname = \"Two\"; systems = [ \"beta\" ]; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  two.value = \"2\";\n}\n",
        );
        let session = open(&root);
        assert!(session.menus_filtered(Some("no-such-host")).is_empty());
        cleanup(&root);
    }

    // INVENTORY: session.5.1
    #[test]
    fn describing_an_unknown_page_returns_unknown_page() {
        let root = fixture_root("unknown-page");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        let mut session = open(&root);
        let error = session
            .describe_page_local("/tmp/not-a-page.nix")
            .unwrap_err();
        assert!(error.contains("unknown page"), "{error}");
        cleanup(&root);
    }

    fn assert_control_fields(descriptor: &Value) {
        for field in [
            "path", "file", "value", "widget", "choices", "readonly", "type", "depth",
        ] {
            assert!(
                descriptor.get(field).is_some(),
                "missing {field}: {descriptor}"
            );
        }
        if let Some(children) = descriptor["children"].as_array() {
            for child in children {
                assert_control_fields(child);
            }
        }
    }

    // INVENTORY: session.5.2
    #[test]
    fn every_control_carries_the_full_descriptor_shape() {
        let options = r#"{"options":[{"name":"hostName","path":"networking.hostName","segments":["networking","hostName"],"type":"string","description":"","read_only":false,"visible":true,"internal":false,"set":true,"has_children":false},{"name":"sub","path":"networking.sub","segments":["networking","sub"],"type":"attribute set","description":"","read_only":false,"visible":true,"internal":false,"set":true,"has_children":true},{"name":"enable","path":"networking.sub.enable","segments":["networking","sub","enable"],"type":"bool","description":"","read_only":false,"visible":true,"internal":false,"set":true,"has_children":false},{"name":"name","path":"networking.sub.name","segments":["networking","sub","name"],"type":"string","description":"","read_only":false,"visible":true,"internal":false,"set":true,"has_children":false}]}"#;
        let body = format!(
            "#!/bin/sh\nif [ -n \"$NSG_PRESET_SOURCE\" ]; then\n  printf '%s\\n' '{{\"presets\":[],\"user\":[]}}'\n  exit 0\nfi\nif [ -z \"$NSG_TARGET\" ]; then\n  printf '%s\\n' '{{\"configs\":{{\"nixos\":[\"demo\"],\"home\":[],\"darwin\":[],\"flake_parts\":false}}}}'\n  exit 0\nfi\nprintf '%s\\n' '{options}'\n"
        );
        let _fake = FakeNix::new(&body, "#!/bin/sh\nexit 1\n");
        let root = fixture_root("descriptor-shape");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n  /* @option widget = \"submodule\"; */\n  networking.sub = {\n    /* @option widget = \"switch\"; */\n    enable = true;\n    /* @option widget = \"text\"; */\n    name = \"nested\";\n  };\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        let descriptors = session.describe_page(&file.display().to_string()).unwrap();
        assert_eq!(descriptors.len(), 2);
        for descriptor in &descriptors {
            assert_control_fields(descriptor);
            assert_eq!(descriptor["depth"], 0);
        }
        cleanup(&root);
    }

    // INVENTORY: session.5.3
    #[test]
    fn a_record_without_a_label_falls_back_to_the_last_segment() {
        let root = fixture_root("label-fallback");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        let descriptors = session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        assert_eq!(descriptors[0]["label"], "hostName");
        cleanup(&root);
    }

    // INVENTORY: session.5.4
    #[test]
    fn repeated_describe_calls_return_the_cached_descriptor() {
        let root = fixture_root("describe-cache");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; label = \"First\"; */\n  networking.hostName = \"nixos\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        let page = file.display().to_string();
        assert_eq!(
            session.describe_page_local(&page).unwrap()[0]["label"],
            "First"
        );
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; label = \"Second\"; */\n  networking.hostName = \"nixos\";\n}\n",
        )
        .unwrap();
        assert_eq!(
            session.describe_page_local(&page).unwrap()[0]["label"],
            "First"
        );
        session.reload().unwrap();
        assert_eq!(
            session.describe_page_local(&page).unwrap()[0]["label"],
            "Second"
        );
        cleanup(&root);
    }

    // INVENTORY: session.5.5
    #[test]
    fn local_describe_does_not_run_nixd_or_eval() {
        let root = fixture_root("describe-local");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        )
        .unwrap();
        let nix_marker = root.join("nix-called");
        let nixd_marker = root.join("nixd-called");
        let nix_body = format!("#!/bin/sh\ntouch {}\nexit 1\n", nix_marker.display());
        let nixd_body = format!("#!/bin/sh\ntouch {}\nexit 1\n", nixd_marker.display());
        let _fake = FakeNix::new(&nix_body, &nixd_body);
        let mut session = open(&root);
        let descriptors = session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        assert_eq!(descriptors[0]["path"], "networking.hostName");
        assert!(!nix_marker.exists());
        assert!(!nixd_marker.exists());
        cleanup(&root);
    }

    // INVENTORY: session.6.1
    #[test]
    fn target_prefers_nixos() {
        let _fake =
            FakeNix::configs(r#"{"nixos":["host"],"home":[],"darwin":[],"flake_parts":false}"#);
        let root = fixture_root("target-nixos");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        let mut session = open(&root);
        assert_eq!(session.target(), Some(Target::Nixos("host".to_string())));
        cleanup(&root);
    }

    // INVENTORY: session.6.2
    #[test]
    fn target_selects_home_without_a_nixos_configuration() {
        let _fake =
            FakeNix::configs(r#"{"nixos":[],"home":["user"],"darwin":[],"flake_parts":true}"#);
        let root = fixture_root("target-home");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        let mut session = open(&root);
        assert_eq!(session.target(), Some(Target::Home("user".to_string())));
        cleanup(&root);
    }

    // INVENTORY: session.6.3
    #[test]
    fn target_selects_flake_parts_without_configurations() {
        let _fake = FakeNix::configs(r#"{"nixos":[],"home":[],"darwin":[],"flake_parts":true}"#);
        let root = fixture_root("target-parts");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        let mut session = open(&root);
        assert_eq!(session.target(), Some(Target::FlakeParts));
        cleanup(&root);
    }

    // INVENTORY: session.6.4
    #[test]
    fn target_is_none_without_a_recognizable_configuration() {
        let _fake = FakeNix::configs(r#"{"nixos":[],"home":[],"darwin":[],"flake_parts":false}"#);
        let root = fixture_root("target-none");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        let mut session = open(&root);
        assert_eq!(session.target(), None);
        cleanup(&root);
    }

    // INVENTORY: session.7.2
    #[test]
    fn expansion_stops_before_depth_seven() {
        let root = fixture_root("depth-limit");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"submodule\"; */\n  a = {\n    /* @option widget = \"submodule\"; */\n    b = {\n      /* @option widget = \"submodule\"; */\n      c = {\n        /* @option widget = \"submodule\"; */\n        d = {\n          /* @option widget = \"submodule\"; */\n          e = {\n            /* @option widget = \"submodule\"; */\n            f = {\n              /* @option widget = \"submodule\"; */\n              g = { h = \"deep\"; };\n            };\n          };\n        };\n      };\n    };\n  };\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        let descriptors = session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        let mut depths = Vec::new();
        fn collect(value: &Value, depths: &mut Vec<u64>) {
            depths.push(value["depth"].as_u64().unwrap());
            if let Some(children) = value["children"].as_array() {
                for child in children {
                    collect(child, depths);
                }
            }
        }
        collect(&descriptors[0], &mut depths);
        assert!(depths.contains(&6), "{depths:?}");
        assert!(depths.iter().all(|depth| *depth < 7), "{depths:?}");
        assert!(session.record("a.b.c.d.e.f.g").is_some());
        assert!(session.record("a.b.c.d.e.f.g.h").is_none());
        cleanup(&root);
    }

    // INVENTORY: session.7.5
    #[test]
    fn a_composite_without_children_omits_the_children_array() {
        let root = fixture_root("empty-composite");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"submodule\"; */\n  a = { };\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        let descriptors = session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        assert!(descriptors[0].get("children").is_none());
        cleanup(&root);
    }

    fn facter_root(label: &str, extra: &str) -> PathBuf {
        let root = fixture_root(label);
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            format!(
                "/* @menu displayname = \"Hardware\"; */\n{{ ... }}: {{\n  /* @option widget = \"facter\"; {extra} */\n  ojuny.hardware.profile = \"auto\";\n}}\n"
            ),
        )
        .unwrap();
        root
    }

    fn facter_choices(root: &Path) -> Vec<String> {
        let mut session = open(root);
        let file = root.join("modules/system.nix");
        let descriptors = session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        descriptors[0]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|choice| choice.as_str().unwrap().to_string())
            .collect()
    }

    const TEST_CATALOG: &str = r#"{"profiles":[{"vendor":"test","pattern":"a","profile":"laptop"},{"vendor":"test","pattern":"b","profile":"desktop"}]}"#;

    // INVENTORY: session.8.1
    // conflict: the shared facter fallback prepends "auto" before the catalog
    // entries, so the catalog is not the entire choice list.
    #[test]
    fn a_valid_profile_catalog_supplies_the_facter_choices() {
        let root = facter_root("facter-catalog", "profileCatalog = \"catalog.json\";");
        std::fs::write(root.join("catalog.json"), TEST_CATALOG).unwrap();
        let choices = facter_choices(&root);
        assert!(choices.contains(&"laptop".to_string()), "{choices:?}");
        assert!(choices.contains(&"desktop".to_string()), "{choices:?}");
        assert!(!choices.contains(&"apple-macbook-pro".to_string()));
        cleanup(&root);
    }

    // INVENTORY: session.8.2
    #[test]
    fn a_missing_or_malformed_catalog_falls_back_to_the_builtin() {
        let missing = facter_root("facter-missing", "");
        let choices = facter_choices(&missing);
        assert!(choices.contains(&"apple-macbook-pro".to_string()));
        cleanup(&missing);

        let malformed = facter_root("facter-malformed", "profileCatalog = \"catalog.json\";");
        std::fs::write(malformed.join("catalog.json"), "{not json").unwrap();
        let choices = facter_choices(&malformed);
        assert!(choices.contains(&"apple-macbook-pro".to_string()));
        cleanup(&malformed);
    }

    // INVENTORY: session.8.3
    #[test]
    fn a_catalog_outside_the_root_is_ignored() {
        let outside = temp_path("outside-catalog.json");
        std::fs::write(
            &outside,
            r#"{"profiles":[{"vendor":"test","pattern":"a","profile":"outside-only"}]}"#,
        )
        .unwrap();
        let extra = format!("profileCatalog = {:?};", outside.display().to_string());
        let root = facter_root("facter-outside", &extra);
        let choices = facter_choices(&root);
        assert!(!choices.contains(&"outside-only".to_string()));
        assert!(choices.contains(&"apple-macbook-pro".to_string()));
        let _ = std::fs::remove_file(outside);
        cleanup(&root);
    }

    // INVENTORY: session.8.4
    #[test]
    fn auto_is_prepended_when_the_record_declares_no_choices() {
        let root = facter_root("facter-auto", "profileCatalog = \"catalog.json\";");
        std::fs::write(root.join("catalog.json"), TEST_CATALOG).unwrap();
        let choices = facter_choices(&root);
        assert_eq!(choices.first().map(String::as_str), Some("auto"));
        cleanup(&root);
    }

    // INVENTORY: session.8.5
    #[test]
    fn explicit_choices_suppress_the_catalog_lookup() {
        let root = facter_root(
            "facter-explicit",
            "choices = [ \"only\" ]; profileCatalog = \"catalog.json\";",
        );
        std::fs::write(root.join("catalog.json"), TEST_CATALOG).unwrap();
        assert_eq!(facter_choices(&root), vec!["only".to_string()]);
        cleanup(&root);
    }

    fn wallpaper_root(label: &str, extra: &str) -> PathBuf {
        let root = fixture_root(label);
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            format!(
                "/* @menu displayname = \"Wallpaper\"; */\n{{ ... }}: {{\n  /* @option widget = \"wallpaper\"; presetOption = \"desktop.ojuny.wallpaper\"; {extra} */\n  desktop.ojuny.wallpaper = \"/tmp/wall.png\";\n}}\n"
            ),
        )
        .unwrap();
        root
    }

    // INVENTORY: session.9.1
    #[test]
    fn a_wallpaper_without_a_preset_source_is_rejected() {
        let root = wallpaper_root("wallpaper-no-source", "");
        let mut session = open(&root);
        let error = session
            .wallpaper_presets("desktop.ojuny.wallpaper")
            .unwrap_err();
        assert_eq!(error, "this wallpaper option has no preset source");
        cleanup(&root);
    }

    // INVENTORY: session.9.2
    #[test]
    fn a_wallpaper_without_a_target_reports_no_target() {
        let _fake = FakeNix::configs(r#"{"nixos":[],"home":[],"darwin":[],"flake_parts":false}"#);
        let root = wallpaper_root("wallpaper-no-target", "presetSource = \"ojuny-desktop\";");
        let mut session = open(&root);
        let error = session
            .wallpaper_presets("desktop.ojuny.wallpaper")
            .unwrap_err();
        assert_eq!(error, "no NixOS or Home Manager target found");
        cleanup(&root);
    }

    fn wallpaper_fake(wallpaper: &str) -> FakeNix {
        let body = format!(
            "#!/bin/sh\nif [ -n \"$NSG_PRESET_SOURCE\" ]; then\n{wallpaper}\n  exit 0\nfi\nprintf '%s\\n' '{{\"configs\":{{\"nixos\":[\"host\"],\"home\":[],\"darwin\":[],\"flake_parts\":false}}}}'\n"
        );
        FakeNix::new(&body, "#!/bin/sh\nexit 1\n")
    }

    // INVENTORY: session.9.3
    #[test]
    fn presets_from_the_eval_and_user_files_are_combined() {
        let _fake = wallpaper_fake(
            "  printf '%s\\n' '{\"presets\":[{\"name\":\"eval-one\",\"label\":\"Eval\",\"path\":\"/e\"}],\"user\":[{\"name\":\"user-one\",\"label\":\"User\",\"path\":\"/u\"}]}'",
        );
        let root = wallpaper_root("wallpaper-combined", "presetSource = \"ojuny-desktop\";");
        let mut session = open(&root);
        let presets = session
            .wallpaper_presets("desktop.ojuny.wallpaper")
            .unwrap();
        let names: Vec<&str> = presets.iter().map(|preset| preset.name.as_str()).collect();
        assert!(names.contains(&"eval-one"), "{names:?}");
        assert!(names.contains(&"user-one"), "{names:?}");
        cleanup(&root);
    }

    // INVENTORY: session.9.4
    #[test]
    fn a_wallpaper_eval_failure_is_returned_as_the_error_text() {
        let _fake = wallpaper_fake("  echo 'preset exploded' >&2\n  exit 1");
        let root = wallpaper_root("wallpaper-failure", "presetSource = \"ojuny-desktop\";");
        let mut session = open(&root);
        let error = session
            .wallpaper_presets("desktop.ojuny.wallpaper")
            .unwrap_err();
        assert!(error.contains("preset exploded"), "{error}");
        cleanup(&root);
    }

    // INVENTORY: session.9.5
    #[test]
    fn preset_option_is_passed_to_the_wallpaper_eval() {
        let _fake = wallpaper_fake(
            "  printf '{\"presets\":[{\"name\":\"%s\",\"label\":\"%s\",\"path\":\"/p\"}],\"user\":[]}\\n' \"$NSG_PRESET_OPTION\" \"$NSG_PRESET_OPTION\"",
        );
        let root = wallpaper_root(
            "wallpaper-option",
            "presetSource = \"ojuny-desktop\"; presetOption = \"laptop\";",
        );
        let mut session = open(&root);
        let presets = session
            .wallpaper_presets("desktop.ojuny.wallpaper")
            .unwrap();
        assert_eq!(presets[0].name, "laptop");
        cleanup(&root);
    }

    fn staging_root(label: &str) -> PathBuf {
        let root = fixture_root(label);
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n  /* @option widget = \"text\"; */\n  networking.domain = \"example\";\n}\n",
        );
        root
    }

    // INVENTORY: session.10.1
    #[test]
    fn set_with_an_unknown_path_is_rejected() {
        let root = staging_root("set-unknown");
        let mut session = open(&root);
        let error = session.set("services.nope.missing", "true").unwrap_err();
        assert!(error.contains("unknown option path"), "{error}");
        assert!(session.staged().is_empty());
        cleanup(&root);
    }

    // INVENTORY: session.10.2
    #[test]
    fn set_overwrites_a_previous_staged_value() {
        let root = staging_root("set-overwrite");
        let mut session = open(&root);
        session.set("networking.hostName", "\"one\"").unwrap();
        session.set("networking.hostName", "\"two\"").unwrap();
        assert_eq!(session.staged().len(), 1);
        assert_eq!(
            session
                .staged()
                .get("networking.hostName")
                .map(String::as_str),
            Some("\"two\"")
        );
        cleanup(&root);
    }

    // INVENTORY: session.10.3
    #[test]
    fn reset_reports_whether_an_edit_was_staged() {
        let root = staging_root("reset-bool");
        let mut session = open(&root);
        session.set("networking.hostName", "\"one\"").unwrap();
        assert!(session.reset("networking.hostName"));
        assert!(!session.reset("networking.hostName"));
        cleanup(&root);
    }

    // INVENTORY: session.10.4
    #[test]
    fn reset_removes_only_the_named_path() {
        let root = staging_root("reset-one");
        let mut session = open(&root);
        session.set("networking.hostName", "\"one\"").unwrap();
        session.set("networking.domain", "\"two\"").unwrap();
        assert!(session.reset("networking.hostName"));
        assert!(!session.staged().contains_key("networking.hostName"));
        assert!(session.staged().contains_key("networking.domain"));
        cleanup(&root);
    }

    // INVENTORY: session.10.5
    #[test]
    fn staged_returns_the_current_path_to_literal_map() {
        let root = staging_root("staged-map");
        let mut session = open(&root);
        session.set("networking.hostName", "\"one\"").unwrap();
        session.set("networking.domain", "\"two\"").unwrap();
        assert_eq!(session.staged().len(), 2);
        assert_eq!(
            session
                .staged()
                .get("networking.hostName")
                .map(String::as_str),
            Some("\"one\"")
        );
        assert_eq!(
            session
                .staged()
                .get("networking.domain")
                .map(String::as_str),
            Some("\"two\"")
        );
        cleanup(&root);
    }

    // INVENTORY: session.11.1
    #[test]
    fn a_readonly_records_staged_value_is_skipped() {
        let root = fixture_root("readonly-skip");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; readonly = true; */\n  services.readonly = \"keep\";\n  /* @option widget = \"text\"; */\n  services.normal = \"old\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session.set("services.readonly", "\"changed\"").unwrap();
        session.set("services.normal", "\"new\"").unwrap();
        assert_eq!(session.apply().unwrap(), 1);
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("services.readonly = \"keep\";"), "{saved}");
        assert!(saved.contains("services.normal = \"new\";"), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.11.2
    #[test]
    fn a_staged_child_under_a_disabled_ancestor_is_skipped() {
        let root = fixture_root("disabled-skip");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"submodule\"; disabledFeatures = [ \"width\" ]; */\n  display = {\n    /* @option widget = \"spin\"; */\n    width = 100;\n    /* @option widget = \"spin\"; */\n    height = 200;\n  };\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        session.set("display.width", "300").unwrap();
        session.set("display.height", "400").unwrap();
        session.apply().unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("width = 100;"), "{saved}");
        assert!(saved.contains("height = 400;"), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.11.4
    #[test]
    fn a_config_prefixed_visible_when_dependency_still_resolves() {
        let root = fixture_root("visible-config-prefix");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"switch\"; */\n  services.foo.enable = false;\n  /* @option widget = \"text\"; visibleWhen.path = \"config.services.foo.enable\"; visibleWhen.equals = true; */\n  services.foo.name = \"old\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session.set("services.foo.enable", "true").unwrap();
        session.set("services.foo.name", "\"new\"").unwrap();
        session.apply().unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("services.foo.name = \"new\";"), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.11.5
    #[test]
    fn a_staged_child_with_a_true_gate_is_written() {
        let root = fixture_root("visible-true");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"switch\"; */\n  services.foo.enable = true;\n  /* @option widget = \"text\"; visibleWhen.path = \"services.foo.enable\"; visibleWhen.equals = true; */\n  services.foo.name = \"old\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session.set("services.foo.name", "\"new\"").unwrap();
        session.apply().unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("services.foo.name = \"new\";"), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.11.6
    #[test]
    fn enabling_a_parent_and_child_in_the_same_save_writes_both() {
        let root = fixture_root("visible-same-save");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"switch\"; */\n  services.foo.enable = false;\n  /* @option widget = \"text\"; visibleWhen.path = \"services.foo.enable\"; visibleWhen.equals = true; */\n  services.foo.name = \"old\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session.set("services.foo.enable", "true").unwrap();
        session.set("services.foo.name", "\"new\"").unwrap();
        session.apply().unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("services.foo.enable = true;"), "{saved}");
        assert!(saved.contains("services.foo.name = \"new\";"), "{saved}");
        cleanup(&root);
    }

    fn three_file_root(label: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let root = fixture_root(label);
        let entries = [
            ("a", "networking.hostName", "\"a\""),
            ("b", "networking.domain", "\"b\""),
            ("c", "time.timeZone", "\"c\""),
        ];
        let mut files = Vec::new();
        for (name, path, value) in entries {
            let file = root.join(format!("modules/{name}.nix"));
            std::fs::write(
                &file,
                format!(
                    "/* @menu displayname = \"{name}\"; */\n{{ ... }}: {{\n  /* @option widget = \"text\"; */\n  {path} = {value};\n}}\n"
                ),
            )
            .unwrap();
            files.push(file);
        }
        (root, files[0].clone(), files[1].clone(), files[2].clone())
    }

    // INVENTORY: session.12.2
    #[test]
    fn the_stale_file_error_names_each_conflict_sorted_by_path() {
        let (root, first, second, third) = three_file_root("stale-three");
        let mut session = open(&root);
        session.set("networking.hostName", "\"mine\"").unwrap();
        session.set("networking.domain", "\"mine\"").unwrap();
        session.set("time.timeZone", "\"mine\"").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(
            &first,
            "/* @menu displayname = \"a\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"changed\";\n}\n",
        )
        .unwrap();
        std::fs::write(
            &third,
            "/* @menu displayname = \"c\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  time.timeZone = \"changed\";\n}\n",
        )
        .unwrap();
        let error = session.apply().unwrap_err();
        let first_text = first.display().to_string();
        let second_text = second.display().to_string();
        let third_text = third.display().to_string();
        let first_at = error.find(&first_text).expect("first conflict named");
        let third_at = error.find(&third_text).expect("third conflict named");
        assert!(first_at < third_at, "{error}");
        assert!(!error.contains(&second_text), "{error}");
        cleanup(&root);
    }

    // INVENTORY: session.12.4
    #[test]
    fn an_unchanged_file_passes_the_fingerprint_check() {
        let root = staging_root("stale-clean");
        let mut session = open(&root);
        session.set("networking.hostName", "\"saved\"").unwrap();
        assert_eq!(session.apply().unwrap(), 1);
        assert_eq!(
            session.record("networking.hostName").unwrap().value,
            "\"saved\""
        );
        cleanup(&root);
    }

    // INVENTORY: session.12.5
    #[test]
    fn a_same_size_file_with_a_new_mtime_is_still_detected() {
        let root = fixture_root("stale-same-size");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"before\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session.set("networking.hostName", "\"mine\"").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(
            &file,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"afterx\";\n}\n",
        )
        .unwrap();
        let error = session.apply().unwrap_err();
        assert!(error.contains("changed on disk"), "{error}");
        cleanup(&root);
    }

    fn package_nixd_script() -> &'static str {
        r#"#!/usr/bin/env python3
import json
import sys

def read_message():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            break
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":", 1)[1])
    return json.loads(sys.stdin.buffer.read(length))

def write_message(message):
    body = json.dumps(message).encode()
    sys.stdout.buffer.write(b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    sys.stdout.buffer.flush()

while True:
    message = read_message()
    if message is None:
        break
    method = message.get("method")
    if method == "initialize" and "id" in message:
        write_message({"jsonrpc": "2.0", "id": message["id"], "result": {"capabilities": {}}})
    elif method == "textDocument/didOpen":
        uri = message["params"]["textDocument"]["uri"]
        write_message({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"textDocument": {"uri": uri}, "diagnostics": [{"message": "package does not exist"}]}})
    elif "id" in message:
        write_message({"jsonrpc": "2.0", "id": message["id"], "result": None})
"#
    }

    // INVENTORY: session.13.2
    #[test]
    fn a_package_diagnostic_aborts_the_whole_save() {
        let _fake = FakeNix::new("#!/bin/sh\nexit 1\n", package_nixd_script());
        let root = fixture_root("package-diagnostic");
        let packages = root.join("modules/packages.nix");
        let system = root.join("modules/system.nix");
        std::fs::write(
            &packages,
            "/* @menu displayname = \"Packages\"; */\n{ ... }: {\n  /* @option widget = \"package\"; */\n  environment.systemPackages = [ pkgs.git ];\n}\n",
        )
        .unwrap();
        std::fs::write(
            &system,
            "/* @menu displayname = \"System\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"old\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session
            .set("environment.systemPackages", "[ pkgs.hello ]")
            .unwrap();
        session.set("networking.hostName", "\"new\"").unwrap();
        let error = session.apply().unwrap_err();
        nix_settings_gui::nixd::shutdown_nixd();
        assert!(error.contains("package validation failed"), "{error}");
        assert!(error.contains("package does not exist"), "{error}");
        assert!(std::fs::read_to_string(&packages)
            .unwrap()
            .contains("[ pkgs.git ]"));
        assert!(std::fs::read_to_string(&system)
            .unwrap()
            .contains("\"old\""));
        assert_eq!(session.staged().len(), 2);
        cleanup(&root);
    }

    // INVENTORY: session.13.4
    #[test]
    fn a_successful_save_writes_every_edit_and_rescans() {
        let root = fixture_root("save-everything");
        let first = root.join("modules/a.nix");
        let second = root.join("modules/b.nix");
        std::fs::write(
            &first,
            "/* @menu displayname = \"A\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"a\";\n}\n",
        )
        .unwrap();
        std::fs::write(
            &second,
            "/* @menu displayname = \"B\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.domain = \"b\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session.set("networking.hostName", "\"new-a\"").unwrap();
        session.set("networking.domain", "\"new-b\"").unwrap();
        assert_eq!(session.apply().unwrap(), 2);
        assert!(std::fs::read_to_string(&first)
            .unwrap()
            .contains("networking.hostName = \"new-a\";"));
        assert!(std::fs::read_to_string(&second)
            .unwrap()
            .contains("networking.domain = \"new-b\";"));
        assert_eq!(
            session.record("networking.hostName").unwrap().value,
            "\"new-a\""
        );
        assert_eq!(
            session.record("networking.domain").unwrap().value,
            "\"new-b\""
        );
        cleanup(&root);
    }

    // INVENTORY: session.13.5
    #[test]
    fn a_save_with_no_edits_reports_zero_files() {
        let root = staging_root("save-zero");
        let mut session = open(&root);
        let mut lines = Vec::new();
        let written = session
            .apply_with_progress(|line| lines.push(line.to_string()))
            .unwrap();
        assert_eq!(written, 0);
        assert_eq!(lines, vec!["Wrote 0 file(s)".to_string()]);
        cleanup(&root);
    }

    // INVENTORY: session.13.6
    // conflict: apply_with_progress emits the Writing lines before edit::apply
    // parses the batch, so a later parse failure still follows a Writing line.
    #[test]
    fn writing_progress_is_emitted_only_after_all_validation_passes() {
        let root = fixture_root("save-progress");
        let first = root.join("modules/a.nix");
        let second = root.join("modules/b.nix");
        std::fs::write(
            &first,
            "/* @menu displayname = \"A\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"a\";\n}\n",
        )
        .unwrap();
        std::fs::write(
            &second,
            "/* @menu displayname = \"B\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.domain = \"b\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session.set("networking.hostName", "\"new-a\"").unwrap();
        session.set("networking.domain", "\"unterminated").unwrap();
        let mut lines = Vec::new();
        let error = session
            .apply_with_progress(|line| lines.push(line.to_string()))
            .unwrap_err();
        assert!(error.contains("unparseable"), "{error}");
        assert!(!lines.iter().any(|line| line.starts_with("Wrote")));
        assert!(
            lines.iter().any(|line| line.starts_with("Writing")),
            "{lines:?}"
        );
        assert!(std::fs::read_to_string(&first).unwrap().contains("\"a\""));
        cleanup(&root);
    }

    // INVENTORY: session.13.7
    #[test]
    fn the_staged_map_is_cleared_only_after_a_successful_write() {
        let root = staging_root("save-keeps-staged");
        let mut session = open(&root);
        session.set("networking.hostName", "\"new\"").unwrap();
        session.set("networking.domain", "\"unterminated").unwrap();
        assert!(session.apply().is_err());
        assert_eq!(session.staged().len(), 2);
        cleanup(&root);
    }

    // INVENTORY: session.14.1
    #[test]
    fn adding_a_user_row_writes_the_full_template() {
        let root = fixture_root("add-user");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Users\"; */\n{ ... }: {\n  /* @option widget = \"users\"; */\n  users.users = {\n    alice = { isNormalUser = true; };\n  };\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session.add_child("users.users", "bob", None, &[]).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("bob ="), "{saved}");
        assert!(saved.contains("isNormalUser = true;"), "{saved}");
        assert!(
            saved.contains("extraGroups = [ \"networkmanager\" ];"),
            "{saved}"
        );
        assert!(saved.contains("hashedPassword = null;"), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.14.2
    #[test]
    fn adding_a_keybind_row_uses_the_declared_bind_schema() {
        let root = fixture_root("add-keybind");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Keys\"; */\n{ ... }: {\n  /* @option widget = \"keybinds\"; bindFields = [ \"name\" \"keys\" \"action\" ]; bindFieldTypes = [ \"str\" \"list\" \"str\" ]; bindKeyField = \"name\"; */\n  keybinds = {\n    reload = { name = \"reload\"; keys = [ \"r\" ]; action = \"reload\"; };\n  };\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session
            .add_child("keybinds", "terminal", None, &[])
            .unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("name = \"terminal\";"), "{saved}");
        assert!(saved.contains("keys = [ ];"), "{saved}");
        assert!(saved.contains("action = \"\";"), "{saved}");
        assert!(!saved.contains("modifier = [ ];"), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.14.3
    #[test]
    fn adding_a_monitor_row_uses_the_supplied_mode_and_defaults() {
        let root = fixture_root("add-monitor");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Monitors\"; */\n{ ... }: {\n  /* @option widget = \"monitors\"; */\n  monitors = [ ];\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session
            .add_child("monitors", "primary", Some((2560, 1440, 144.0)), &[])
            .unwrap();
        session
            .add_child("monitors", "secondary", None, &[])
            .unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("width = 2560;"), "{saved}");
        assert!(saved.contains("height = 1440;"), "{saved}");
        assert!(saved.contains("refresh = 144;"), "{saved}");
        assert!(saved.contains("width = 1920;"), "{saved}");
        assert!(saved.contains("height = 1080;"), "{saved}");
        assert!(saved.contains("refresh = 60;"), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.14.4
    #[test]
    fn adding_a_docker_row_uses_the_configured_field_names() {
        let root = fixture_root("add-docker");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Docker\"; */\n{ ... }: {\n  /* @option widget = \"docker\"; imageField = \"imageRef\"; portsField = \"expose\"; volumesField = \"mounts\"; environmentField = \"env\"; autoStartField = \"startOnBoot\"; autoStartDefault = false; */\n  virtualisation.oci-containers.containers = { };\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session
            .add_child("virtualisation.oci-containers.containers", "web", None, &[])
            .unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("imageRef = \"\";"), "{saved}");
        assert!(saved.contains("expose = [ ];"), "{saved}");
        assert!(saved.contains("mounts = [ ];"), "{saved}");
        assert!(saved.contains("env = { };"), "{saved}");
        assert!(saved.contains("startOnBoot = false;"), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.14.5
    #[test]
    fn adding_to_a_plain_string_list_writes_the_quoted_key() {
        let root = fixture_root("add-string-list");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"List\"; */\n{ ... }: {\n  /* @option widget = \"list\"; */\n  things = [ \"one\" ];\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session.add_child("things", "alpha", None, &[]).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("\"alpha\""), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.14.6
    #[test]
    fn add_refuses_while_staged_edits_exist() {
        let root = fixture_root("add-staged");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Users\"; */\n{ ... }: {\n  /* @option widget = \"users\"; */\n  users.users = { alice = { isNormalUser = true; }; };\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session.set("networking.hostName", "\"staged\"").unwrap();
        let error = session
            .add_child("users.users", "bob", None, &[])
            .unwrap_err();
        assert!(error.contains("save or discard"), "{error}");
        assert!(!std::fs::read_to_string(&file).unwrap().contains("bob ="));
        cleanup(&root);
    }

    // INVENTORY: session.14.7
    #[test]
    fn add_with_an_empty_attribute_set_key_is_rejected() {
        let root = fixture_root("add-empty-key");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"Users\"; */\n{ ... }: {\n  /* @option widget = \"users\"; */\n  users.users = { alice = { isNormalUser = true; }; };\n}\n",
        );
        let mut session = open(&root);
        let error = session.add_child("users.users", "", None, &[]).unwrap_err();
        assert_eq!(error, "row key is required");
        cleanup(&root);
    }

    fn users_root(label: &str, table: &str) -> (PathBuf, PathBuf) {
        let root = fixture_root(label);
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            format!(
                "/* @menu displayname = \"Users\"; */\n{{ ... }}: {{\n  /* @option widget = \"users\"; */\n  users.users = {table};\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}}\n"
            ),
        )
        .unwrap();
        (root, file)
    }

    // INVENTORY: session.15.3
    #[test]
    fn a_duplicate_rename_target_is_rejected() {
        let (root, _) = users_root(
            "rename-duplicate",
            "{\n    alice = { isNormalUser = true; };\n    bob = { isNormalUser = true; };\n  }",
        );
        let mut session = open(&root);
        let error = session
            .rename_child("users.users", "users.users.alice", "bob")
            .unwrap_err();
        assert!(error.contains("already exists in this list"), "{error}");
        cleanup(&root);
    }

    // INVENTORY: session.15.4
    #[test]
    fn an_invalid_account_name_is_rejected() {
        let (root, _) = users_root("rename-invalid", "{ alice = { isNormalUser = true; }; }");
        let mut session = open(&root);
        let error = session
            .rename_child("users.users", "users.users.alice", "1bad name")
            .unwrap_err();
        assert!(error.contains("is not a valid account name"), "{error}");
        cleanup(&root);
    }

    // INVENTORY: session.15.5
    #[test]
    fn renaming_a_nested_row_is_rejected() {
        let (root, _) = users_root("rename-nested", "{ alice = { isNormalUser = true; }; }");
        let mut session = open(&root);
        let error = session
            .rename_child("users.users", "users.users.alice.nested", "bob")
            .unwrap_err();
        assert!(
            error.contains("only a direct row of the widget can be renamed"),
            "{error}"
        );
        cleanup(&root);
    }

    // INVENTORY: session.15.6
    #[test]
    fn rename_refuses_while_staged_edits_exist() {
        let (root, _) = users_root("rename-staged", "{ alice = { isNormalUser = true; }; }");
        let mut session = open(&root);
        session.set("networking.hostName", "\"staged\"").unwrap();
        let error = session
            .rename_child("users.users", "users.users.alice", "bob")
            .unwrap_err();
        assert!(error.contains("save or discard"), "{error}");
        cleanup(&root);
    }

    fn list_root(label: &str, value: &str) -> (PathBuf, PathBuf) {
        let root = fixture_root(label);
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            format!(
                "/* @menu displayname = \"List\"; */\n{{ ... }}: {{\n  /* @option widget = \"list\"; */\n  items = {value};\n}}\n"
            ),
        )
        .unwrap();
        (root, file)
    }

    fn order_of(text: &str, first: &str, second: &str) {
        let first_at = text
            .find(first)
            .unwrap_or_else(|| panic!("missing {first}"));
        let second_at = text
            .find(second)
            .unwrap_or_else(|| panic!("missing {second}"));
        assert!(first_at < second_at, "{text}");
    }

    // INVENTORY: session.16.2
    #[test]
    fn a_positive_offset_moves_a_list_element_back() {
        let (root, file) = list_root("move-back", "[ \"battery\" \"clock\" \"network\" ]");
        let mut session = open(&root);
        session.move_child("items", "items.[0]", 1).unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        order_of(&saved, "\"clock\"", "\"battery\"");
        order_of(&saved, "\"battery\"", "\"network\"");
        cleanup(&root);
    }

    // INVENTORY: session.16.3
    #[test]
    fn an_offset_past_the_edge_is_rejected() {
        let (root, _) = list_root("move-edge", "[ \"battery\" \"clock\" ]");
        let mut session = open(&root);
        let error = session.move_child("items", "items.[1]", 1).unwrap_err();
        assert_eq!(error, "the row is already at the edge");
        cleanup(&root);
    }

    // INVENTORY: session.16.4
    #[test]
    fn moving_an_attribute_set_row_is_rejected() {
        let (root, _) = users_root("move-attrset", "{ alice = { isNormalUser = true; }; }");
        let mut session = open(&root);
        let error = session
            .move_child("users.users", "users.users.alice", 1)
            .unwrap_err();
        assert_eq!(error, "only list rows can be moved");
        cleanup(&root);
    }

    // INVENTORY: session.16.5
    #[test]
    fn move_refuses_while_staged_edits_exist() {
        let (root, _) = list_root("move-staged", "[ \"battery\" \"clock\" ]");
        let mut session = open(&root);
        session.set("items", "[ \"staged\" ]").unwrap();
        let error = session.move_child("items", "items.[0]", 1).unwrap_err();
        assert!(error.contains("save or discard"), "{error}");
        cleanup(&root);
    }

    // INVENTORY: session.16.6
    #[test]
    fn an_offset_of_zero_leaves_the_list_unchanged() {
        let (root, file) = list_root("move-zero", "[ \"battery\" \"clock\" \"network\" ]");
        let mut session = open(&root);
        let before = std::fs::read_to_string(&file).unwrap();
        session.move_child("items", "items.[1]", 0).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        cleanup(&root);
    }

    // INVENTORY: session.17.2
    #[test]
    fn adding_an_existing_field_updates_instead_of_duplicating() {
        let (root, file) = users_root(
            "field-existing",
            "{\n    alice = { isNormalUser = true; extraGroups = [ \"wheel\" ]; hashedPassword = \"$y$x\"; shell = pkgs.bash; };\n  }",
        );
        let mut session = open(&root);
        session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        session
            .add_field("users.users.alice", "shell", "pkgs.zsh")
            .unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert_eq!(saved.matches("shell =").count(), 1, "{saved}");
        assert!(saved.contains("shell = pkgs.zsh;"), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.17.3
    #[test]
    fn adding_a_field_to_a_non_attribute_set_is_rejected() {
        let (root, _) = list_root("field-list", "[ \"one\" ]");
        let mut session = open(&root);
        let error = session.add_field("items", "name", "\"x\"").unwrap_err();
        assert_eq!(error, "fields can only be added to an attribute set");
        cleanup(&root);
    }

    // INVENTORY: session.17.4
    #[test]
    fn add_field_refuses_while_staged_edits_exist() {
        let (root, _) = users_root("field-staged", "{ alice = { isNormalUser = true; }; }");
        let mut session = open(&root);
        session.set("networking.hostName", "\"staged\"").unwrap();
        let error = session
            .add_field("users.users.alice", "shell", "pkgs.zsh")
            .unwrap_err();
        assert!(error.contains("save or discard"), "{error}");
        cleanup(&root);
    }

    // INVENTORY: session.17.5
    #[test]
    fn an_unusual_field_name_is_quoted() {
        let (root, file) = users_root("field-quoted", "{ alice = { isNormalUser = true; }; }");
        let mut session = open(&root);
        session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        session
            .add_field("users.users.alice", "weird name", "\"x\"")
            .unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("\"weird name\" = \"x\";"), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.18.2
    #[test]
    fn removing_one_list_element_keeps_the_others() {
        let (root, file) = list_root(
            "remove-list",
            "[\n    \"battery\"\n    \"clock\"\n    \"network\"\n  ]",
        );
        let mut session = open(&root);
        session.remove_child("items", "items.[1]").unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("\"battery\""), "{saved}");
        assert!(saved.contains("\"network\""), "{saved}");
        assert!(!saved.contains("\"clock\""), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.18.3
    #[test]
    fn removing_a_user_also_removes_the_home_manager_entry() {
        let root = fixture_root("remove-home");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Users\"; */\n{ ... }: {\n  /* @option widget = \"users\"; */\n  users.users = {\n    alice = { isNormalUser = true; };\n  };\n  home-manager.users = {\n    alice = { home.stateVersion = \"24.05\"; };\n  };\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        session
            .remove_child("users.users", "users.users.alice")
            .unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(!saved.contains("alice"), "{saved}");
        cleanup(&root);
    }

    // INVENTORY: session.18.4
    #[test]
    fn removing_the_selected_widget_itself_is_rejected() {
        let (root, _) = users_root("remove-self", "{ alice = { isNormalUser = true; }; }");
        let mut session = open(&root);
        let error = session
            .remove_child("users.users", "users.users")
            .unwrap_err();
        assert_eq!(error, "the selected widget itself cannot be removed");
        cleanup(&root);
    }

    // INVENTORY: session.18.5
    #[test]
    fn remove_refuses_while_staged_edits_exist() {
        let (root, _) = users_root("remove-staged", "{ alice = { isNormalUser = true; }; }");
        let mut session = open(&root);
        session.set("networking.hostName", "\"staged\"").unwrap();
        let error = session
            .remove_child("users.users", "users.users.alice")
            .unwrap_err();
        assert!(error.contains("save or discard"), "{error}");
        cleanup(&root);
    }

    // INVENTORY: session.18.6
    #[test]
    fn removing_an_unknown_child_is_rejected() {
        let (root, _) = users_root("remove-unknown", "{ alice = { isNormalUser = true; }; }");
        let mut session = open(&root);
        let error = session
            .remove_child("users.users", "users.users.ghost")
            .unwrap_err();
        assert_eq!(error, "cannot locate the row value");
        cleanup(&root);
    }

    fn users_error(root: &Path) -> String {
        let mut session = open(root);
        session.set("networking.hostName", "\"staged\"").unwrap();
        session.apply().unwrap_err()
    }

    // INVENTORY: session.19.1
    #[test]
    fn an_empty_users_set_is_rejected() {
        let root = fixture_root("users-empty");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"Users\"; */\n{ ... }: {\n  /* @option widget = \"users\"; */\n  users.users = { };\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        let error = users_error(&root);
        assert!(error.contains("At least one user is required"), "{error}");
        cleanup(&root);
    }

    // INVENTORY: session.19.2
    #[test]
    fn invalid_account_names_are_rejected() {
        assert!(!valid_account_name("1alice"));
        assert!(!valid_account_name("ali ce"));
        assert!(valid_account_name("alice"));
        let root = fixture_root("users-names");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"Users\"; */\n{ ... }: {\n  /* @option widget = \"users\"; */\n  users.users = {\n    \"1alice\" = { isNormalUser = true; };\n    \"ali ce\" = { isNormalUser = true; };\n    alice = { isNormalUser = true; };\n  };\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        let error = users_error(&root);
        assert!(error.contains("is invalid"), "{error}");
        cleanup(&root);
    }

    // INVENTORY: session.19.3
    #[test]
    fn repeated_user_names_are_rejected() {
        let root = fixture_root("users-duplicate-name");
        write_module(
            &root,
            "system.nix",
            "/* @menu displayname = \"Users\"; */\n{ ... }: {\n  /* @option widget = \"users\"; */\n  users.users = {\n    alice = { isNormalUser = true; };\n    alice = { isNormalUser = false; };\n  };\n  /* @option widget = \"text\"; */\n  networking.hostName = \"nixos\";\n}\n",
        );
        let error = users_error(&root);
        assert!(error.contains("User names must be unique"), "{error}");
        cleanup(&root);
    }

    fn validate_table(label: &str, table: &str) -> Option<String> {
        let (root, _) = users_root(label, table);
        let session = open(&root);
        let record = session.record("users.users").expect("users record");
        let error = validate_users(record, session.staged());
        cleanup(&root);
        error
    }

    // INVENTORY: session.19.4
    #[test]
    fn invalid_and_duplicate_uids_are_rejected() {
        let root_uid = validate_table(
            "users-uid-zero",
            "{ alice = { isNormalUser = true; extraGroups = [ \"wheel\" ]; hashedPassword = \"$y$x\"; uid = 0; }; }",
        )
        .expect("root uid error");
        assert!(root_uid.contains("UID for alice"), "{root_uid}");
        assert!(root_uid.contains("positive number"), "{root_uid}");

        let non_number = validate_table(
            "users-uid-text",
            "{ alice = { isNormalUser = true; extraGroups = [ \"wheel\" ]; hashedPassword = \"$y$x\"; uid = \"abc\"; }; }",
        )
        .expect("non numeric uid error");
        assert!(non_number.contains("UID for alice"), "{non_number}");

        let duplicate = validate_table(
            "users-uid-duplicate",
            "{\n    alice = { isNormalUser = true; extraGroups = [ \"wheel\" ]; hashedPassword = \"$y$x\"; uid = 1000; };\n    bob = { isNormalUser = true; extraGroups = [ \"wheel\" ]; hashedPassword = \"$y$x\"; uid = 1000; };\n  }",
        )
        .expect("duplicate uid error");
        assert!(
            duplicate.contains("used by both alice and bob"),
            "{duplicate}"
        );

        let accepted = validate_table(
            "users-uid-ok",
            "{ alice = { isNormalUser = true; extraGroups = [ \"wheel\" ]; hashedPassword = \"$y$x\"; uid = 1000; }; }",
        );
        assert!(accepted.is_none(), "{accepted:?}");
    }

    // INVENTORY: session.19.5
    #[test]
    fn a_non_package_shell_is_rejected() {
        let error = validate_table(
            "users-shell",
            "{ alice = { isNormalUser = true; extraGroups = [ \"wheel\" ]; hashedPassword = \"$y$x\"; shell = \"/bin/bash\"; }; }",
        )
        .expect("shell error");
        assert!(error.contains("pkgs.*"), "{error}");
    }

    fn limitation_root(label: &str) -> PathBuf {
        let root = fixture_root(label);
        std::fs::write(
            root.join("modules/plain.nix"),
            "/* @menu displayname = \"Plain\"; */\n{ lib, ... }: {\n  /* @option widget = \"text\"; */\n  i18n.defaultLocale = \"en_US.UTF-8\";\n  config = [\n    {\n      /* @option widget = \"text\"; */\n      networking.listOption = \"hidden\";\n    }\n  ];\n  config2 = lib.optionalAttrs true {\n    /* @option widget = \"text\"; */\n    networking.optionalOption = \"hidden\";\n  };\n  config3 = map (name: {\n    /* @option widget = \"text\"; */\n    networking.domain = name;\n  }) [ \"hidden-map\" ];\n}\n",
        )
        .unwrap();
        root
    }

    // INVENTORY: session.20.3
    #[test]
    fn annotations_inside_a_list_map_or_optional_attrs_are_invisible() {
        let root = limitation_root("limitation-list");
        let session = open(&root);
        let paths: Vec<String> = session.records().map(|record| record.path()).collect();
        assert!(!paths.iter().any(|path| path == "networking.listOption"));
        assert!(!paths.iter().any(|path| path == "networking.optionalOption"));
        assert!(!paths.iter().any(|path| path == "networking.domain"));
        assert!(paths.iter().any(|path| path == "i18n.defaultLocale"));
        cleanup(&root);
    }

    // INVENTORY: session.21.5
    #[test]
    fn a_hidden_menu_stays_scanned_and_is_flagged() {
        let root = fixture_root("hidden-menu");
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Hidden\"; hidden = true; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  services.hidden = \"value\";\n}\n",
        )
        .unwrap();
        let mut session = open(&root);
        assert_eq!(session.menus().len(), 1);
        assert!(session.menus()[0].spec.hidden);
        let page = crate::api::page_json(&session.menus()[0]);
        assert_eq!(page["hidden"], true);
        assert!(session.record("services.hidden").is_some());
        let descriptors = session
            .describe_page_local(&file.display().to_string())
            .unwrap();
        assert_eq!(descriptors.len(), 1);
        cleanup(&root);
    }
}
