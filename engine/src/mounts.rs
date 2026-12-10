//! Mount rows, candidates and terminal command helpers for the web mounts widget.

use std::collections::HashSet;
use std::process::Command;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::session::SettingsSession;
use nix_settings_gui::edit::{self, PendingEdit};
use nix_settings_gui::mounts::fs::Requirement;
use nix_settings_gui::mounts::{
    detect, fs, paths, scan_file_systems, serialize_file_systems, ExtraField, Identity, MountRow,
};
use nix_settings_gui::value::{classify, ValueKind};

/// The `mkfs` command for a type, or `None` when the type has no formatter.
pub fn mkfs_command(fs_type: &str, device: &str) -> Option<String> {
    fs::mkfs_command(fs_type, device)
}

/// Every row of a `fileSystems` literal with the display data the table needs.
pub fn rows(session: &SettingsSession, path: &str) -> Result<Value, String> {
    let record = session
        .record(path)
        .ok_or_else(|| format!("unknown option path: {path}"))?;
    let names = partition_names();
    let rows: Vec<Value> = scan_file_systems(&record.value)
        .iter()
        .map(|row| row_json(row, &names))
        .collect();
    Ok(json!({ "rows": rows, "names": names }))
}

/// Rewrite the whole `fileSystems` literal from the supplied rows.
pub fn save(session: &mut SettingsSession, path: &str, rows: Value) -> Result<Value, String> {
    if !session.staged().is_empty() {
        return Err("save or discard staged changes before editing mounts".to_string());
    }
    let record = session
        .record(path)
        .cloned()
        .ok_or_else(|| format!("unknown option path: {path}"))?;
    if classify(&record.value) != ValueKind::AttrSet {
        return Err(format!("{path} is not an attribute set"));
    }
    let input: Vec<RowInput> = serde_json::from_value(rows)
        .map_err(|error| format!("invalid mount rows: {error}"))?;
    let rows: Vec<MountRow> = input.into_iter().map(MountRow::from).collect();
    let rows = with_owner_mapping(rows);
    validate(&rows)?;
    let literal = serialize_file_systems(&rows);
    let pending = PendingEdit {
        file: record.file.clone(),
        start: record.byte_start,
        end: record.byte_end,
        value: literal.clone(),
    };
    edit::apply(&[pending], &session.root)?;
    session.reload()?;
    Ok(json!({ "saved": true, "value": literal }))
}

/// The quoted shell command that moves an existing directory onto its mount.
pub fn migrate_command(mountpoint: &str, device: &str, options: &[String]) -> String {
    let script = nix_settings_gui::mounts::migrate::script(mountpoint, device, options);
    format!(
        "sh -c {}",
        nix_settings_gui::mounts::migrate::shell_quote(&script)
    )
}

/// Detected internal candidates and the unformatted tree for the Modify control.
pub fn candidates() -> Value {
    match detect::probe() {
        Some(devices) => candidates_from(&devices),
        None => json!({ "partitions": [], "names": [], "overview": [] }),
    }
}

/// The candidate payload for an already parsed `lsblk` result.
pub fn candidates_from(devices: &detect::BlockDevices) -> Value {
    let overview = probe_overview().unwrap_or_default();
    candidates_payload(devices, &mounted_names(&overview), &overview)
}

fn candidates_payload(
    devices: &detect::BlockDevices,
    mounted: &HashSet<String>,
    overview: &OverviewDevices,
) -> Value {
    let names = partition_names_from(devices);
    let partitions: Vec<Value> = detect::internal_candidates(devices)
        .into_iter()
        .filter(|candidate| !mounted.contains(&candidate.name))
        .map(|candidate| {
            let requirements = requirement_names(&candidate.fstype);
            let mut default_row = row_json(&row_from_candidate(&candidate), &names);
            let size_label = candidate
                .size
                .clone()
                .unwrap_or_else(|| "?".to_string());
            let mountpoint = format!("/mnt/{}", candidate.name);
            let name = candidate.name.clone();
            default_row["name"] = json!(name.clone());
            default_row["uuid"] = json!(candidate.uuid.clone());
            json!({
                "name": name,
                "path": candidate.path,
                "uuid": candidate.uuid,
                "fstype": candidate.fstype,
                "size": candidate.size,
                "sizeLabel": size_label,
                "model": candidate.model,
                "mountpoint": mountpoint,
                "device": default_row["device"],
                "requirements": requirements,
                "defaultRow": default_row,
            })
        })
        .collect();

    json!({
        "partitions": partitions,
        "names": names,
        "overview": overview_entries(overview),
    })
}

#[derive(Deserialize, Default)]
struct OverviewDevices {
    #[serde(default)]
    blockdevices: Vec<OverviewDevice>,
}

#[derive(Deserialize, Default)]
struct OverviewDevice {
    #[serde(default)]
    name: String,
    #[serde(default)]
    path: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    tran: Option<String>,
    #[serde(default)]
    rm: bool,
    #[serde(default)]
    fstype: Option<String>,
    #[serde(default)]
    parttype: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    mountpoints: Vec<Option<String>>,
    #[serde(default)]
    children: Vec<OverviewDevice>,
}

fn probe_overview() -> Option<OverviewDevices> {
    let output = Command::new("lsblk")
        .args([
            "--json",
            "--bytes",
            "--output",
            "NAME,PATH,TYPE,TRAN,RM,FSTYPE,PARTTYPE,SIZE,MODEL,MOUNTPOINTS",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_str(&String::from_utf8_lossy(&output.stdout)).ok()
}

fn is_mounted(device: &OverviewDevice) -> bool {
    device
        .mountpoints
        .iter()
        .flatten()
        .any(|mountpoint| !mountpoint.is_empty())
}

fn mounted_names(devices: &OverviewDevices) -> HashSet<String> {
    let mut names = HashSet::new();
    for disk in &devices.blockdevices {
        collect_mounted(disk, &mut names);
    }
    names
}

fn collect_mounted(device: &OverviewDevice, names: &mut HashSet<String>) {
    if is_mounted(device) {
        names.insert(device.name.clone());
    }
    for child in &device.children {
        collect_mounted(child, names);
    }
}

fn overview_entries(devices: &OverviewDevices) -> Vec<Value> {
    let thunderbolt = detect::thunderbolt_bdfs();
    let protected = detect::protected_disk_names();
    let mut entries: Vec<Value> = devices
        .blockdevices
        .iter()
        .filter(|disk| disk.kind == "disk")
        .filter(|disk| !protected.contains(&disk.name))
        .filter(|disk| !local_is_external(disk, &thunderbolt))
        .filter(|disk| !has_mounted_child(disk))
        .filter_map(overview_entry)
        .collect();
    entries.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    entries
}

fn overview_entry(disk: &OverviewDevice) -> Option<Value> {
    let occupied: u64 = disk.children.iter().filter_map(|child| child.size).sum();
    let free = disk.size.unwrap_or(0).saturating_sub(occupied);
    let partitions: Vec<Value> = disk
        .children
        .iter()
        .filter(|part| part.kind == "part")
        .filter(|part| part.fstype.is_none())
        .filter(|part| !is_mounted(part))
        .filter(|part| part.parttype.as_deref() != Some(detect::ESP_PARTTYPE))
        .map(|part| {
            json!({
                "name": part.name,
                "path": part.path,
                "size": part.size,
                "sizeLabel": format_size(part.size),
                "fstype": part.fstype,
            })
        })
        .collect();
    if free == 0 && partitions.is_empty() {
        return None;
    }
    Some(json!({
        "name": disk.name,
        "path": disk.path,
        "size": disk.size,
        "sizeLabel": format_size(disk.size),
        "model": disk.model,
        "free": free,
        "freeLabel": format_size(Some(free)),
        "canModify": free > 0,
        "partitions": partitions,
    }))
}

fn has_mounted_child(disk: &OverviewDevice) -> bool {
    is_mounted(disk) || disk.children.iter().any(is_mounted)
}

fn local_is_external(device: &OverviewDevice, thunderbolt: &[String]) -> bool {
    let transport = device.tran.as_deref().unwrap_or("").to_ascii_lowercase();
    transport == "usb"
        || transport == "mmc"
        || device.rm
        || thunderbolt.iter().any(|bdf| {
            detect::canonical_sysfs_block_path(&device.name).contains(bdf)
        })
}

/// Human-readable byte size, matching the GTK tree labels.
fn format_size(bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return "?".to_string();
    };
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn partition_names() -> Vec<(String, String)> {
    detect::probe()
        .map(|devices| partition_names_from(&devices))
        .unwrap_or_default()
}

fn partition_names_from(devices: &detect::BlockDevices) -> Vec<(String, String)> {
    let mut names = Vec::new();
    for disk in &devices.blockdevices {
        for part in &disk.children {
            if part.kind == "part" {
                if let Some(uuid) = &part.uuid {
                    names.push((uuid.clone(), part.name.clone()));
                }
            }
        }
    }
    names
}

#[derive(Deserialize)]
struct RowInput {
    mountpoint: String,
    #[serde(default)]
    device: Option<String>,
    #[serde(default, rename = "fsType")]
    fs_type: Option<String>,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default, rename = "optionsPresent")]
    options_present: bool,
    #[serde(default, rename = "neededForBoot")]
    needed_for_boot: bool,
    #[serde(default)]
    extras: Vec<ExtraInput>,
}

#[derive(Deserialize)]
struct ExtraInput {
    name: String,
    value: String,
}

impl From<RowInput> for MountRow {
    fn from(input: RowInput) -> Self {
        MountRow {
            mountpoint: input.mountpoint,
            device: input.device,
            fs_type: input.fs_type,
            options: input.options,
            options_present: input.options_present,
            needed_for_boot: input.needed_for_boot,
            extras: input
                .extras
                .into_iter()
                .map(|extra| ExtraField {
                    name: extra.name,
                    value: extra.value,
                })
                .collect(),
        }
    }
}

fn validate(rows: &[MountRow]) -> Result<(), String> {
    let mut seen: Vec<String> = Vec::new();
    for row in rows {
        if row.mountpoint.is_empty() {
            return Err("Every mount needs a mount location.".to_string());
        }
        let normalized = paths::normalize(&row.mountpoint)
            .ok_or_else(|| format!("{} is not an absolute path.", row.mountpoint))?;
        paths::check_target(&normalized)?;
        if seen.contains(&normalized) {
            return Err(format!("{normalized} is used by more than one mount."));
        }
        seen.push(normalized);
        let missing = fs::missing_requirements(row.fs_type.as_deref().unwrap_or(""), &row.options);
        if !missing.is_empty() {
            return Err(format!(
                "{} needs {}.",
                row.mountpoint,
                missing
                    .iter()
                    .map(|requirement| requirement.label())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    Ok(())
}

/// Owner-mapped types get the worker's uid and gid, as the old add path did.
fn with_owner_mapping(rows: Vec<MountRow>) -> Vec<MountRow> {
    rows.into_iter()
        .map(|mut row| {
            let fs_type = row.fs_type.clone().unwrap_or_default();
            if fs::requirements(&fs_type).contains(&Requirement::Owner) {
                if !row.options.iter().any(|option| option.starts_with("uid=")) {
                    // SAFETY: geteuid and getegid have no preconditions.
                    row.options.push(format!("uid={}", unsafe { libc::geteuid() }));
                }
                if !row.options.iter().any(|option| option.starts_with("gid=")) {
                    row.options.push(format!("gid={}", unsafe { libc::getegid() }));
                }
                if !row.options.iter().any(|option| option.starts_with("umask=")) {
                    row.options.push("umask=0022".to_string());
                }
            }
            row
        })
        .collect()
}

fn row_json(row: &MountRow, names: &[(String, String)]) -> Value {
    json!({
        "mountpoint": row.mountpoint,
        "device": row.device,
        "fsType": row.fs_type,
        "options": row.options,
        "optionsPresent": row.options_present,
        "neededForBoot": row.needed_for_boot,
        "extras": row
            .extras
            .iter()
            .map(|extra| json!({ "name": extra.name, "value": extra.value }))
            .collect::<Vec<_>>(),
        "uuid": row_uuid(row),
        "name": drive_name(row, names),
        "canMigrate": matches!(
            paths::check_target(&row.mountpoint),
            Ok(paths::TargetState::UserOwned)
        ),
        "requirements": requirement_names(row.fs_type.as_deref().unwrap_or("")),
    })
}

fn row_uuid(row: &MountRow) -> Option<&str> {
    row.device
        .as_deref()?
        .strip_prefix("/dev/disk/by-uuid/")
}

fn drive_name(row: &MountRow, names: &[(String, String)]) -> String {
    match row.identity() {
        Identity::Tmpfs => "tmpfs".to_string(),
        Identity::Bind => "bind".to_string(),
        _ => match row_uuid(row) {
            Some(uuid) => names
                .iter()
                .find(|(known, _)| known == uuid)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| uuid.to_string()),
            None => row.device.clone().unwrap_or_else(|| "-".to_string()),
        },
    }
}

fn requirement_names(fs_type: &str) -> Vec<&'static str> {
    fs::requirements(fs_type)
        .iter()
        .map(|requirement| match requirement {
            Requirement::Owner => "owner",
            Requirement::Driver => "driver",
            Requirement::Subvolume => "subvolume",
            Requirement::Trim => "trim",
            Requirement::Size => "size",
            Requirement::Mode => "mode",
        })
        .collect()
}

fn row_from_candidate(candidate: &detect::MountCandidate) -> MountRow {
    let mut options: Vec<String> = fs::default_options(&candidate.fstype)
        .iter()
        .map(|option| option.to_string())
        .collect();
    options.push("nofail".to_string());
    let extras = if fs::fsck(&candidate.fstype) {
        Vec::new()
    } else {
        vec![ExtraField {
            name: "fsck".to_string(),
            value: "false".to_string(),
        }]
    };
    MountRow {
        mountpoint: format!("/mnt/{}", candidate.name),
        device: Some(
            candidate
                .uuid
                .as_ref()
                .map(|uuid| format!("/dev/disk/by-uuid/{uuid}"))
                .unwrap_or_else(|| candidate.path.clone()),
        ),
        fs_type: Some(candidate.fstype.clone()),
        options_present: true,
        options,
        needed_for_boot: false,
        extras,
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn fixture_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-mounts-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("modules")).unwrap();
        std::fs::write(root.join("flake.nix"), "{ outputs = { self }: { }; }\n").unwrap();
        std::fs::write(
            root.join("modules/system.nix"),
            r#"/* @menu displayname = "Test"; */
{ ... }: {
/* @option widget = "mounts"; */
demo.mounts = {
  "/mnt/data" = {
    device = "/dev/disk/by-uuid/0f0e0d0c";
    fsType = "ext4";
    options = [ "rw" ];
    label = "data";
  };
};
}
"#,
        )
        .unwrap();
        root
    }

    fn open(root: &Path) -> SettingsSession {
        SettingsSession::open(root.to_str().unwrap()).unwrap()
    }

    fn cleanup(root: &Path) {
        let _ = std::fs::remove_dir_all(root);
    }

    fn source(root: &Path) -> String {
        std::fs::read_to_string(root.join("modules/system.nix")).unwrap()
    }

    #[test]
    fn rows_carry_the_display_fields_and_extras() {
        let root = fixture_root("rows");
        let session = open(&root);
        let payload = rows(&session, "demo.mounts").unwrap();
        let row = &payload["rows"][0];
        assert_eq!(row["mountpoint"], "/mnt/data");
        assert_eq!(row["uuid"], "0f0e0d0c");
        assert_eq!(row["extras"][0]["name"], "label");
        assert_eq!(row["requirements"][0], "trim");
        cleanup(&root);
    }

    #[test]
    fn save_rewrites_the_whole_literal_and_keeps_extras() {
        let root = fixture_root("save");
        let mut session = open(&root);
        let payload = json!([
            {
                "mountpoint": "/mnt/new",
                "device": "/dev/sdc1",
                "fsType": "ext4",
                "options": ["rw", "nofail"],
                "optionsPresent": true,
                "neededForBoot": false,
                "extras": []
            },
            {
                "mountpoint": "/mnt/keep",
                "device": "/dev/sdd1",
                "fsType": "ext4",
                "options": [],
                "optionsPresent": false,
                "neededForBoot": false,
                "extras": [{ "name": "label", "value": "\"keep\"" }]
            }
        ]);
        save(&mut session, "demo.mounts", payload).unwrap();
        let text = source(&root);
        assert!(text.contains("/mnt/new"), "{text}");
        assert!(text.contains("label = \"keep\";"), "{text}");
        assert!(!text.contains("/mnt/data"), "{text}");
        let reread = rows(&session, "demo.mounts").unwrap();
        assert_eq!(reread["rows"].as_array().unwrap().len(), 2);
        assert_eq!(reread["rows"][1]["extras"][0]["name"], "label");
        cleanup(&root);
    }

    #[test]
    fn save_rejects_a_protected_mountpoint() {
        let root = fixture_root("protected");
        let mut session = open(&root);
        let payload = json!([{
            "mountpoint": "/nix/store",
            "device": "/dev/sdc1",
            "fsType": "ext4",
            "options": [],
            "optionsPresent": true
        }]);
        let error = save(&mut session, "demo.mounts", payload).unwrap_err();
        assert!(error.contains("protected path"), "{error}");
        cleanup(&root);
    }

    #[test]
    fn save_rejects_a_duplicate_mountpoint() {
        let root = fixture_root("duplicate");
        let mut session = open(&root);
        let row = json!({
            "mountpoint": "/mnt/same",
            "device": "/dev/sdc1",
            "fsType": "ext4",
            "options": [],
            "optionsPresent": true
        });
        let error = save(&mut session, "demo.mounts", json!([row, row])).unwrap_err();
        assert!(error.contains("more than one mount"), "{error}");
        cleanup(&root);
    }

    #[test]
    fn save_fills_a_missing_owner_mapping() {
        let root = fixture_root("owner");
        let mut session = open(&root);
        let payload = json!([{
            "mountpoint": "/mnt/vfat",
            "device": "/dev/sdc1",
            "fsType": "vfat",
            "options": [],
            "optionsPresent": true
        }]);
        save(&mut session, "demo.mounts", payload).unwrap();
        let text = source(&root);
        assert!(text.contains("uid="), "{text}");
        assert!(text.contains("gid="), "{text}");
        assert!(text.contains("umask=0022"), "{text}");
        cleanup(&root);
    }

    #[test]
    fn candidates_nest_only_unmounted_unformatted_partitions() {
        let block = detect::parse_lsblk(
            r#"{"blockdevices": [
              {"name": "nwgtest0", "path": "/dev/nwgtest0", "type": "disk", "tran": "sata", "size": "1000000", "model": "Unmounted", "children": [
                {"name": "nwgtest0p1", "path": "/dev/nwgtest0p1", "type": "part", "size": "500000", "children": []},
                {"name": "nwgtest0p2", "path": "/dev/nwgtest0p2", "type": "part", "size": "500000", "fstype": "ext4", "uuid": "aaaa", "children": []}
              ]},
              {"name": "nwgtest1", "path": "/dev/nwgtest1", "type": "disk", "tran": "sata", "size": "1000000", "model": "Mounted", "children": [
                {"name": "nwgtest1p1", "path": "/dev/nwgtest1p1", "type": "part", "size": "1000000", "fstype": "ext4", "uuid": "bbbb", "children": []}
              ]}
            ]}"#,
        )
        .unwrap();
        let overview: OverviewDevices = serde_json::from_str(
            r#"{"blockdevices": [
              {"name": "nwgtest0", "path": "/dev/nwgtest0", "type": "disk", "tran": "sata", "size": 1000000, "model": "Unmounted", "mountpoints": [], "children": [
                {"name": "nwgtest0p1", "path": "/dev/nwgtest0p1", "type": "part", "size": 500000, "mountpoints": [], "children": []},
                {"name": "nwgtest0p2", "path": "/dev/nwgtest0p2", "type": "part", "size": 500000, "fstype": "ext4", "mountpoints": [], "children": []}
              ]},
              {"name": "nwgtest1", "path": "/dev/nwgtest1", "type": "disk", "tran": "sata", "size": 1000000, "model": "Mounted", "mountpoints": [], "children": [
                {"name": "nwgtest1p1", "path": "/dev/nwgtest1p1", "type": "part", "size": 1000000, "fstype": "ext4", "mountpoints": ["/mnt/root"], "children": []}
              ]}
            ]}"#,
        )
        .unwrap();
        let mounted = mounted_names(&overview);
        assert!(mounted.contains("nwgtest1p1"));
        let payload = candidates_payload(&block, &mounted, &overview);
        let tree = payload["overview"].as_array().unwrap();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0]["name"], "nwgtest0");
        assert_eq!(tree[0]["partitions"].as_array().unwrap().len(), 1);
        assert_eq!(tree[0]["partitions"][0]["name"], "nwgtest0p1");
        assert_eq!(tree[0]["free"], 0);
        assert_eq!(tree[0]["canModify"], false);
        let candidates = payload["partitions"].as_array().unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0]["name"], "nwgtest0p2");
        assert_eq!(candidates[0]["defaultRow"]["name"], "nwgtest0p2");
        assert!(candidates[0]["defaultRow"]["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|option| option == "nofail"));
    }

    #[test]
    fn migrate_command_is_shell_quoted() {
        let command = migrate_command(
            "/mnt/move",
            "/dev/sdc1",
            &["rw".to_string(), "nofail".to_string()],
        );
        assert!(command.starts_with("sh -c "), "{command}");
        assert!(command.contains("/mnt/move"), "{command}");
        assert!(command.contains("/dev/sdc1"), "{command}");
    }
}
