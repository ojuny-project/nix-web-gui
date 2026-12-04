use std::path::{Component, Path, PathBuf};

use base64::Engine as _;
use nix_settings_gui::dsl::WidgetKind;
use serde_json::{json, Value};

use crate::paths;
use crate::session::SettingsSession;

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "svg", "gif"];
const FILE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "svg", "pdf", "txt", "md"];
const MAX_UPLOAD_BYTES: usize = 32 * 1024 * 1024;

pub fn list(session: &mut SettingsSession, option_path: &str) -> Result<Value, String> {
    let record = session
        .record(option_path)
        .cloned()
        .ok_or_else(|| format!("unknown option path: {option_path}"))?;
    let (directory, extensions) = media_directory(session, &record)?;
    let root = session_root(session)?;
    let directory = directory
        .canonicalize()
        .map_err(|error| format!("cannot resolve {}: {error}", directory.display()))?;
    if !directory.starts_with(&root) {
        return Err("media directory is outside the configuration root".to_string());
    }

    let mut files = Vec::new();
    let entries = std::fs::read_dir(&directory)
        .map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !extensions.iter().any(|candidate| candidate == &extension) {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        let value = path
            .strip_prefix(&directory)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        files.push(json!({
            "name": name,
            "value": value,
            "path": path.display().to_string(),
        }));
    }
    files.sort_by(|left, right| {
        left["name"]
            .as_str()
            .unwrap_or_default()
            .cmp(right["name"].as_str().unwrap_or_default())
    });

    let (presets, preset_error) = if record.spec.preset_source.is_some() {
        match session.wallpaper_presets(option_path) {
            Ok(presets) => (
                presets
                    .iter()
                    .map(|preset| {
                        let preview = Path::new(&preset.path)
                            .metadata()
                            .ok()
                            .filter(|metadata| metadata.len() <= 4 * 1024 * 1024)
                            .and_then(|_| encode_file(Path::new(&preset.path)).ok());
                        json!({
                            "name": preset.name,
                            "label": preset.label,
                            "path": preset.path,
                            "preview": preview,
                        })
                    })
                    .collect::<Vec<_>>(),
                Value::Null,
            ),
            Err(error) => (Vec::new(), json!(error)),
        }
    } else {
        (Vec::new(), Value::Null)
    };

    Ok(json!({ "files": files, "presets": presets, "presetError": preset_error }))
}

pub fn read(
    session: &SettingsSession,
    option_path: Option<&str>,
    path: &str,
) -> Result<Value, String> {
    let root = session_root(session)?;
    let path = paths::confine(&root, Path::new(path)).map_err(|error| error.to_string())?;
    if let Some(option_path) = option_path.filter(|value| !value.is_empty()) {
        let record = session
            .record(option_path)
            .ok_or_else(|| format!("unknown option path: {option_path}"))?;
        let (directory, _) = media_directory(session, record)?;
        let directory = directory
            .canonicalize()
            .map_err(|error| format!("cannot resolve {}: {error}", directory.display()))?;
        if !path.starts_with(&directory) {
            return Err("preview path is outside the media directory".to_string());
        }
    }
    encode_file(&path)
}

/// Read one file from a media directory by name, used by table icon cells.
pub fn read_named(
    session: &SettingsSession,
    option_path: &str,
    name: &str,
) -> Result<Value, String> {
    let record = session
        .record(option_path)
        .ok_or_else(|| format!("unknown option path: {option_path}"))?;
    let (directory, _) = media_directory(session, record)?;
    let name = safe_file_name(name)?;
    let root = session_root(session)?;
    let directory = directory
        .canonicalize()
        .map_err(|error| format!("cannot resolve {}: {error}", directory.display()))?;
    let path = paths::confine(&root, &directory.join(name)).map_err(|error| error.to_string())?;
    if !path.starts_with(&directory) {
        return Err("preview path is outside the media directory".to_string());
    }
    encode_file(&path)
}

fn encode_file(path: &Path) -> Result<Value, String> {
    if !path.is_file() {
        return Err("preview path is not a file".to_string());
    }
    let data =
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mime = mime_for(path);
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    Ok(json!({ "mime": mime, "data": encoded }))
}

/// Decode and write one uploaded file into the widget's media directory.
/// The file name is reduced to its final component, so a caller cannot escape
/// the directory with separators or `..`.
pub fn upload(
    session: &SettingsSession,
    option_path: &str,
    name: &str,
    encoded: &str,
) -> Result<Value, String> {
    let record = session
        .record(option_path)
        .ok_or_else(|| format!("unknown option path: {option_path}"))?;
    let (directory, extensions) = media_directory(session, record)?;
    let name = safe_file_name(name)?;
    ensure_extension(&name, &extensions)?;

    let data = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|error| format!("invalid upload data: {error}"))?;
    if data.is_empty() {
        return Err("the uploaded file is empty".to_string());
    }
    if data.len() > MAX_UPLOAD_BYTES {
        return Err(format!(
            "the uploaded file is larger than {} MiB",
            MAX_UPLOAD_BYTES / 1024 / 1024
        ));
    }

    let root = session_root(session)?;
    let target = crate::paths::confine_new(&root, &directory.join(&name))
        .map_err(|error| error.to_string())?;
    std::fs::write(&target, data)
        .map_err(|error| format!("cannot write {}: {error}", target.display()))?;
    stage(&root, &target);
    Ok(json!({
        "name": name,
        "value": name,
        "path": target.display().to_string(),
    }))
}

/// Remove one file from the widget's media directory.
pub fn delete(session: &SettingsSession, option_path: &str, name: &str) -> Result<Value, String> {
    let record = session
        .record(option_path)
        .ok_or_else(|| format!("unknown option path: {option_path}"))?;
    let (directory, extensions) = media_directory(session, record)?;
    let name = safe_file_name(name)?;
    ensure_extension(&name, &extensions)?;

    let root = session_root(session)?;
    let directory = directory
        .canonicalize()
        .map_err(|error| format!("cannot resolve {}: {error}", directory.display()))?;
    let target =
        paths::confine(&root, &directory.join(&name)).map_err(|error| error.to_string())?;
    if !target.starts_with(&directory) {
        return Err("file is outside the media directory".to_string());
    }
    if !target.is_file() {
        return Err("media file does not exist".to_string());
    }
    std::fs::remove_file(&target)
        .map_err(|error| format!("cannot remove {}: {error}", target.display()))?;
    stage(&root, &target);
    Ok(json!({ "deleted": name }))
}

/// Copy one icon or media file to a unique sibling name in the same media
/// directory. The new name is returned as both `name` and `value`.
pub fn copy_icon(
    session: &SettingsSession,
    option_path: &str,
    name: &str,
) -> Result<Value, String> {
    let record = session
        .record(option_path)
        .ok_or_else(|| format!("unknown option path: {option_path}"))?;
    let (directory, extensions) = media_directory(session, record)?;
    let name = safe_file_name(name)?;
    ensure_extension(&name, &extensions)?;

    let root = session_root(session)?;
    let directory = directory
        .canonicalize()
        .map_err(|error| format!("cannot resolve {}: {error}", directory.display()))?;
    let source =
        paths::confine(&root, &directory.join(&name)).map_err(|error| error.to_string())?;
    if !source.starts_with(&directory) {
        return Err("file is outside the media directory".to_string());
    }
    if !source.is_file() {
        return Err("media file does not exist".to_string());
    }

    let target_name = copy_name(&directory, &name);
    let target = crate::paths::confine_new(&root, &directory.join(&target_name))
        .map_err(|error| error.to_string())?;
    std::fs::copy(&source, &target)
        .map_err(|error| format!("cannot copy {}: {error}", target.display()))?;
    stage(&root, &target);
    Ok(json!({
        "name": target_name,
        "value": target_name,
        "path": target.display().to_string(),
        "copiedFrom": name,
    }))
}

/// Remove one icon or media file from the same media directory.
pub fn delete_icon(
    session: &SettingsSession,
    option_path: &str,
    name: &str,
) -> Result<Value, String> {
    delete(session, option_path, name)?;
    Ok(json!({
        "name": name,
        "value": name,
        "deleted": name,
    }))
}

fn copy_name(directory: &Path, name: &str) -> String {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("icon");
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    let mut index = 1;
    loop {
        let candidate = if index == 1 {
            format!("{stem}-copy.{extension}")
        } else {
            format!("{stem}-copy-{index}.{extension}")
        };
        if !directory.join(&candidate).exists() {
            return candidate;
        }
        index += 1;
    }
}

fn stage(root: &Path, path: &Path) {
    if let Ok(relative) = path.strip_prefix(root) {
        let _ = std::process::Command::new("git")
            .args(["add", "-A", "--"])
            .arg(relative)
            .current_dir(root)
            .output();
    }
}

fn session_root(session: &SettingsSession) -> Result<PathBuf, String> {
    Path::new(&session.root)
        .canonicalize()
        .map_err(|error| format!("cannot resolve root: {error}"))
}

/// The directory declared by a wallpaper, file, or icon widget, plus the
/// extensions the widget accepts. The relative directory may not be absolute
/// or contain `..`, so a module comment cannot point outside the flake.
fn media_directory(
    session: &SettingsSession,
    record: &nix_settings_gui::model::Record,
) -> Result<(PathBuf, Vec<String>), String> {
    let (relative_dir, extensions): (String, Vec<String>) = match record.spec.widget {
        Some(WidgetKind::Wallpaper) => (
            record
                .spec
                .wallpaper_dir
                .clone()
                .unwrap_or_else(|| "./wallpapers".to_string()),
            IMAGE_EXTENSIONS.iter().map(|ext| ext.to_string()).collect(),
        ),
        Some(WidgetKind::File) => (
            record
                .spec
                .file_dir
                .clone()
                .unwrap_or_else(|| "./files".to_string()),
            record
                .spec
                .file_extensions
                .clone()
                .unwrap_or_else(|| FILE_EXTENSIONS.iter().map(|ext| ext.to_string()).collect()),
        ),
        Some(WidgetKind::TableAttrset | WidgetKind::TableList)
            if record
                .spec
                .column_types
                .as_ref()
                .map(|types| types.iter().any(|kind| kind == "icon" || kind == "image"))
                .unwrap_or(false) =>
        {
            (
                record
                    .spec
                    .icon_dir
                    .clone()
                    .unwrap_or_else(|| "./icons".to_string()),
                IMAGE_EXTENSIONS.iter().map(|ext| ext.to_string()).collect(),
            )
        }
        _ => return Err("option is not a media picker".to_string()),
    };

    let relative = Path::new(&relative_dir);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::RootDir))
    {
        return Err("media directory must stay inside the module directory".to_string());
    }

    let module_dir = Path::new(&record.file)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(&session.root));
    let root = session_root(session)?;
    let module_dir = module_dir
        .canonicalize()
        .map_err(|error| format!("cannot resolve {}: {error}", module_dir.display()))?;
    if !module_dir.starts_with(&root) {
        return Err("module directory is outside the configuration root".to_string());
    }
    Ok((module_dir.join(relative), extensions))
}

fn safe_file_name(name: &str) -> Result<String, String> {
    let path = Path::new(name);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "invalid file name".to_string())?;
    if file_name != name || name.starts_with('.') {
        return Err("invalid file name".to_string());
    }
    Ok(file_name.to_string())
}

fn ensure_extension(name: &str, extensions: &[String]) -> Result<(), String> {
    let extension = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if extensions.iter().any(|candidate| candidate == &extension) {
        Ok(())
    } else {
        Err(format!(
            "{} is not one of the accepted extensions: {}",
            name,
            extensions.join(", ")
        ))
    }
}

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "txt" | "md" => "text/plain",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    // INVENTORY: media.3.2
    // INVENTORY: media.3.3
    #[test]
    fn rejects_unsafe_file_names() {
        assert!(safe_file_name("../escape.png").is_err());
        assert!(safe_file_name("nested/file.png").is_err());
        assert!(safe_file_name(".hidden.png").is_err());
        assert_eq!(safe_file_name("wall.png").unwrap(), "wall.png");
    }

    // INVENTORY: media.3.4
    #[test]
    fn enforces_the_accepted_extensions() {
        let extensions = vec!["png".to_string()];
        assert!(ensure_extension("wall.png", &extensions).is_ok());
        assert!(ensure_extension("wall.exe", &extensions).is_err());
    }

    #[test]
    fn uploads_into_the_wallpaper_directory() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-upload-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules/wallpapers")).unwrap();
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"wallpaper\"; wallpaperDir = \"./wallpapers\"; */\n  ojuny.wallpaper = null;\n}\n",
        )
        .unwrap();
        let session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(b"png-bytes");
        let written = upload(&session, "ojuny.wallpaper", "wall.png", &data).unwrap();
        assert_eq!(written["value"], "wall.png");
        assert!(root.join("modules/wallpapers/wall.png").is_file());

        assert!(upload(&session, "ojuny.wallpaper", "../escape.png", &data).is_err());
        assert!(upload(&session, "ojuny.wallpaper", "wall.exe", &data).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    fn icon_session(label: &str) -> (PathBuf, SettingsSession) {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-icon-{}-{:?}-{label}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules/icons")).unwrap();
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"table-list\"; columns = [ \"name\" \"icon\" ]; columnTypes = [ \"str\" \"icon\" ]; iconDir = \"./icons\"; */\n  ojuny.icons = [ { name = \"one\"; icon = \"./icons/one.png\"; } ];\n}\n",
        )
        .unwrap();
        let session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        (std::fs::canonicalize(root).unwrap(), session)
    }

    #[test]
    fn icon_copy_and_delete_reject_unsafe_names() {
        let (root, session) = icon_session("reject");
        assert!(copy_icon(&session, "ojuny.icons", "../escape.png").is_err());
        assert!(copy_icon(&session, "ojuny.icons", "one.exe").is_err());
        assert!(delete_icon(&session, "ojuny.icons", "../escape.png").is_err());
        assert!(delete_icon(&session, "ojuny.icons", "one.exe").is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.5.2
    // INVENTORY: media.5.3
    // INVENTORY: media.5.4
    // INVENTORY: rpc.14.5
    use std::process::Command;

    fn media_root(label: &str, option: &str) -> (PathBuf, SettingsSession) {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-media-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules/wallpapers")).unwrap();
        std::fs::create_dir_all(root.join("modules/files")).unwrap();
        std::fs::create_dir_all(root.join("modules/icons")).unwrap();
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            format!(
                "/* @menu displayname = \"Test\"; */\n{{ ... }}: {{\n  /* {option} */\n  demo.value = null;\n}}\n"
            ),
        )
        .unwrap();
        let session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        (std::fs::canonicalize(root).unwrap(), session)
    }

    fn wallpaper(label: &str) -> (PathBuf, SettingsSession) {
        media_root(
            label,
            "@option widget = \"wallpaper\"; wallpaperDir = \"./wallpapers\";",
        )
    }

    fn file_widget(label: &str, extra: &str) -> (PathBuf, SettingsSession) {
        media_root(
            label,
            &format!("@option widget = \"file\"; fileDir = \"./files\"; {extra}"),
        )
    }

    fn icon_widget(label: &str, dir: &str) -> (PathBuf, SettingsSession) {
        media_root(
            label,
            &format!(
                "@option widget = \"table-list\"; columns = [ \"name\" \"icon\" ]; columnTypes = [ \"str\" \"icon\" ]; iconDir = \"{dir}\";"
            ),
        )
    }

    fn encoded(body: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(body)
    }

    // INVENTORY: media.1.1
    // INVENTORY: media.1.2
    // INVENTORY: media.1.3
    #[test]
    fn lists_sorted_accepted_files_and_nested_values() {
        let (root, mut session) = wallpaper("list");
        let dir = root.join("modules/wallpapers");
        std::fs::write(dir.join("b.png"), b"b").unwrap();
        std::fs::write(dir.join("a.png"), b"a").unwrap();
        std::fs::write(dir.join("notes.exe"), b"x").unwrap();
        std::fs::create_dir_all(dir.join("nested")).unwrap();
        std::fs::write(dir.join("nested/c.png"), b"c").unwrap();
        let value = list(&mut session, "demo.value").unwrap();
        let names: Vec<&str> = value["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["a.png", "b.png"]);
        let files = value["files"].as_array().unwrap();
        assert_eq!(files[0]["value"], "a.png");
        assert!(files[0]["path"].as_str().unwrap().ends_with("a.png"));
        assert!(!files.iter().any(|entry| entry["name"] == "notes.exe"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.1.4
    // INVENTORY: media.1.7
    // INVENTORY: media.8.4
    // INVENTORY: media.8.5
    #[test]
    fn list_rejects_bad_directories_and_unknown_paths() {
        let (root, mut session) = media_root(
            "list-bad",
            "@option widget = \"wallpaper\"; wallpaperDir = \"/etc\";",
        );
        let error = list(&mut session, "demo.value").unwrap_err();
        assert!(
            error.contains("must stay inside the module directory"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(root);

        let (root, mut session) = media_root(
            "list-parent",
            "@option widget = \"wallpaper\"; wallpaperDir = \"../outside\";",
        );
        let error = list(&mut session, "demo.value").unwrap_err();
        assert!(
            error.contains("must stay inside the module directory"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(root);

        let (root, mut session) = wallpaper("list-unknown");
        let error = list(&mut session, "missing.path").unwrap_err();
        assert!(error.contains("unknown option path"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.1.5
    // INVENTORY: media.1.6
    #[test]
    fn presets_are_only_read_when_declared() {
        let (root, mut session) = wallpaper("presets-none");
        std::fs::write(root.join("modules/wallpapers/a.png"), b"a").unwrap();
        let value = list(&mut session, "demo.value").unwrap();
        assert!(value["presets"].as_array().unwrap().is_empty());
        assert!(value["presetError"].is_null());
        let _ = std::fs::remove_dir_all(root);

        let (root, mut session) = media_root(
            "presets",
            "@option widget = \"wallpaper\"; wallpaperDir = \"./wallpapers\"; presetSource = \"missing-preset-source\"; presetOption = \"demo.preset\";",
        );
        std::fs::write(root.join("modules/wallpapers/a.png"), b"a").unwrap();
        let value = list(&mut session, "demo.value").unwrap();
        assert_eq!(value["files"].as_array().unwrap().len(), 1);
        assert!(!value["presetError"].is_null() || value["presets"].as_array().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.2.1
    // INVENTORY: media.2.4
    // INVENTORY: media.5.1
    #[test]
    fn reads_files_as_base64_with_a_mime() {
        let (root, session) = wallpaper("read");
        let file = root.join("modules/wallpapers/a.png");
        std::fs::write(&file, [1u8, 2, 3]).unwrap();
        let value = read(&session, Some("demo.value"), file.to_str().unwrap()).unwrap();
        assert_eq!(value["mime"], "image/png");
        assert_eq!(value["data"], encoded(&[1u8, 2, 3]));
        assert!(read(
            &session,
            Some("demo.value"),
            root.join("modules/wallpapers").to_str().unwrap()
        )
        .is_err());
        assert!(read(
            &session,
            Some("demo.value"),
            root.join("modules/wallpapers/missing.png")
                .to_str()
                .unwrap()
        )
        .is_err());
        assert_eq!(
            read_named(&session, "demo.value", "a.png").unwrap()["mime"],
            "image/png"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.2.2
    // INVENTORY: media.2.3
    #[test]
    fn read_rejects_paths_outside_the_media_directory() {
        let (root, session) = wallpaper("read-outside");
        std::fs::write(root.join("modules/files/other.png"), b"x").unwrap();
        let outside = root.join("modules/files/other.png");
        let error = read(&session, Some("demo.value"), outside.to_str().unwrap()).unwrap_err();
        assert_eq!(error, "preview path is outside the media directory");
        assert!(read(&session, None, "/etc/passwd").is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.2.5
    #[test]
    fn read_maps_the_supported_mime_types() {
        let (root, session) = wallpaper("mime");
        let cases = [
            ("a.png", "image/png"),
            ("a.jpg", "image/jpeg"),
            ("a.webp", "image/webp"),
            ("a.gif", "image/gif"),
            ("a.svg", "image/svg+xml"),
            ("a.pdf", "application/pdf"),
            ("a.txt", "text/plain"),
            ("a.md", "text/plain"),
        ];
        for (name, mime) in cases {
            let file = root.join("modules/wallpapers").join(name);
            std::fs::write(&file, b"x").unwrap();
            assert_eq!(
                read(&session, None, file.to_str().unwrap()).unwrap()["mime"],
                mime
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.3.1
    // INVENTORY: media.4.1
    // INVENTORY: media.4.3
    // INVENTORY: media.4.4
    #[test]
    fn upload_and_delete_round_trip_a_media_file() {
        let (root, session) = file_widget("roundtrip", "fileExtensions = [ \"txt\" ];");
        let uploaded = upload(&session, "demo.value", "a.txt", &encoded(b"hello")).unwrap();
        assert_eq!(uploaded["name"], "a.txt");
        assert_eq!(
            std::fs::read(root.join("modules/files/a.txt")).unwrap(),
            b"hello"
        );
        assert!(upload(&session, "demo.value", "notes.exe", &encoded(b"x")).is_err());
        let deleted = delete(&session, "demo.value", "a.txt").unwrap();
        assert_eq!(deleted["deleted"], "a.txt");
        assert!(!root.join("modules/files/a.txt").exists());
        let error = delete(&session, "demo.value", "a.txt").unwrap_err();
        assert!(error.contains("cannot resolve path"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.3.5
    // INVENTORY: media.3.6
    #[test]
    fn upload_rejects_invalid_and_empty_data() {
        let (root, session) = wallpaper("upload-bad");
        let error = upload(&session, "demo.value", "a.png", "not base64!!").unwrap_err();
        assert!(error.contains("invalid upload data"), "{error}");
        let error = upload(&session, "demo.value", "a.png", "").unwrap_err();
        assert_eq!(error, "the uploaded file is empty");
        assert!(!root.join("modules/wallpapers/a.png").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.3.7
    // INVENTORY: media.7.4
    // INVENTORY: media.7.5
    #[test]
    fn upload_enforces_the_32_mib_limit() {
        let (root, session) = wallpaper("upload-limit");
        let exact = vec![0u8; 32 * 1024 * 1024];
        upload(&session, "demo.value", "exact.png", &encoded(&exact)).unwrap();
        assert_eq!(
            std::fs::metadata(root.join("modules/wallpapers/exact.png"))
                .unwrap()
                .len(),
            exact.len() as u64
        );
        let too_large = vec![0u8; 32 * 1024 * 1024 + 1];
        let error = upload(&session, "demo.value", "large.png", &encoded(&too_large)).unwrap_err();
        assert!(error.contains("larger than 32 MiB"), "{error}");
        assert!(!root.join("modules/wallpapers/large.png").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.4.2
    // INVENTORY: media.5.5
    #[test]
    fn unsafe_names_never_touch_the_filesystem() {
        let (root, session) = icon_widget("unsafe", "./icons");
        std::fs::write(root.join("modules/icons/app.png"), b"x").unwrap();
        for name in ["../../passwd", "x.exe", ".hidden.png"] {
            assert!(read_named(&session, "demo.value", name).is_err());
            assert!(copy_icon(&session, "demo.value", name).is_err());
            assert!(delete(&session, "demo.value", name).is_err());
        }
        assert!(root.join("modules/icons/app.png").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.5.6
    // INVENTORY: media.8.3
    #[test]
    fn icon_tables_use_their_declared_directory() {
        let (root, session) = icon_widget("first", "./icons");
        std::fs::write(root.join("modules/icons/app.png"), b"x").unwrap();
        let copied = copy_icon(&session, "demo.value", "app.png").unwrap();
        assert_eq!(copied["name"], "app-copy.png");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.3.8
    // INVENTORY: media.4.5
    // INVENTORY: media.6.1
    // INVENTORY: media.6.2
    // INVENTORY: media.6.3
    // INVENTORY: media.6.5
    #[test]
    fn uploads_and_deletes_are_staged_relative_to_the_root() {
        let (root, session) = wallpaper("staging");
        let run = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(&["init", "-b", "main"]);
        run(&[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@t",
            "add",
            "-A",
            ".",
        ]);
        run(&[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@t",
            "commit",
            "-m",
            "initial",
        ]);
        upload(&session, "demo.value", "a.png", &encoded(b"x")).unwrap();
        let status = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&root)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&status.stdout);
        assert!(text.contains("modules/wallpapers/a.png"), "{text}");
        run(&[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@t",
            "commit",
            "-m",
            "upload",
        ]);
        delete(&session, "demo.value", "a.png").unwrap();
        let status = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&status.stdout).contains("modules/wallpapers/a.png"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.6.4
    #[test]
    fn staging_failures_do_not_fail_the_operation() {
        let (root, session) = wallpaper("staging-failure");
        upload(&session, "demo.value", "a.png", &encoded(b"x")).unwrap();
        assert!(root.join("modules/wallpapers/a.png").exists());
        delete(&session, "demo.value", "a.png").unwrap();
        assert!(!root.join("modules/wallpapers/a.png").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.7.1
    // INVENTORY: media.7.2
    // INVENTORY: media.7.3
    // INVENTORY: media.7.6
    #[test]
    fn accepted_extensions_follow_the_widget() {
        let (root, mut session) = wallpaper("extensions");
        for name in [
            "a.png", "a.jpg", "a.jpeg", "a.webp", "a.svg", "a.gif", "A.PNG",
        ] {
            std::fs::write(root.join("modules/wallpapers").join(name), b"x").unwrap();
        }
        let value = list(&mut session, "demo.value").unwrap();
        assert_eq!(value["files"].as_array().unwrap().len(), 7);
        upload(&session, "demo.value", "B.PNG", &encoded(b"x")).unwrap();
        assert!(root.join("modules/wallpapers/B.PNG").exists());
        let _ = std::fs::remove_dir_all(root);

        let (root, mut session) = file_widget("extensions-file", "");
        for name in [
            "a.png", "a.jpg", "a.jpeg", "a.webp", "a.svg", "a.pdf", "a.txt", "a.md",
        ] {
            std::fs::write(root.join("modules/files").join(name), b"x").unwrap();
        }
        let value = list(&mut session, "demo.value").unwrap();
        assert_eq!(value["files"].as_array().unwrap().len(), 8);
        let _ = std::fs::remove_dir_all(root);

        let (root, mut session) = file_widget("extensions-txt", "fileExtensions = [ \"txt\" ];");
        std::fs::write(root.join("modules/files/a.txt"), b"x").unwrap();
        std::fs::write(root.join("modules/files/a.png"), b"x").unwrap();
        let value = list(&mut session, "demo.value").unwrap();
        assert_eq!(value["files"].as_array().unwrap().len(), 1);
        assert_eq!(value["files"][0]["name"], "a.txt");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.8.1
    // INVENTORY: media.8.2
    #[test]
    fn default_media_directories_are_used() {
        let (root, mut session) =
            media_root("default-wallpaper", "@option widget = \"wallpaper\";");
        std::fs::write(root.join("modules/wallpapers/a.png"), b"x").unwrap();
        assert_eq!(
            list(&mut session, "demo.value").unwrap()["files"][0]["name"],
            "a.png"
        );
        let _ = std::fs::remove_dir_all(root);

        let (root, mut session) = media_root("default-file", "@option widget = \"file\";");
        std::fs::write(root.join("modules/files/a.txt"), b"x").unwrap();
        assert_eq!(
            list(&mut session, "demo.value").unwrap()["files"][0]["name"],
            "a.txt"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: media.8.6
    #[test]
    fn a_module_outside_the_root_is_rejected() {
        let (root, session) = wallpaper("outside-module");
        let outside = std::env::temp_dir().join(format!(
            "nix-web-gui-media-outside-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&outside).unwrap();
        let mut record = nix_settings_gui::model::Record::default();
        record.spec.widget = Some(WidgetKind::Wallpaper);
        record.spec.wallpaper_dir = Some("./wallpapers".into());
        record.file = outside.join("system.nix").display().to_string();
        let error = media_directory(&session, &record).unwrap_err();
        assert!(error.contains("outside the configuration root"), "{error}");
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside);
    }

    #[test]
    fn copies_and_deletes_an_icon_in_place() {
        let (root, session) = icon_session("roundtrip");
        let source = root.join("modules/icons/one.png");
        std::fs::write(&source, b"icon-bytes").unwrap();

        let copied = copy_icon(&session, "ojuny.icons", "one.png").unwrap();
        assert_eq!(copied["value"], "one-copy.png");
        let target = root.join("modules/icons/one-copy.png");
        assert_eq!(std::fs::read(&target).unwrap(), b"icon-bytes");

        let second = copy_icon(&session, "ojuny.icons", "one.png").unwrap();
        assert_eq!(second["name"], "one-copy-2.png");

        let removed = delete_icon(&session, "ojuny.icons", "one-copy.png").unwrap();
        assert_eq!(removed["value"], "one-copy.png");
        assert!(!target.exists());

        delete_icon(&session, "ojuny.icons", "one.png").unwrap();
        delete_icon(&session, "ojuny.icons", "one-copy-2.png").unwrap();
        assert!(!source.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
