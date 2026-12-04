use nix_settings_gui::secureboot;
use serde_json::{json, Value};

use crate::session::SettingsSession;

/// Collect the live Secure Boot state and derive the next setup stage.
pub fn status(configured: bool) -> Value {
    let state = secureboot::collect_state();
    let stage = secureboot::stage(&state, configured);
    json!({
        "state": state,
        "stage": {
            "title": stage.title(),
            "detail": stage.detail(),
        },
    })
}

pub fn config_block() -> String {
    secureboot::config_block()
}

/// Write the missing parts of the Lanzaboote configuration into the module
/// that owns the Secure Boot toggle. Assignments that already exist are left
/// untouched so a user's overrides survive. Returns the inserted lines.
pub fn apply_config(
    session: &mut SettingsSession,
    file: &str,
    origin: &str,
) -> Result<Vec<String>, String> {
    let lines = secureboot::config_lines();
    let missing: Vec<String> = lines
        .into_iter()
        .filter(|line| {
            let path = line.split(" = ").next().unwrap_or_default().trim();
            session.record(path).is_none()
        })
        .collect();
    if missing.is_empty() {
        return Ok(Vec::new());
    }
    if !crate::paths::is_editable(
        std::path::Path::new(&session.root),
        std::path::Path::new(file),
    ) {
        return Err(format!(
            "cannot edit {file}: outside the configuration root"
        ));
    }
    let block = missing.join("\n");
    nix_settings_gui::edit::insert_assignment(file, origin, &block)?;
    session.reload()?;
    Ok(missing)
}

fn effective_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and does not touch memory.
    unsafe { libc::geteuid() }
}

/// Create, migrate, or enroll the Secure Boot key bundle. Only the fixed
/// commands built by the engine are executed, never browser-supplied text.
pub fn setup(
    key_action: &str,
    include_microsoft: bool,
    include_firmware_builtin: bool,
) -> Result<Value, String> {
    if effective_uid() != 0 {
        return Err("Secure Boot setup requires the root service account".to_string());
    }
    let options = secureboot::SetupOptions {
        key_action: match key_action {
            "create" => secureboot::KeyAction::Create,
            "migrate" => secureboot::KeyAction::Migrate,
            _ => secureboot::KeyAction::Keep,
        },
        include_microsoft,
        include_firmware_builtin,
    };
    let state = secureboot::collect_state();
    if let Some(error) = options.validation_error(&state) {
        return Err(error);
    }
    let stage = secureboot::stage(&state, true);
    let commands = secureboot::setup_commands(&options, &state);
    if commands.is_empty() {
        return Err(format!(
            "nothing to do for {} at this stage; follow the firmware step instead",
            stage.title()
        ));
    }
    let mut output = Vec::new();
    for command in &commands {
        output.push(format!("$ {command}"));
        output.push(crate::apply::run_shell("/", command)?);
    }
    if stage == secureboot::SetupStage::Enroll {
        let marker = secureboot::enrollment_marker_command()?;
        crate::apply::run_shell("/", &marker)?;
        output.push("Recorded the enrollment marker.".to_string());
    }
    let state = secureboot::collect_state();
    let next = secureboot::stage(&state, true);
    Ok(json!({
        "output": output,
        "stage": { "title": next.title(), "detail": next.detail() },
    }))
}

/// Run the configured rebuild command as the root service account, forwarding
/// every output line so the panel can show progress while the command runs.
pub fn rebuild_streaming(root: &str, on_line: impl FnMut(&str)) -> Result<String, String> {
    if effective_uid() != 0 {
        return Err(
            "rebuilding from the Secure Boot flow requires the root service account".to_string(),
        );
    }
    crate::apply::rebuild_streaming(root, None, on_line)
}

pub fn rebuild(root: &str) -> Result<String, String> {
    rebuild_streaming(root, |_| {})
}

/// Reboot the machine after an explicit confirmation from the browser.
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-secureboot-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        root
    }

    fn module(root: &Path, body: &str) -> (PathBuf, SettingsSession) {
        let file = root.join("modules/system.nix");
        std::fs::write(
            &file,
            format!("/* @menu displayname = \"Test\"; */\n{{ ... }}: {{\n{body}\n}}\n"),
        )
        .unwrap();
        let session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        (file, session)
    }

    // INVENTORY: secureboot.2.1
    #[test]
    fn config_block_is_non_empty_text() {
        assert!(!config_block().trim().is_empty());
    }

    // INVENTORY: secureboot.2.2
    #[test]
    fn config_block_names_the_lanzaboote_settings() {
        let block = config_block();
        assert!(block.contains("lanzaboote"), "{block}");
        assert!(block.contains("boot.loader.systemd-boot.enable"), "{block}");
        assert!(block.contains("boot.lanzaboote.pkiBundle"), "{block}");
    }

    // INVENTORY: secureboot.2.3
    #[test]
    fn config_block_does_not_write_files() {
        let root = root("read");
        let (file, _) = module(&root, "  networking.hostName = \"vm\";");
        let before = std::fs::read_to_string(&file).unwrap();
        let _ = config_block();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: secureboot.3.1
    #[test]
    fn apply_config_adds_missing_assignments() {
        let root = root("apply");
        let (file, mut session) = module(&root, "  networking.hostName = \"vm\";");
        let added = apply_config(&mut session, file.to_str().unwrap(), "").unwrap();
        assert!(!added.is_empty());
        let saved = std::fs::read_to_string(&file).unwrap();
        for line in config_block().lines() {
            assert!(saved.contains(line), "missing {line}\n{saved}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: secureboot.3.2
    #[test]
    fn apply_config_keeps_existing_assignments() {
        let root = root("keep");
        let custom = "  /* @option widget = \"switch\"; */\n  boot.loader.grub.enable = false;";
        let (file, mut session) = module(&root, custom);
        apply_config(&mut session, file.to_str().unwrap(), "").unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(
            saved.contains("boot.loader.grub.enable = false;"),
            "{saved}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: secureboot.3.3
    #[test]
    fn config_lines_cover_every_required_assignment() {
        let lines = nix_settings_gui::secureboot::config_lines();
        assert_eq!(lines.len(), 5);
        assert!(lines.iter().any(|line| line.starts_with("imports =")));
        assert!(lines.iter().any(|line| line.contains("systemd-boot")));
        assert!(lines.iter().any(|line| line.contains("pkiBundle")));
    }

    // INVENTORY: secureboot.3.4
    #[test]
    fn apply_config_rejects_an_outside_file() {
        let root = root("outside");
        let (_file, mut session) = module(&root, "  networking.hostName = \"vm\";");
        let error = apply_config(&mut session, "/etc/nixos/configuration.nix", "").unwrap_err();
        assert_eq!(
            error,
            "cannot edit /etc/nixos/configuration.nix: outside the configuration root"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: secureboot.3.5
    #[test]
    fn apply_config_reloads_the_session() {
        let root = root("reload");
        let (file, mut session) = module(&root, "  networking.hostName = \"vm\";");
        apply_config(&mut session, file.to_str().unwrap(), "").unwrap();
        assert_eq!(session.menus().len(), 1);
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .contains("boot.loader.grub.enable"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: secureboot.3.6
    #[test]
    fn apply_config_returns_the_inserted_lines() {
        let root = root("lines");
        let (file, mut session) = module(&root, "  networking.hostName = \"vm\";");
        let added = apply_config(&mut session, file.to_str().unwrap(), "").unwrap();
        let saved = std::fs::read_to_string(&file).unwrap();
        for line in &added {
            assert!(saved.contains(line), "{line}\n{saved}");
        }
        let _ = std::fs::remove_dir_all(root);
    }
}

pub fn reboot() -> Result<(), String> {
    if effective_uid() != 0 {
        return Err("reboot requires the root service account".to_string());
    }
    crate::apply::run_shell("/", "systemctl reboot").map(|_| ())
}
