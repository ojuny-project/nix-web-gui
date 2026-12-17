use nix_settings_gui::dsl::{OptionSpec, WidgetKind};
use nix_settings_gui::model::Record;
use nix_settings_gui::value::{self, ValueKind};
use serde_json::Value;

pub fn widget_name(widget: WidgetKind) -> String {
    let raw = format!("{widget:?}");
    let mut out = String::with_capacity(raw.len() + 4);
    for (index, character) in raw.chars().enumerate() {
        if character.is_ascii_uppercase() {
            if index > 0 {
                out.push('-');
            }
            out.push(character.to_ascii_lowercase());
        } else {
            out.push(character);
        }
    }
    out
}

pub fn parse_widget(name: &str) -> Option<WidgetKind> {
    WidgetKind::parse(name)
}

pub fn choose_widget(record: &Record, type_str: Option<&str>) -> WidgetKind {
    let spec = &record.spec;
    if let Some(widget) = spec.widget {
        if widget == WidgetKind::Spin && spec.min.is_some() && spec.max.is_some() && spec.horizontal
        {
            return WidgetKind::Slider;
        }
        if matches!(widget, WidgetKind::List | WidgetKind::Packages)
            && value::list_items(&record.value).is_none()
        {
            return WidgetKind::Raw;
        }
        return widget;
    }
    if let Some(widget) = import_widget_kind(record) {
        return widget;
    }
    if let Some(widget) = type_str.and_then(widget_from_type) {
        return widget;
    }
    widget_from_kind(value::classify(&record.value))
}

fn import_widget_kind(record: &Record) -> Option<WidgetKind> {
    if record.segments.len() != 1 || record.segments[0] != "imports" {
        return None;
    }
    if record.origin.starts_with("modules.nixos.") {
        Some(WidgetKind::NixosModules)
    } else if record.origin.starts_with("modules.homeManager.") {
        Some(WidgetKind::HmModules)
    } else {
        None
    }
}

pub fn widget_from_type(type_str: &str) -> Option<WidgetKind> {
    let t = type_str.to_lowercase();
    if t.contains("one of") {
        Some(WidgetKind::Dropdown)
    } else if t.contains("list") && t.contains("package") {
        Some(WidgetKind::Packages)
    } else if t.contains("list") {
        Some(WidgetKind::List)
    } else if t.contains("package") {
        Some(WidgetKind::Package)
    } else if t.contains("path") {
        Some(WidgetKind::Path)
    } else if t.contains("bool") {
        Some(WidgetKind::Switch)
    } else if t.contains("float") || t.contains("number") || t.contains("int") {
        Some(WidgetKind::Spin)
    } else if t.contains("submodule") || t.contains("attribute set") || t.contains("attrs") {
        Some(WidgetKind::Submodule)
    } else if t.contains("string") {
        Some(WidgetKind::Text)
    } else {
        None
    }
}

fn widget_from_kind(kind: ValueKind) -> WidgetKind {
    match kind {
        ValueKind::Bool => WidgetKind::Switch,
        ValueKind::Int | ValueKind::Float => WidgetKind::Spin,
        ValueKind::String => WidgetKind::Text,
        ValueKind::List => WidgetKind::List,
        ValueKind::AttrSet => WidgetKind::Submodule,
        _ => WidgetKind::Raw,
    }
}

pub fn resolve_choices(spec: &OptionSpec, type_str: Option<&str>) -> Vec<String> {
    if let Some(choices) = &spec.choices {
        return choices.clone();
    }
    type_str.and_then(enum_choices).unwrap_or_default()
}

fn enum_choices(type_str: &str) -> Option<Vec<String>> {
    let lower = type_str.to_lowercase();
    let index = lower.find("one of")?;
    let mut out = Vec::new();
    let mut chars = type_str[index..].chars().peekable();
    while let Some(character) = chars.next() {
        if character == '"' {
            let mut item = String::new();
            for character in chars.by_ref() {
                if character == '"' {
                    break;
                }
                item.push(character);
            }
            out.push(item);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

pub fn serialize(record: &Record, widget: WidgetKind, value: &Value) -> Result<String, String> {
    match widget {
        WidgetKind::Switch => Ok(switch_literal(value)?.to_string()),
        WidgetKind::Dropdown | WidgetKind::Radio | WidgetKind::Facter => {
            Ok(choice_literal(string_value(value)?))
        }
        WidgetKind::Spin | WidgetKind::Slider => {
            let number = number_value(value)?;
            Ok(number_literal(number, digits(record)))
        }
        WidgetKind::Text
        | WidgetKind::Multiline
        | WidgetKind::Color
        | WidgetKind::Theme
        | WidgetKind::Font
        | WidgetKind::IconTheme
        | WidgetKind::CursorTheme => Ok(string_literal(string_value(value)?)),
        WidgetKind::Path => Ok(path_literal(string_value(value)?)),
        WidgetKind::Package => Ok(package_literal(string_value(value)?)),
        WidgetKind::List => Ok(list_literal(&string_list(value)?, false)),
        WidgetKind::Packages => Ok(list_literal(&string_list(value)?, true)),
        WidgetKind::Wallpaper | WidgetKind::File => {
            if value.is_null() {
                Ok("null".to_string())
            } else {
                Ok(path_literal(string_value(value)?))
            }
        }
        WidgetKind::TableAttrset => serialize_table(record, false, value),
        WidgetKind::TableList => serialize_table(record, true, value),
        WidgetKind::Mounts => serialize_mounts(record, value),
        WidgetKind::Raw => Ok(string_value(value)?.to_string()),
        // Structured widgets fall back to a raw Nix editor until their
        // dedicated renderer lands. The browser sends the text verbatim.
        other => value
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("widget {} needs a structured state", widget_name(other))),
    }
}

fn digits(record: &Record) -> u32 {
    record
        .spec
        .digits
        .unwrap_or_else(|| if record.value.contains('.') { 2 } else { 0 })
}

fn switch_literal(value: &Value) -> Result<bool, String> {
    value
        .as_bool()
        .or_else(|| value.as_str().map(|text| text == "true"))
        .ok_or_else(|| "switch value must be a boolean".to_string())
}

fn string_value(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .ok_or_else(|| "value must be a string".to_string())
}

fn number_value(value: &Value) -> Result<f64, String> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        .ok_or_else(|| "value must be a number".to_string())
}

fn string_list(value: &Value) -> Result<Vec<String>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| "value must be a list".to_string())?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| "list items must be strings".to_string())
        })
        .collect()
}

pub fn serialize_mounts(record: &Record, value: &Value) -> Result<String, String> {
    let rows = value
        .get("rows")
        .and_then(Value::as_array)
        .ok_or_else(|| "mount value must contain rows".to_string())?;
    let originals = nix_settings_gui::mounts::scan_file_systems(&record.value);
    let mut mounts: Vec<nix_settings_gui::mounts::MountRow> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for row in rows {
        let object = row
            .as_object()
            .ok_or_else(|| "mount row must be an object".to_string())?;
        let text = |name: &str| {
            object
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let mountpoint = text("key");
        if mountpoint.is_empty() {
            return Err("every mount needs a mountpoint".to_string());
        }
        let Some(normalized) = nix_settings_gui::mounts::paths::normalize(&mountpoint) else {
            return Err(format!("{mountpoint} is not an absolute path"));
        };
        if let Err(error) = nix_settings_gui::mounts::paths::check_target(&normalized) {
            return Err(error);
        }
        if seen.contains(&normalized) {
            return Err(format!("{normalized} is used by more than one mount"));
        }
        seen.push(normalized.clone());
        let options: Vec<String> = object
            .get("options")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let device = text("device");
        let fs_type = text("fsType");
        mounts.push(nix_settings_gui::mounts::MountRow {
            mountpoint: normalized.clone(),
            device: (!device.is_empty()).then_some(device),
            fs_type: (!fs_type.is_empty()).then_some(fs_type),
            options_present: object.contains_key("options"),
            options,
            needed_for_boot: object
                .get("neededForBoot")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            extras: originals
                .iter()
                .find(|original| original.mountpoint == normalized)
                .map(|original| original.extras.clone())
                .unwrap_or_default(),
        });
    }
    Ok(nix_settings_gui::mounts::serialize_file_systems(&mounts))
}

pub fn serialize_table(record: &Record, list: bool, value: &Value) -> Result<String, String> {
    let rows = value
        .get("rows")
        .and_then(Value::as_array)
        .ok_or_else(|| "table value must contain rows".to_string())?;
    let columns = record.spec.columns.clone().unwrap_or_default();
    if columns.is_empty() {
        return Err("table has no columns".to_string());
    }
    let types = record.spec.column_types.clone().unwrap_or_default();
    let mut rendered = Vec::new();

    for row in rows {
        let object = row
            .as_object()
            .ok_or_else(|| "table row must be an object".to_string())?;
        let key = object
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let fields = object
            .get("fields")
            .and_then(Value::as_object)
            .ok_or_else(|| "table row must contain fields".to_string())?;
        let raw_expressions = object.get("rawExpressions").and_then(Value::as_object);
        let mut body = Vec::new();
        for (index, column) in columns.iter().enumerate() {
            let cell = fields.get(column).cloned().unwrap_or(Value::Null);
            let kind = types.get(index).map(String::as_str).unwrap_or_default();
            let raw = is_raw_expression(raw_expressions, column);
            body.push(format!(
                "{} = {};",
                quote(column),
                table_cell(kind, &cell, raw)?
            ));
        }
        for (column, cell) in fields {
            if columns.iter().any(|declared| declared == column) {
                continue;
            }
            let raw = is_raw_expression(raw_expressions, column);
            body.push(format!(
                "{} = {};",
                quote(column),
                table_cell("", cell, raw)?
            ));
        }
        let body = body.join(" ");
        let comment = row_comment(object);
        if list {
            rendered.push(format!("{comment}{{ {body} }}"));
        } else {
            rendered.push(format!("{comment}{} = {{ {body} }};", quote(key)));
        }
    }

    if list {
        Ok(format!("[ {} ]", rendered.join(" ")))
    } else {
        Ok(format!("{{ {} }}", rendered.join(" ")))
    }
}

fn row_comment(row: &serde_json::Map<String, Value>) -> String {
    let mut parts = Vec::new();
    if let Some(label) = row.get("label").and_then(Value::as_str) {
        if !label.is_empty() {
            parts.push(format!("label = {};", string_literal(label)));
        }
    }
    if row.get("hidden").and_then(Value::as_bool) == Some(true) {
        parts.push("hidden = true;".to_string());
    }
    if let Some(visibility) = row.get("visibleWhen").and_then(Value::as_object) {
        if let Some(path) = visibility.get("path").and_then(Value::as_str) {
            parts.push(format!("visibleWhen.path = {};", string_literal(path)));
        }
        if let Some(equals) = visibility.get("equals").and_then(Value::as_str) {
            parts.push(format!("visibleWhen.equals = {equals};"));
        }
        if let Some(equals_any) = visibility.get("equalsAny").and_then(Value::as_array) {
            let values: Vec<String> = equals_any
                .iter()
                .filter_map(Value::as_str)
                .map(string_literal)
                .collect();
            if !values.is_empty() {
                parts.push(format!("visibleWhen.equals = [ {} ];", values.join(" ")));
            }
        }
        if let Some(not_equals) = visibility.get("notEquals").and_then(Value::as_str) {
            parts.push(format!("visibleWhen.notEquals = {not_equals};"));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("/* @table-item {} */\n", parts.join(" "))
    }
}

fn is_raw_expression(raw: Option<&serde_json::Map<String, Value>>, column: &str) -> bool {
    raw.and_then(|fields| fields.get(column))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn table_cell(kind: &str, value: &Value, raw: bool) -> Result<String, String> {
    if value.is_null() {
        return Ok("null".to_string());
    }
    if raw {
        return match value {
            Value::String(text) => Ok(expr_literal(text)),
            Value::Bool(enabled) => Ok(enabled.to_string()),
            Value::Number(number) => Ok(number.to_string()),
            Value::Null => Ok("null".to_string()),
            _ => Err("unsupported table cell value".to_string()),
        };
    }
    match kind {
        "bool" => Ok(switch_literal(value)?.to_string()),
        "int" | "float" => Ok(number_literal(number_value(value)?, 0)),
        "dropdown" => Ok(choice_literal(string_value(value)?)),
        "str" => Ok(string_literal(string_value(value)?)),
        "icon" | "image" => {
            let text = string_value(value)?;
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed == "null" {
                Ok("null".to_string())
            } else {
                Ok(string_literal(text))
            }
        }
        _ => match value {
            Value::Bool(enabled) => Ok(enabled.to_string()),
            Value::Number(number) => Ok(number.to_string()),
            Value::String(text) if text.trim().is_empty() => Ok("\"\"".to_string()),
            Value::String(text) => Ok(string_literal(text)),
            Value::Null => Ok("null".to_string()),
            _ => Err("unsupported table cell value".to_string()),
        },
    }
}

pub fn quote(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace("${", "\\${");
    format!("\"{escaped}\"")
}

pub fn string_literal(text: &str) -> String {
    if !text.contains('\n') {
        return quote(text);
    }
    if text.ends_with('\n') {
        format!("''\n{text}''")
    } else {
        format!("''\n{text}\n''")
    }
}

pub fn choice_literal(raw: &str) -> String {
    let text = raw.trim();
    if matches!(text, "true" | "false" | "null") || text.parse::<f64>().is_ok() {
        text.to_string()
    } else {
        quote(text)
    }
}

pub fn expr_literal(raw: &str) -> String {
    let text = raw.trim();
    if text.is_empty() {
        return "\"\"".to_string();
    }
    let parsed = rnix::Root::parse(text)
        .ok()
        .ok()
        .and_then(|root| root.expr());
    if parsed.is_some() {
        text.to_string()
    } else {
        quote(text)
    }
}

/// Decode a plain string literal into the text a table editor shows. An
/// interpolated string or any other expression returns `None`.
pub fn table_string_value(text: &str) -> Option<String> {
    let expr = rnix::Root::parse(text.trim())
        .ok()
        .ok()
        .and_then(|root| root.expr())?;
    let rnix::ast::Expr::Str(string) = expr else {
        return None;
    };
    let mut out = String::new();
    for part in string.normalized_parts() {
        match part {
            rnix::ast::InterpolPart::Literal(literal) => out.push_str(&literal),
            rnix::ast::InterpolPart::Interpolation(_) => return None,
        }
    }
    Some(out)
}

/// Whether scanned table-cell text must be written back as a raw Nix
/// expression instead of being re-quoted as a string.
pub fn table_cell_is_raw(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty()
        && table_string_value(trimmed).is_none()
        && rnix::Root::parse(trimmed)
            .ok()
            .ok()
            .and_then(|root| root.expr())
            .is_some()
}

pub fn package_literal(raw: &str) -> String {
    let text = raw.trim();
    if is_bare_package(text) {
        format!("pkgs.{text}")
    } else {
        expr_literal(text)
    }
}

fn is_bare_package(text: &str) -> bool {
    match text.chars().next() {
        Some(character) if character.is_ascii_alphabetic() || character == '_' => {}
        _ => return false,
    }
    text.chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '_' || character == '-')
}

pub fn path_literal(raw: &str) -> String {
    let text = raw.trim();
    if text.starts_with("./") || text.starts_with("../") || text.starts_with('/') {
        text.to_string()
    } else {
        quote(text)
    }
}

pub fn number_literal(value: f64, digits: u32) -> String {
    if digits == 0 && value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format!("{value:.precision$}", precision = digits as usize)
    }
}

pub fn list_literal(items: &[String], _packages: bool) -> String {
    let literals: Vec<String> = items
        .iter()
        .map(|item| expr_literal(item))
        .filter(|item| !item.is_empty() && item != "\"\"")
        .collect();
    value::serialize_list(&literals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // INVENTORY: render.7.5
    // INVENTORY: render.12.6
    #[test]
    fn serializes_basic_widgets() {
        let record = Record::default();
        assert_eq!(
            serialize(&record, WidgetKind::Switch, &Value::Bool(true)).unwrap(),
            "true"
        );
        assert_eq!(
            serialize(&record, WidgetKind::Text, &Value::String("hello".into())).unwrap(),
            "\"hello\""
        );
        assert_eq!(
            serialize(
                &record,
                WidgetKind::Multiline,
                &Value::String("a\nb".into())
            )
            .unwrap(),
            "''\na\nb\n''"
        );
        assert_eq!(
            serialize(&record, WidgetKind::Path, &Value::String("./x".into())).unwrap(),
            "./x"
        );
        assert_eq!(
            serialize(&record, WidgetKind::Package, &Value::String("git".into())).unwrap(),
            "pkgs.git"
        );
        assert_eq!(
            serialize(
                &record,
                WidgetKind::List,
                &serde_json::json!(["one", "two"])
            )
            .unwrap(),
            "[ one two ]"
        );
    }

    // INVENTORY: render.8.4
    // INVENTORY: render.8.5
    // INVENTORY: render.8.6
    #[test]
    fn serializes_table_rows() {
        let mut record = Record::default();
        record.spec.columns = Some(vec!["name".to_string(), "enabled".to_string()]);
        record.spec.column_types = Some(vec!["str".to_string(), "bool".to_string()]);
        let value = serde_json::json!({
            "rows": [{
                "key": "",
                "fields": { "name": "one", "enabled": "true", "extra": "kept" }
            }]
        });
        assert_eq!(
            serialize_table(&record, true, &value).unwrap(),
            "[ { \"name\" = \"one\"; \"enabled\" = true; \"extra\" = \"kept\"; } ]"
        );
    }

    #[test]
    fn preserves_raw_expression_table_cells() {
        let mut record = Record::default();
        record.spec.columns = Some(vec!["icon".to_string(), "note".to_string()]);
        record.spec.column_types = Some(vec!["icon".to_string(), "str".to_string()]);
        let value = serde_json::json!({
            "rows": [{
                "key": "",
                "fields": {
                    "icon": "./icons/one.png",
                    "note": "plain",
                    "enabled": true,
                    "width": 42,
                    "extra": "null"
                },
                "rawExpressions": {
                    "icon": true,
                    "enabled": true,
                    "width": true,
                    "extra": true
                }
            }]
        });
        assert_eq!(
            serialize_table(&record, true, &value).unwrap(),
            "[ { \"icon\" = ./icons/one.png; \"note\" = \"plain\"; \"enabled\" = true; \"extra\" = null; \"width\" = 42; } ]"
        );
    }

    #[test]
    fn decodes_plain_table_strings_but_keeps_interpolation_raw() {
        assert_eq!(table_string_value("\"one\""), Some("one".to_string()));
        assert_eq!(table_string_value("''one''"), Some("one".to_string()));
        assert_eq!(table_string_value("\"one ${two}\""), None);
        assert!(table_cell_is_raw("pkgs.foo"));
        assert!(table_cell_is_raw("42"));
        assert!(!table_cell_is_raw("\"one\""));
    }

    // INVENTORY: render.9.1
    // INVENTORY: render.9.2
    #[test]
    fn preserves_table_item_directives() {
        let mut record = Record::default();
        record.spec.columns = Some(vec!["name".to_string()]);
        let value = serde_json::json!({
            "rows": [{
                "key": "one",
                "label": "First",
                "hidden": true,
                "visibleWhen": { "path": "services.demo", "equals": "true" },
                "fields": { "name": "one" }
            }]
        });
        let rendered = serialize_table(&record, false, &value).unwrap();
        assert!(rendered.contains(
            "/* @table-item label = \"First\"; hidden = true; visibleWhen.path = \"services.demo\"; visibleWhen.equals = true; */"
        ));
        assert!(rendered.contains("\"one\" = { \"name\" = \"one\"; }"));
    }

    #[test]
    fn quotes_choice_labels_but_keeps_verbs() {
        assert_eq!(choice_literal("gnome"), "\"gnome\"");
        assert_eq!(choice_literal("true"), "true");
        assert_eq!(choice_literal("42"), "42");
    }

    // INVENTORY: render.5.1
    // INVENTORY: render.5.3
    // INVENTORY: render.5.5
    #[test]
    fn emits_kebab_case_widget_names() {
        assert_eq!(widget_name(WidgetKind::TableAttrset), "table-attrset");
        assert_eq!(widget_name(WidgetKind::TableList), "table-list");
        assert_eq!(
            widget_name(WidgetKind::HorizontalSubmodule),
            "horizontal-submodule"
        );
        assert_eq!(widget_name(WidgetKind::IconTheme), "icon-theme");
        assert_eq!(
            widget_name(WidgetKind::GridConfiguration),
            "grid-configuration"
        );
        assert_eq!(widget_name(WidgetKind::NixosModules), "nixos-modules");
        assert_eq!(widget_name(WidgetKind::Switch), "switch");
    }

    // INVENTORY: render.7.4
    #[test]
    fn serializes_string_and_raw_widgets() {
        let record = Record::default();
        for kind in [
            WidgetKind::Text,
            WidgetKind::Multiline,
            WidgetKind::Color,
            WidgetKind::Theme,
            WidgetKind::Font,
            WidgetKind::IconTheme,
            WidgetKind::CursorTheme,
        ] {
            assert_eq!(
                serialize(&record, kind, &serde_json::json!("value")).unwrap(),
                "\"value\""
            );
        }
        assert_eq!(
            serialize(&record, WidgetKind::Wallpaper, &Value::Null).unwrap(),
            "null"
        );
        for kind in [WidgetKind::Path, WidgetKind::Wallpaper, WidgetKind::File] {
            assert_eq!(
                serialize(&record, kind, &serde_json::json!("./asset.png")).unwrap(),
                "./asset.png"
            );
        }
        for kind in [
            WidgetKind::Submodule,
            WidgetKind::HorizontalSubmodule,
            WidgetKind::GridConfiguration,
            WidgetKind::Keybinds,
            WidgetKind::Monitors,
            WidgetKind::Users,
            WidgetKind::Menu,
            WidgetKind::Plugins,
            WidgetKind::Bar,
            WidgetKind::Dock,
            WidgetKind::Docker,
            WidgetKind::Raw,
        ] {
            assert_eq!(
                serialize(&record, kind, &serde_json::json!("{ }")).unwrap(),
                "{ }"
            );
        }
    }

    // INVENTORY: render.6.1
    // INVENTORY: render.6.4
    #[test]
    fn widget_names_round_trip_through_the_parser() {
        let kinds = [
            WidgetKind::Switch,
            WidgetKind::Dropdown,
            WidgetKind::Radio,
            WidgetKind::Spin,
            WidgetKind::Slider,
            WidgetKind::Text,
            WidgetKind::Multiline,
            WidgetKind::Path,
            WidgetKind::Color,
            WidgetKind::Package,
            WidgetKind::Packages,
            WidgetKind::List,
            WidgetKind::NixosModules,
            WidgetKind::HmModules,
            WidgetKind::Theme,
            WidgetKind::Facter,
            WidgetKind::Font,
            WidgetKind::IconTheme,
            WidgetKind::CursorTheme,
            WidgetKind::Submodule,
            WidgetKind::HorizontalSubmodule,
            WidgetKind::GridConfiguration,
            WidgetKind::TableAttrset,
            WidgetKind::TableList,
            WidgetKind::Keybinds,
            WidgetKind::Monitors,
            WidgetKind::Wallpaper,
            WidgetKind::File,
            WidgetKind::Users,
            WidgetKind::SecureBoot,
            WidgetKind::Menu,
            WidgetKind::Plugins,
            WidgetKind::Bar,
            WidgetKind::Dock,
            WidgetKind::Docker,
            WidgetKind::Mounts,
            WidgetKind::Raw,
        ];
        for kind in kinds {
            let name = widget_name(kind);
            assert_eq!(
                parse_widget(&name),
                Some(kind),
                "widget name {name} does not parse back"
            );
        }
    }

    // INVENTORY: render.10.6
    #[test]
    fn serializes_mount_rows_and_preserves_extras() {
        let mut record = Record::default();
        record.value = r#"{ "/mnt/data" = { device = "/dev/disk/by-uuid/abc"; fsType = "ext4"; label = "data"; }; }"#.into();
        let value = serde_json::json!({
            "rows": [
                {"key": "/mnt/data", "device": "/dev/disk/by-uuid/abc", "fsType": "ext4", "options": ["noatime"], "neededForBoot": false}
            ]
        });
        let nix = serialize_mounts(&record, &value).unwrap();
        assert!(nix.contains("\"/mnt/data\""), "{nix}");
        assert!(nix.contains("fsType = \"ext4\""), "{nix}");
        assert!(nix.contains("label = \"data\""), "{nix}");
    }

    // INVENTORY: render.10.4
    // INVENTORY: render.10.5
    #[test]
    fn rejects_protected_and_duplicate_mountpoints() {
        let record = Record::default();
        let protected = serde_json::json!({"rows": [{"key": "/nix/store", "device": "/dev/sda1", "fsType": "ext4"}]});
        assert!(serialize_mounts(&record, &protected).is_err());
        let duplicate = serde_json::json!({"rows": [
            {"key": "/mnt/a", "device": "/dev/sda1", "fsType": "ext4"},
            {"key": "/mnt/a/", "device": "/dev/sda2", "fsType": "ext4"}
        ]});
        assert!(serialize_mounts(&record, &duplicate).is_err());
    }

    // INVENTORY: render.1.1
    #[test]
    fn picks_the_declared_widget_first() {
        let mut record = Record::default();
        record.value = "true".into();
        record.spec.widget = Some(WidgetKind::Text);
        assert_eq!(choose_widget(&record, None), WidgetKind::Text);
    }

    // INVENTORY: render.1.2
    #[test]
    fn explicit_horizontal_spin_becomes_slider() {
        let mut record = Record::default();
        record.spec.widget = Some(WidgetKind::Spin);
        record.spec.min = Some(0.0);
        record.spec.max = Some(10.0);
        record.spec.horizontal = true;
        assert_eq!(choose_widget(&record, None), WidgetKind::Slider);
    }

    // INVENTORY: render.1.3
    #[test]
    fn explicit_list_needs_a_list_literal() {
        let mut record = Record::default();
        record.spec.widget = Some(WidgetKind::List);
        record.value = "\"not-a-list\"".into();
        assert_eq!(choose_widget(&record, None), WidgetKind::Raw);
    }

    // INVENTORY: render.1.4
    #[test]
    fn explicit_packages_needs_a_list_literal() {
        let mut record = Record::default();
        record.spec.widget = Some(WidgetKind::Packages);
        record.value = "pkgs.git".into();
        assert_eq!(choose_widget(&record, None), WidgetKind::Raw);
    }

    // INVENTORY: render.1.5
    #[test]
    fn explicit_vertical_spin_stays_spin() {
        let mut record = Record::default();
        record.spec.widget = Some(WidgetKind::Spin);
        record.spec.min = Some(0.0);
        record.spec.max = Some(10.0);
        record.spec.horizontal = false;
        assert_eq!(choose_widget(&record, None), WidgetKind::Spin);
    }

    // INVENTORY: render.2.1
    #[test]
    fn imports_from_nixos_origin() {
        let mut record = Record::default();
        record.segments = vec!["imports".into()];
        record.origin = "modules.nixos.audio".into();
        record.value = "[ ]".into();
        assert_eq!(choose_widget(&record, None), WidgetKind::NixosModules);
    }

    // INVENTORY: render.2.2
    #[test]
    fn imports_from_home_origin() {
        let mut record = Record::default();
        record.segments = vec!["imports".into()];
        record.origin = "modules.homeManager.shell".into();
        record.value = "[ ]".into();
        assert_eq!(choose_widget(&record, None), WidgetKind::HmModules);
    }

    // INVENTORY: render.2.3
    #[test]
    fn origin_only_applies_to_imports() {
        let mut record = Record::default();
        record.segments = vec!["services".into(), "foo".into()];
        record.origin = "modules.nixos.audio".into();
        record.value = "[ ]".into();
        assert_eq!(choose_widget(&record, None), WidgetKind::List);
    }

    // INVENTORY: render.2.4
    #[test]
    fn imports_without_module_origin() {
        let mut record = Record::default();
        record.segments = vec!["imports".into()];
        record.origin = "other".into();
        record.value = "[ ]".into();
        assert_eq!(choose_widget(&record, None), WidgetKind::List);
    }

    // INVENTORY: render.3.1
    #[test]
    fn type_one_of_is_dropdown() {
        assert_eq!(
            choose_widget(&Record::default(), Some("one of [\"a\" \"b\"]")),
            WidgetKind::Dropdown
        );
    }

    // INVENTORY: render.3.2
    #[test]
    fn type_list_of_package_is_packages() {
        assert_eq!(
            choose_widget(&Record::default(), Some("list of package")),
            WidgetKind::Packages
        );
    }

    // INVENTORY: render.3.3
    #[test]
    fn type_list_is_list() {
        assert_eq!(
            choose_widget(&Record::default(), Some("list of string")),
            WidgetKind::List
        );
    }

    // INVENTORY: render.3.4
    #[test]
    fn type_package_is_package() {
        assert_eq!(
            choose_widget(&Record::default(), Some("package")),
            WidgetKind::Package
        );
    }

    // INVENTORY: render.3.5
    #[test]
    fn type_path_is_path() {
        assert_eq!(
            choose_widget(&Record::default(), Some("path")),
            WidgetKind::Path
        );
    }

    // INVENTORY: render.3.6
    #[test]
    fn type_bool_is_switch() {
        assert_eq!(
            choose_widget(&Record::default(), Some("bool")),
            WidgetKind::Switch
        );
    }

    // INVENTORY: render.3.7
    #[test]
    fn numeric_types_are_spin() {
        for type_str in ["int", "float", "number"] {
            assert_eq!(
                choose_widget(&Record::default(), Some(type_str)),
                WidgetKind::Spin,
                "type {type_str} did not become spin"
            );
        }
    }

    // INVENTORY: render.3.8
    #[test]
    fn composite_types_are_submodule() {
        for type_str in ["submodule", "attribute set", "attrs"] {
            assert_eq!(
                choose_widget(&Record::default(), Some(type_str)),
                WidgetKind::Submodule,
                "type {type_str} did not become submodule"
            );
        }
    }

    // INVENTORY: render.3.9
    #[test]
    fn unknown_types_return_none() {
        assert_eq!(widget_from_type("unheard-of"), None);
    }

    // INVENTORY: render.4.1
    #[test]
    fn boolean_value_is_switch() {
        let mut record = Record::default();
        record.value = "true".into();
        assert_eq!(choose_widget(&record, None), WidgetKind::Switch);
    }

    // INVENTORY: render.4.2
    #[test]
    fn numeric_values_are_spin() {
        for value in ["42", "3.5"] {
            let mut record = Record::default();
            record.value = value.into();
            assert_eq!(choose_widget(&record, None), WidgetKind::Spin);
        }
    }

    // INVENTORY: render.4.3
    #[test]
    fn string_value_is_text() {
        let mut record = Record::default();
        record.value = "\"hello\"".into();
        assert_eq!(choose_widget(&record, None), WidgetKind::Text);
    }

    // INVENTORY: render.4.4
    #[test]
    fn list_value_is_list() {
        let mut record = Record::default();
        record.value = "[ \"a\" \"b\" ]".into();
        assert_eq!(choose_widget(&record, None), WidgetKind::List);
    }

    // INVENTORY: render.4.5
    #[test]
    fn attrset_value_is_submodule() {
        let mut record = Record::default();
        record.value = "{ a = 1; }".into();
        assert_eq!(choose_widget(&record, None), WidgetKind::Submodule);
    }

    // INVENTORY: render.4.6
    #[test]
    fn other_values_are_raw() {
        for value in ["null", "x: x"] {
            let mut record = Record::default();
            record.value = value.into();
            assert_eq!(choose_widget(&record, None), WidgetKind::Raw);
        }
    }

    // INVENTORY: render.5.2
    #[test]
    fn icon_and_cursor_are_kebab_case() {
        assert_eq!(widget_name(WidgetKind::IconTheme), "icon-theme");
        assert_eq!(widget_name(WidgetKind::CursorTheme), "cursor-theme");
    }

    // INVENTORY: render.5.4
    #[test]
    fn module_kinds_are_kebab_case() {
        assert_eq!(widget_name(WidgetKind::NixosModules), "nixos-modules");
        assert_eq!(widget_name(WidgetKind::HmModules), "hm-modules");
    }

    // INVENTORY: render.6.2
    #[test]
    fn parse_accepts_concatenated_names() {
        assert_eq!(
            parse_widget("gridconfiguration"),
            Some(WidgetKind::GridConfiguration)
        );
    }

    // INVENTORY: render.6.3
    #[test]
    fn parse_rejects_unknown_names() {
        assert_eq!(parse_widget("teleporter"), None);
    }

    // INVENTORY: render.6.5
    #[test]
    fn parse_ignores_the_letter_case() {
        assert_eq!(parse_widget("Switch"), Some(WidgetKind::Switch));
        assert_eq!(parse_widget("SWITCH"), Some(WidgetKind::Switch));
    }

    // INVENTORY: render.7.1
    #[test]
    fn switch_value_validation() {
        let record = Record::default();
        assert_eq!(
            serialize(&record, WidgetKind::Switch, &Value::Bool(true)).unwrap(),
            "true"
        );
        assert_eq!(
            serialize(&record, WidgetKind::Switch, &Value::String("true".into())).unwrap(),
            "true"
        );
        assert_eq!(
            serialize(&record, WidgetKind::Switch, &Value::Bool(false)).unwrap(),
            "false"
        );
        assert_eq!(
            serialize(&record, WidgetKind::Switch, &Value::String("yes".into())).unwrap(),
            "false"
        );
    }

    // INVENTORY: render.7.2
    #[test]
    fn choice_literal_rules() {
        for raw in ["true", "false", "null", "42"] {
            assert_eq!(choice_literal(raw), raw);
        }
        assert_eq!(choice_literal("word"), "\"word\"");
    }

    // INVENTORY: render.7.3
    #[test]
    fn spin_digits_inference() {
        let mut declared = Record::default();
        declared.spec.digits = Some(2);
        assert_eq!(
            serialize(&declared, WidgetKind::Spin, &json!(1.5)).unwrap(),
            "1.50"
        );
        let mut scanned = Record::default();
        scanned.value = "1.25".into();
        assert_eq!(
            serialize(&scanned, WidgetKind::Spin, &json!(1.25)).unwrap(),
            "1.25"
        );
    }

    // INVENTORY: render.7.6
    #[test]
    fn path_literal_rules() {
        assert_eq!(path_literal("./x"), "./x");
        assert_eq!(path_literal("../y"), "../y");
        assert_eq!(path_literal("/z"), "/z");
        assert_eq!(path_literal("plain"), "\"plain\"");
    }

    // INVENTORY: render.7.7
    #[test]
    fn package_literal_rules() {
        assert_eq!(package_literal("git"), "pkgs.git");
        assert_eq!(package_literal("pkgs.custom.thing"), "pkgs.custom.thing");
    }

    // INVENTORY: render.7.8
    #[test]
    fn list_literal_rules() {
        let items = vec![
            "pkgs.git".to_string(),
            "\"word\"".to_string(),
            "\"\"".to_string(),
        ];
        assert_eq!(list_literal(&items, false), "[ pkgs.git \"word\" ]");
    }

    // INVENTORY: render.8.1
    #[test]
    fn table_requires_rows() {
        let mut record = Record::default();
        record.spec.columns = Some(vec!["name".into()]);
        let error = serialize_table(&record, false, &json!({})).unwrap_err();
        assert!(error.contains("table value must contain rows"), "{error}");
    }

    // INVENTORY: render.8.2
    #[test]
    fn table_requires_columns() {
        let record = Record::default();
        let value = json!({"rows": [{"key": "one", "fields": {}}]});
        let error = serialize_table(&record, false, &value).unwrap_err();
        assert!(error.contains("table has no columns"), "{error}");
    }

    // INVENTORY: render.8.3
    #[test]
    fn attrset_table_row_shape() {
        let mut record = Record::default();
        record.spec.columns = Some(vec!["name".into()]);
        let value = json!({"rows": [{"key": "alice", "fields": {"name": "Alice"}}]});
        assert_eq!(
            serialize_table(&record, false, &value).unwrap(),
            "{ \"alice\" = { \"name\" = \"Alice\"; }; }"
        );
    }

    // INVENTORY: render.8.7
    #[test]
    fn table_writes_empty_and_null_cells() {
        let mut record = Record::default();
        record.spec.columns = Some(vec!["note".into(), "missing".into()]);
        let value = json!({"rows": [{"key": "one", "fields": {"note": "", "missing": null}}]});
        let rendered = serialize_table(&record, false, &value).unwrap();
        assert!(rendered.contains("\"note\" = \"\";"), "{rendered}");
        assert!(rendered.contains("\"missing\" = null;"), "{rendered}");
    }

    #[test]
    fn table_icon_null_is_unquoted() {
        let mut record = Record::default();
        record.spec.columns = Some(vec!["icon".into(), "badge".into()]);
        record.spec.column_types = Some(vec!["icon".into(), "icon".into()]);
        let value = json!({"rows": [{"key": "one", "fields": {"icon": null, "badge": ""}}]});
        let rendered = serialize_table(&record, false, &value).unwrap();
        assert!(rendered.contains("\"icon\" = null;"), "{rendered}");
        assert!(rendered.contains("\"badge\" = null;"), "{rendered}");
        assert!(!rendered.contains("\"null\""), "{rendered}");
    }

    // INVENTORY: render.9.3
    #[test]
    fn table_item_equals_any() {
        let mut record = Record::default();
        record.spec.columns = Some(vec!["name".into()]);
        let value = json!({"rows": [{
            "key": "one",
            "visibleWhen": {"path": "services.demo", "equalsAny": ["a", "b"]},
            "fields": {"name": "one"}
        }]});
        let rendered = serialize_table(&record, false, &value).unwrap();
        assert!(
            rendered.contains("visibleWhen.equals = [ \"a\" \"b\" ];"),
            "{rendered}"
        );
    }

    // INVENTORY: render.9.4
    #[test]
    fn table_item_not_equals() {
        let mut record = Record::default();
        record.spec.columns = Some(vec!["name".into()]);
        let value = json!({"rows": [{
            "key": "one",
            "visibleWhen": {"notEquals": "off"},
            "fields": {"name": "one"}
        }]});
        let rendered = serialize_table(&record, false, &value).unwrap();
        assert!(
            rendered.contains("visibleWhen.notEquals = off;"),
            "{rendered}"
        );
    }

    // INVENTORY: render.9.5
    #[test]
    fn table_item_without_directives() {
        let mut record = Record::default();
        record.spec.columns = Some(vec!["name".into()]);
        let value = json!({"rows": [{"key": "one", "fields": {"name": "one"}}]});
        let rendered = serialize_table(&record, false, &value).unwrap();
        assert!(!rendered.contains("@table-item"), "{rendered}");
    }

    // INVENTORY: render.9.6
    #[test]
    fn new_table_row_is_visible() {
        let mut record = Record::default();
        record.spec.columns = Some(vec!["name".into()]);
        let value = json!({"rows": [{"key": "one", "hidden": false, "fields": {"name": "one"}}]});
        let rendered = serialize_table(&record, false, &value).unwrap();
        assert!(!rendered.contains("hidden = true"), "{rendered}");
    }

    // INVENTORY: render.10.1
    #[test]
    fn mounts_require_rows() {
        let record = Record::default();
        let error = serialize_mounts(&record, &json!({})).unwrap_err();
        assert!(error.contains("mount value must contain rows"), "{error}");
    }

    // INVENTORY: render.10.2
    #[test]
    fn mounts_require_a_mountpoint() {
        let record = Record::default();
        let value = json!({"rows": [{"key": "", "device": "/dev/sda1"}]});
        let error = serialize_mounts(&record, &value).unwrap_err();
        assert!(error.contains("every mount needs a mountpoint"), "{error}");
    }

    // INVENTORY: render.10.3
    #[test]
    fn mounts_require_absolute_paths() {
        let record = Record::default();
        let value = json!({"rows": [{"key": "mnt/data", "device": "/dev/sda1"}]});
        let error = serialize_mounts(&record, &value).unwrap_err();
        assert!(error.contains("not an absolute path"), "{error}");
    }

    // INVENTORY: render.10.7
    #[test]
    fn mount_serializes_all_fields() {
        let record = Record::default();
        let value = json!({"rows": [{
            "key": "/mnt/data",
            "device": "/dev/sdb1",
            "fsType": "ext4",
            "options": ["rw"],
            "neededForBoot": true
        }]});
        let rendered = serialize_mounts(&record, &value).unwrap();
        assert!(rendered.contains("/mnt/data"), "{rendered}");
        assert!(rendered.contains("/dev/sdb1"), "{rendered}");
        assert!(rendered.contains("ext4"), "{rendered}");
        assert!(rendered.contains("rw"), "{rendered}");
        assert!(rendered.contains("neededForBoot = true"), "{rendered}");
    }

    // INVENTORY: render.11.1
    #[test]
    fn initial_boolean_literals() {
        assert_eq!(literal_for_widget(WidgetKind::Switch, ""), "false");
        assert_eq!(literal_for_widget(WidgetKind::Switch, "true"), "true");
        assert_eq!(literal_for_widget(WidgetKind::SecureBoot, ""), "false");
    }

    // INVENTORY: render.11.2
    #[test]
    fn initial_numeric_literals() {
        assert_eq!(literal_for_widget(WidgetKind::Spin, "4"), "4");
        assert_eq!(literal_for_widget(WidgetKind::Slider, ""), "0");
    }

    // INVENTORY: render.11.3
    #[test]
    fn initial_string_literals() {
        for widget in [
            WidgetKind::Text,
            WidgetKind::Multiline,
            WidgetKind::Color,
            WidgetKind::Font,
            WidgetKind::IconTheme,
            WidgetKind::CursorTheme,
            WidgetKind::Facter,
        ] {
            assert_eq!(literal_for_widget(widget, ""), "\"\"");
        }
    }

    // INVENTORY: render.11.5
    #[test]
    fn initial_media_literals() {
        assert_eq!(literal_for_widget(WidgetKind::Wallpaper, "null"), "null");
        assert_eq!(
            literal_for_widget(WidgetKind::File, "./wall.png"),
            "./wall.png"
        );
    }

    // INVENTORY: render.11.6
    #[test]
    fn initial_choice_literals() {
        assert_eq!(literal_for_widget(WidgetKind::Dropdown, "true"), "true");
        assert_eq!(literal_for_widget(WidgetKind::Radio, "42"), "42");
    }

    // INVENTORY: render.11.7
    #[test]
    fn initial_composite_literals() {
        assert_eq!(literal_for_widget(WidgetKind::Packages, ""), "[]");
        assert_eq!(literal_for_widget(WidgetKind::Users, ""), "{ }");
    }

    // INVENTORY: render.11.8
    #[test]
    fn initial_expression_literals() {
        for widget in [
            WidgetKind::TableAttrset,
            WidgetKind::Mounts,
            WidgetKind::Menu,
            WidgetKind::Bar,
            WidgetKind::Dock,
            WidgetKind::GridConfiguration,
        ] {
            assert_eq!(literal_for_widget(widget, ""), "\"\"");
        }
    }

    // INVENTORY: render.12.2
    #[test]
    fn package_expression_is_preserved() {
        assert_eq!(
            package_literal("lib.getExe pkgs.foo"),
            "lib.getExe pkgs.foo"
        );
    }

    // INVENTORY: render.12.3
    #[test]
    fn path_expression_rules() {
        assert_eq!(path_literal("./x"), "./x");
        assert_eq!(path_literal("../y"), "../y");
        assert_eq!(path_literal("/z"), "/z");
        assert_eq!(path_literal("plain"), "\"plain\"");
    }

    // INVENTORY: render.12.4
    #[test]
    fn list_expression_and_string() {
        let items = vec!["pkgs.git".to_string(), "\"word\"".to_string()];
        assert_eq!(list_literal(&items, false), "[ pkgs.git \"word\" ]");
    }

    // INVENTORY: render.12.5
    #[test]
    fn empty_list_literal() {
        assert_eq!(list_literal(&[], false), "[]");
    }
}

/// Render an initial text value for the add-option dialog. This mirrors the
/// desktop helper so a new control starts with the same literal shape.
pub fn literal_for_widget(widget: WidgetKind, value: &str) -> String {
    let text = value.trim();
    match widget {
        WidgetKind::Switch | WidgetKind::SecureBoot => {
            if matches!(text, "true" | "false") {
                text.to_string()
            } else {
                "false".to_string()
            }
        }
        WidgetKind::Spin | WidgetKind::Slider => {
            if text.parse::<f64>().is_ok() {
                text.to_string()
            } else {
                "0".to_string()
            }
        }
        WidgetKind::Text
        | WidgetKind::Multiline
        | WidgetKind::Color
        | WidgetKind::Font
        | WidgetKind::IconTheme
        | WidgetKind::CursorTheme
        | WidgetKind::Facter => string_literal(value),
        WidgetKind::Path => path_literal(value),
        WidgetKind::Wallpaper | WidgetKind::File => {
            if text == "null" {
                "null".to_string()
            } else {
                path_literal(value)
            }
        }
        WidgetKind::Dropdown | WidgetKind::Radio => choice_literal(value),
        WidgetKind::Packages => {
            let items = value::list_items(value).unwrap_or_else(|| vec![text.to_string()]);
            list_literal(&items, true)
        }
        WidgetKind::Package => package_literal(value),
        WidgetKind::Users => {
            if text.is_empty() {
                "{ }".to_string()
            } else {
                expr_literal(value)
            }
        }
        _ => expr_literal(value),
    }
}

#[cfg(test)]
mod literal_tests {
    use super::*;

    // INVENTORY: render.11.4
    // INVENTORY: render.12.1
    #[test]
    fn renders_initial_values_for_add_option() {
        assert_eq!(literal_for_widget(WidgetKind::Switch, "true"), "true");
        assert_eq!(literal_for_widget(WidgetKind::Text, "hello"), "\"hello\"");
        assert_eq!(literal_for_widget(WidgetKind::Package, "git"), "pkgs.git");
        assert_eq!(
            literal_for_widget(WidgetKind::Dropdown, "gnome"),
            "\"gnome\""
        );
        assert_eq!(literal_for_widget(WidgetKind::Path, "/tmp/x"), "/tmp/x");
    }
}
